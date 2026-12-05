//! The title's 16-bit-indexed range allocator (array at +0x908f020, slots
//! at +0x908eff0; game_scarlett_master.exe 1.0.2.1, image offsets): two
//! load-time patches for the long-session hang and -1 link crash.
//!
//! - +0xbc0380 checks a slot's A/B sizes without holding the allocator's
//!   recursive lock (+0x76b8e70, taken via +0x4b40 and released via
//!   +0x4d9dab0), then calls slot_free_a/slot_alloc_a (+0xbc04d0/+0xbc0530)
//!   and slot_free_b/slot_alloc_b (+0xbc05b0/+0xbc0670), each locking and
//!   unlocking around itself, and tail-calls +0xbc0750 (which also reads the
//!   slot before locking). Two workers racing on the same slot can both fail
//!   the size check and overwrite a live node in place, breaking the doubly
//!   linked lists into a cycle (watchdog hang at +0x2215c35) or a dangling -1
//!   link. Wrapping +0xbc0380 with +0x76b8e70 holds the lock across the whole
//!   sequence.
//! - +0xad52d0 (`is_free_node`) checks `cx >= [+0x908f02e]` and
//!   `cx != [+0x908f030]` and `cx != [+0x908f032]`, so 0xffff (-1) passes.
//!   Changing `je` (0x74) at +0xad52e2 to `jbe` (0x76) makes any index
//!   `>= [+0x908f030]` return false.

#[cfg(windows)]
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::frame_rate::Patched;
use crate::resolution::Site;

/// `sub_140BC0380`: slot ensure/resize entry point, 15-byte prologue (no
/// RIP-relative instructions).
const SLOT_ENSURE: usize = 0xbc_0380;
const SLOT_ENSURE_PROLOGUE: [u8; 15] = [
    0x56, // push rsi
    0x57, // push rdi
    0x55, // push rbp
    0x53, // push rbx
    0x48, 0x83, 0xec, 0x28, // sub rsp, 0x28
    0x41, 0x8b, 0x68, 0x04, // mov ebp, dword ptr [r8+4]
    0x4c, 0x89, 0xc7, // mov rdi, r8
];

/// Recursive `sysCriticalSectionToken` guarding the range allocator and its
/// lock/unlock helpers.
const LOCK_OBJ: usize = 0x76b_8e70;
const LOCK_FN: usize = 0x4b40;
const UNLOCK_FN: usize = 0x4d9_dab0;

/// `cmp word ptr [rip+0x85b9d4e], cx; je +0xa` inside `is_free_node`
/// (`0x140AD52D0`).
const IS_FREE_NODE_HEAD_A: Site = Site {
    at: 0xad_52db,
    what: "range allocator is_free_node sentinel check",
    bytes: &[0x66, 0x39, 0x0d, 0x4e, 0x9d, 0x5b, 0x08, 0x74, 0x0a],
};
const IS_FREE_NODE_HEAD_A_FIXED: [u8; 9] =
    [0x66, 0x39, 0x0d, 0x4e, 0x9d, 0x5b, 0x08, 0x76, 0x0a];

#[cfg(windows)]
type SlotEnsureFn = unsafe extern "system" fn(usize, u32, usize) -> usize;
#[cfg(windows)]
type LockFn = unsafe extern "system" fn(usize);

#[cfg(windows)]
static BASE: AtomicUsize = AtomicUsize::new(0);
#[cfg(windows)]
static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
unsafe extern "system" fn wrapped_slot_ensure(this: usize, size: u32, slot: usize) -> usize {
    let base = BASE.load(Ordering::Relaxed);
    // SAFETY: `BASE` and `TRAMPOLINE` are initialized before the hook is
    // installed, and the target addresses were verified against the title image.
    unsafe {
        let lock: LockFn = std::mem::transmute(base + LOCK_FN);
        let unlock: LockFn = std::mem::transmute(base + UNLOCK_FN);
        let orig: SlotEnsureFn = std::mem::transmute(TRAMPOLINE.load(Ordering::Relaxed));
        let lock_obj = base + LOCK_OBJ;
        lock(lock_obj);
        let ret = orig(this, size, slot);
        unlock(lock_obj);
        ret
    }
}

fn jump_bytes(to: usize) -> [u8; 14] {
    let mut j = [0xff, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    j[6..].copy_from_slice(&(to as u64).to_le_bytes());
    j
}

/// Whether `ORLA_RANGE_ALLOCATOR_FIX` asks for the fixes (on unless `0`).
pub fn asked() -> bool {
    parse(std::env::var("ORLA_RANGE_ALLOCATOR_FIX").ok().as_deref())
}

pub fn parse(set: Option<&str>) -> bool {
    set.map(str::trim) != Some("0")
}

/// Wraps the slot ensure function in the allocator's lock: its first bytes
/// become a jump to ours, which calls it through a copy of them.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
#[cfg(windows)]
unsafe fn hook_slot_ensure(base: usize, size: usize) -> Result<(), &'static str> {
    use crate::constant_ring::{matches, write_code};
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc};

    // The lock and its two functions are only called, so they are checked
    // to lie inside the image.
    if LOCK_OBJ + 32 > size || LOCK_FN + 16 > size || UNLOCK_FN + 16 > size {
        return Err("lock outside the image");
    }
    // SAFETY: as the caller says.
    match unsafe { matches(base, size, SLOT_ENSURE, &SLOT_ENSURE_PROLOGUE) } {
        Err(why) => return Err(why),
        Ok(false) => return Err("slot ensure bytes are not the ones expected (another build?)"),
        Ok(true) => {}
    }
    let at = base + SLOT_ENSURE;

    // SAFETY: a fresh RWX page for the displaced prologue and the jump back.
    let trampoline = unsafe { VirtualAlloc(std::ptr::null(), 64, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) }
        .cast::<u8>();
    if trampoline.is_null() {
        return Err("no memory for the trampoline");
    }
    let back = jump_bytes(at + SLOT_ENSURE_PROLOGUE.len());
    // SAFETY: `trampoline` is a 64-byte RWX allocation we own exclusively.
    unsafe {
        std::ptr::copy_nonoverlapping(SLOT_ENSURE_PROLOGUE.as_ptr(), trampoline, SLOT_ENSURE_PROLOGUE.len());
        std::ptr::copy_nonoverlapping(back.as_ptr(), trampoline.add(SLOT_ENSURE_PROLOGUE.len()), back.len());
    }
    BASE.store(base, Ordering::Relaxed);
    TRAMPOLINE.store(trampoline as usize, Ordering::Relaxed);

    let patch = hook_bytes(wrapped_slot_ensure as *const () as usize);
    // SAFETY: the function's first 15 bytes, compared above.
    unsafe { write_code(at, &patch) }
}

/// The 15 bytes that replace the prologue: a jump to `to`, then a `nop`.
fn hook_bytes(to: usize) -> [u8; 15] {
    let mut patch = [0x90u8; 15];
    patch[..14].copy_from_slice(&jump_bytes(to));
    patch
}

/// What became of the sentinel check.
///
/// # Safety
/// As [`hook_slot_ensure`].
#[cfg(windows)]
unsafe fn patch_is_free_node(base: usize, size: usize) -> Result<(), &'static str> {
    // SAFETY: as the caller says.
    match unsafe { crate::resolution::write(base, size, &IS_FREE_NODE_HEAD_A, &IS_FREE_NODE_HEAD_A_FIXED) } {
        Patched::Done => Ok(()),
        Patched::Differs => Err("is_free_node bytes are not the ones expected (another build?)"),
        Patched::Failed(why) => Err(why),
    }
}

/// Applies the range-allocator race and sentinel fixes to the title image.
/// Each is independent; one line in the log says what became of both.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and no thread runs its
/// code yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize) -> (Result<(), &'static str>, Result<(), &'static str>) {
    // SAFETY: as the caller says.
    unsafe { (hook_slot_ensure(base, size), patch_is_free_node(base, size)) }
}

/// Reads the switch and applies the fixes if asked, saying what was done.
///
/// # Safety
/// As [`apply`].
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) {
    if !asked() {
        tracing::info!("range allocator: not applied (ORLA_RANGE_ALLOCATOR_FIX=0)");
        return;
    }
    // SAFETY: as the caller says.
    let (lock, sentinel) = unsafe { apply(base, size) };
    match (lock, sentinel) {
        (Ok(()), Ok(())) => tracing::info!(
            lock = format_args!("{SLOT_ENSURE:#x}"),
            sentinel = format_args!("{:#x}", IS_FREE_NODE_HEAD_A.at),
            "range allocator: slot ensure wrapped in the allocator's lock, is_free_node sentinel check fixed"
        ),
        (lock, sentinel) => tracing::warn!(
            lock = ?lock,
            sentinel = ?sentinel,
            "range allocator: not fully applied"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_free_node_patch_only_changes_je_to_jbe() {
        assert_eq!(IS_FREE_NODE_HEAD_A.bytes.len(), IS_FREE_NODE_HEAD_A_FIXED.len());
        assert_eq!(&IS_FREE_NODE_HEAD_A.bytes[..7], &IS_FREE_NODE_HEAD_A_FIXED[..7]);
        assert_eq!(IS_FREE_NODE_HEAD_A.bytes[7], 0x74);
        assert_eq!(IS_FREE_NODE_HEAD_A_FIXED[7], 0x76);
        assert_eq!(IS_FREE_NODE_HEAD_A.bytes[8], IS_FREE_NODE_HEAD_A_FIXED[8]);
    }

    #[test]
    fn jump_bytes_encodes_rip_indirect_jump() {
        let addr = 0x0000_7ff6_1234_5678usize;
        let j = jump_bytes(addr);
        assert_eq!(&j[..6], &[0xff, 0x25, 0, 0, 0, 0]);
        assert_eq!(&j[6..], &(addr as u64).to_le_bytes());
    }

    #[test]
    fn hook_bytes_is_a_jump_padded_with_nops_to_the_prologue_length() {
        let h = hook_bytes(0x1122_3344_5566_7788);
        assert_eq!(h.len(), SLOT_ENSURE_PROLOGUE.len());
        assert_eq!(&h[..14], &jump_bytes(0x1122_3344_5566_7788));
        assert_eq!(h[14], 0x90);
    }

    #[test]
    fn the_switch_is_on_unless_zero() {
        assert!(parse(None));
        assert!(parse(Some("1")));
        assert!(parse(Some("")));
        assert!(!parse(Some("0")));
        assert!(!parse(Some(" 0 ")));
    }
}
