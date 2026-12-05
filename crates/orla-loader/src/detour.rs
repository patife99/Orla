//! A function of the title runs ours in its place and stays callable as it
//! was.
//!
//! The entry's first whole instructions (5 to 19 bytes) are compared exactly
//! first. They then become `jmp rel32` to code of ours near the function,
//! with `int3` for the rest of the entry. That code (the relay) saves the
//! volatile registers, calls our hook with the function's own arguments and
//! gives back the hook's `rax`. The entry's instructions, moved behind it,
//! followed by a jump to the rest of the function, are the original: its
//! address is stored for the hook before the entry changes. The relay's
//! frame has unwind data, so the system can walk the stack through it.
//!
//! The entry must hold no relative branch or call other than the listed
//! rip-relative displacements, and nothing may branch into its middle.

#[cfg(windows)]
use std::sync::atomic::AtomicUsize;

/// Where a function is, and the bytes of its entry as expected.
pub struct Site<'a> {
    /// The function's offset in the image.
    pub at: usize,
    /// Its first whole instructions, as compared.
    pub entry: &'a [u8],
    /// The offsets in `entry` of each rip-relative `disp32` (each ends its
    /// instruction, or is followed only by an immediate that is not part of
    /// the address).
    pub rip_relative: &'a [usize],
}

/// The shortest entry: a `jmp rel32`.
pub const MIN_ENTRY: usize = 5;
/// The longest entry the code block has room to move.
pub const MAX_ENTRY: usize = 19;
/// `jmp [rip+0]` and its eight address bytes.
const ABS_JUMP: usize = 14;
/// Where the moved entry starts in our code (after the relay).
const ORIGINAL_AT: usize = 128;
/// Where the unwind data of the relay is in our code block (past the moved
/// entry and its jump, 4-byte aligned).
const UNWIND_AT: usize = 512;
/// Where the function table entry of the relay is.
const TABLE_AT: usize = UNWIND_AT + 32;

/// Why the detour was not placed.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The title's bytes are not the expected ones: left alone.
    Differs,
    /// Anything else: nothing was written to the title.
    Failed(&'static str),
}

/// Whether `entry` and its displacements are a shape that can be moved.
pub fn check(entry: &[u8], rip_relative: &[usize]) -> Result<(), &'static str> {
    if !(MIN_ENTRY..=MAX_ENTRY).contains(&entry.len()) {
        return Err("the entry is not 5 to 19 bytes");
    }
    if rip_relative.iter().any(|k| k.saturating_add(4) > entry.len()) {
        return Err("a displacement lies outside the entry");
    }
    let mut sorted = rip_relative.to_vec();
    sorted.sort_unstable();
    if sorted.windows(2).any(|w| w[1] - w[0] < 4) {
        return Err("displacements overlap");
    }
    Ok(())
}

/// `jmp [rip+0]` followed by `to`: a jump anywhere.
pub fn absolute_jump(to: usize) -> [u8; ABS_JUMP] {
    let mut code = [0xff, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    code[6..].copy_from_slice(&(to as u64).to_le_bytes());
    code
}

/// The address a rip-relative displacement at `k` of the entry of the
/// function at `function` names (it ends its instruction).
pub fn operand(function: usize, entry: &[u8], k: usize) -> Option<usize> {
    let bytes: [u8; 4] = entry.get(k..k.checked_add(4)?)?.try_into().ok()?;
    let disp = i64::from(i32::from_le_bytes(bytes));
    usize::try_from((function as i64).checked_add(k as i64 + 4)?.checked_add(disp)?).ok()
}

/// A copy of the entry for code at `to` instead of `from`: each
/// displacement is made again. The instruction moves as a whole, so its end
/// moves by the same distance and what it names stays.
fn moved(entry: &[u8], rip_relative: &[usize], from: usize, to: usize) -> Option<Vec<u8>> {
    let mut out = entry.to_vec();
    for &k in rip_relative {
        let bytes: [u8; 4] = entry.get(k..k.checked_add(4)?)?.try_into().ok()?;
        let disp = i64::from(i32::from_le_bytes(bytes));
        let new = i32::try_from(disp.checked_add(from as i64)?.checked_sub(to as i64)?).ok()?;
        out[k..k + 4].copy_from_slice(&new.to_le_bytes());
    }
    Some(out)
}

/// The relay, 119 bytes, which calls `hook` (an `extern "system" fn`, the
/// function's own arguments in `rcx`, `rdx`, `r8` and `r9`) and returns what
/// it returns.
///
/// At the entry `rsp` is 8 off 16; six pushes and 88h make the call's
/// aligned. The hook gets `rcx`, `rdx`, `r8` and `r9` as they came, and its
/// `rax` goes back to the function's caller. Every volatile register except
/// `rax` comes back as the caller left it, which also covers a caller that
/// keeps a value in one of them across this call.
fn relay(hook: usize) -> Vec<u8> {
    let mut code = vec![
        0x51, // push rcx
        0x52, // push rdx
        0x41, 0x50, // push r8
        0x41, 0x51, // push r9
        0x41, 0x52, // push r10
        0x41, 0x53, // push r11
        0x48, 0x81, 0xec, 0x88, 0x00, 0x00, 0x00, // sub rsp, 88h
    ];
    let save = |code: &mut Vec<u8>, opcode: u8| {
        code.extend([0xf3, 0x0f, opcode, 0x44, 0x24, 0x20]); // movdqu [rsp+20h], xmm0
        code.extend([0xf3, 0x0f, opcode, 0x4c, 0x24, 0x30]); // movdqu [rsp+30h], xmm1
        code.extend([0xf3, 0x0f, opcode, 0x54, 0x24, 0x40]); // movdqu [rsp+40h], xmm2
        code.extend([0xf3, 0x0f, opcode, 0x5c, 0x24, 0x50]); // movdqu [rsp+50h], xmm3
        code.extend([0xf3, 0x0f, opcode, 0x64, 0x24, 0x60]); // movdqu [rsp+60h], xmm4
        code.extend([0xf3, 0x0f, opcode, 0x6c, 0x24, 0x70]); // movdqu [rsp+70h], xmm5
    };
    save(&mut code, 0x7f);
    code.extend([0x48, 0xb8]); // mov rax, hook
    code.extend((hook as u64).to_le_bytes());
    code.extend([0xff, 0xd0]); // call rax
    save(&mut code, 0x6f);
    code.extend([0x48, 0x81, 0xc4, 0x88, 0x00, 0x00, 0x00]); // add rsp, 88h
    code.extend([
        0x41, 0x5b, // pop r11
        0x41, 0x5a, // pop r10
        0x41, 0x59, // pop r9
        0x41, 0x58, // pop r8
        0x5a, // pop rdx
        0x59, // pop rcx
        0xc3, // ret
    ]);
    code
}

/// The unwind data of the relay and its function table entry, as they lie
/// from [`UNWIND_AT`] to [`TABLE_AT`] + 12 in the block at `stub`: what lets
/// the system walk the stack through the relay's frame (six pushes, then 88h
/// bytes).
fn unwind_data(relay_len: u32) -> Vec<u8> {
    // Unwind codes, last prolog instruction first: `sub rsp, 88h` ends at 17
    // (UWOP_ALLOC_LARGE, size / 8 in the next slot), then the pushes of r11,
    // r10, r9, r8, rdx and rcx end at 10, 8, 6, 4, 2 and 1 (UWOP_PUSH_NONVOL).
    let mut data = vec![0x01, 17, 8, 0, 17, 0x01, 0x11, 0x00, 10, 0xb0, 8, 0xa0, 6, 0x90, 4, 0x80, 2, 0x20, 1, 0x10];
    data.resize(TABLE_AT - UNWIND_AT, 0);
    data.extend(0u32.to_le_bytes());
    data.extend(relay_len.to_le_bytes());
    data.extend((UNWIND_AT as u32).to_le_bytes());
    data
}

/// Tells the system about the relay's frame: whether it did.
///
/// # Safety
/// `stub` is the start of our code block, written as by [`place`] and never
/// freed.
#[cfg(windows)]
unsafe fn register_unwind(stub: usize, relay_len: u32) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::{IMAGE_RUNTIME_FUNCTION_ENTRY, RtlAddFunctionTable};
    let data = unwind_data(relay_len);
    // SAFETY: inside the block, which has room for it (checked by the caller).
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), (stub + UNWIND_AT) as *mut u8, data.len());
        RtlAddFunctionTable((stub + TABLE_AT) as *const IMAGE_RUNTIME_FUNCTION_ENTRY, 1, stub as u64)
    }
}

/// The code block for `stub`: the relay, `int3` up to [`ORIGINAL_AT`], the
/// entry moved there, and a jump to the rest of the function.
fn code(stub: usize, function: usize, entry: &[u8], rip_relative: &[usize], hook: usize) -> Option<Vec<u8>> {
    let mut block = relay(hook);
    block.resize(ORIGINAL_AT, 0xcc);
    block.extend(moved(entry, rip_relative, function, stub + ORIGINAL_AT)?);
    block.extend(absolute_jump(function.checked_add(entry.len())?));
    Some(block)
}

/// What the entry's `len` bytes become: `jmp rel32` to the relay, `int3` for
/// the rest.
fn entry_patch(function: usize, relay: usize, len: usize) -> Option<Vec<u8>> {
    let mut patch = crate::console_insn::jump(function, relay)?.to_vec();
    patch.resize(len, 0xcc);
    Some(patch)
}

/// Puts `hook` in place of the function at `site` of the image of `size`
/// bytes at `base`, and stores in `original` where the function as it was
/// can be called. Nothing is written to the title until every check has
/// passed.
///
/// # Safety
/// The image is mapped and no thread runs its code yet; `hook` is an
/// `extern "system" fn` of the function's signature that does not unwind and
/// lives as long as the image.
#[cfg(windows)]
pub unsafe fn place(base: usize, size: usize, site: &Site, hook: usize, original: &AtomicUsize) -> Result<(), Refused> {
    use crate::constant_ring::{matches, write_code};
    use std::sync::atomic::Ordering;
    check(site.entry, site.rip_relative).map_err(Refused::Failed)?;
    // SAFETY: as the caller says.
    match unsafe { matches(base, size, site.at, site.entry) } {
        Err(why) => return Err(Refused::Failed(why)),
        Ok(false) => return Err(Refused::Differs),
        Ok(true) => {}
    }
    let function = base + site.at;
    let inside = |address: usize| address >= base && size >= 8 && address <= base + size - 8;
    for &k in site.rip_relative {
        if !operand(function, site.entry, k).is_some_and(inside) {
            return Err(Refused::Failed("a displacement names memory outside the image"));
        }
    }
    let Some(stub) = crate::console_insn::near(function) else {
        return Err(Refused::Failed("no room for code near the title's"));
    };
    let (Some(block), Some(patch)) =
        (code(stub, function, site.entry, site.rip_relative, hook), entry_patch(function, stub, site.entry.len()))
    else {
        return Err(Refused::Failed("out of reach"));
    };
    // SAFETY: our own fresh code memory, which nothing runs yet.
    unsafe { std::ptr::copy_nonoverlapping(block.as_ptr(), stub as *mut u8, block.len()) };
    // SAFETY: the block just written is ours and stays.
    if block.len() > UNWIND_AT || !unsafe { register_unwind(stub, relay(hook).len() as u32) } {
        tracing::warn!("a detour's relay has no unwind data: a crash inside it shows a shorter stack");
    }
    // Before the entry changes, so the hook never runs without it.
    original.store(stub + ORIGINAL_AT, Ordering::Release);
    // SAFETY: the function's whole instructions (compared above).
    unsafe { write_code(function, &patch) }.map_err(Refused::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `mov rax, rcx ; sub rax, [rip+disp32]`.
    const ENTRY: [u8; 10] = [0x48, 0x89, 0xc8, 0x48, 0x2b, 0x05, 0x5e, 0x6f, 0x63, 0x02];

    #[test]
    fn check_refuses_short_long_and_stray_displacements() {
        assert!(check(&[0x90; 4], &[]).is_err());
        assert!(check(&[0x90; 20], &[]).is_err());
        assert!(check(&ENTRY, &[7]).is_err());
        assert!(check(&ENTRY, &[2, 4]).is_err());
        assert!(check(&ENTRY, &[6]).is_ok());
        assert!(check(&ENTRY, &[usize::MAX]).is_err());
    }

    #[test]
    fn the_absolute_jump_is_rip_indirect() {
        let code = absolute_jump(0x1122_3344_5566_7788);
        assert_eq!(&code[..6], &[0xff, 0x25, 0, 0, 0, 0]);
        assert_eq!(&code[6..], &0x1122_3344_5566_7788u64.to_le_bytes());
    }

    #[test]
    fn a_moved_displacement_names_the_same_address() {
        let (from, to) = (0x1_4000_0000, 0x1_4100_0000);
        let entry = moved(&ENTRY, &[6], from, to).unwrap();
        assert_ne!(entry, ENTRY);
        assert_eq!(operand(from, &ENTRY, 6), operand(to, &entry, 6));
        assert_eq!(&entry[..6], &ENTRY[..6]);
    }

    #[test]
    fn a_move_out_of_reach_is_refused() {
        let mut entry = ENTRY;
        entry[6..10].copy_from_slice(&0x7fff_0000i32.to_le_bytes());
        // The copy would sit 0x1000_0000 below: the displacement grows past i32.
        assert_eq!(moved(&entry, &[6], 0x1_0000_0000, 0x1_0000_0000 - 0x1000_0000), None);
        assert_eq!(code(0x1_0000_0000 - 0x1000_0000 - ORIGINAL_AT, 0x1_0000_0000, &entry, &[6], 0x1234), None);
    }

    #[test]
    fn the_operand_needs_room_for_its_four_bytes() {
        assert_eq!(operand(0x1000, &ENTRY, 7), None);
        assert_eq!(operand(0x1000, &ENTRY, usize::MAX), None);
        assert_eq!(operand(0x4fb_0580, &ENTRY, 6), Some(0x75e_74e8));
    }

    #[test]
    fn the_relay_is_aligned_and_comes_back() {
        let hook = 0x1122_3344_5566_7788usize;
        let code = relay(hook);
        assert_eq!(code.len(), 119);
        assert_eq!(&code[..10], &[0x51, 0x52, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53]);
        assert_eq!(&code[10..17], &[0x48, 0x81, 0xec, 0x88, 0x00, 0x00, 0x00]);
        assert_eq!((8 + 6 * 8 + 0x88) % 16, 0);
        let at = code.windows(2).position(|w| w == [0x48, 0xb8]).unwrap();
        assert_eq!(u64::from_le_bytes(code[at + 2..at + 10].try_into().unwrap()), hook as u64);
        assert_eq!(&code[at + 10..at + 12], &[0xff, 0xd0]);
        assert_eq!(&code[108..118], &[0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58, 0x5a, 0x59]);
        assert_eq!(code[118], 0xc3);
        // Six stores before the call, the same six loads after it.
        assert_eq!(code[17..53].chunks(6).map(|c| c[2]).collect::<Vec<_>>(), [0x7f; 6]);
        assert_eq!(code[65..101].chunks(6).map(|c| c[2]).collect::<Vec<_>>(), [0x6f; 6]);
        assert_eq!(&code[101..108], &[0x48, 0x81, 0xc4, 0x88, 0x00, 0x00, 0x00]);
    }

    #[test]
    fn the_code_block_moves_the_entry_and_jumps_behind_it() {
        let (stub, function) = (0x1_3000_0000usize, 0x1_4000_0000usize);
        let block = code(stub, function, &ENTRY, &[6], 0x1234).unwrap();
        assert_eq!(block.len(), ORIGINAL_AT + 10 + ABS_JUMP);
        assert!(block[119..ORIGINAL_AT].iter().all(|&b| b == 0xcc));
        let entry = &block[ORIGINAL_AT..ORIGINAL_AT + 10];
        assert_eq!(operand(stub + ORIGINAL_AT, entry, 6), operand(function, &ENTRY, 6));
        assert_eq!(&block[ORIGINAL_AT + 10..], &absolute_jump(function + 10));
    }

    #[test]
    fn the_entry_becomes_a_jump_then_traps() {
        let patch = entry_patch(0x1000, 0x2000, 10).unwrap();
        let rel = (0x2000i32 - 0x1005).to_le_bytes();
        assert_eq!(patch, [0xe9, rel[0], rel[1], rel[2], rel[3], 0xcc, 0xcc, 0xcc, 0xcc, 0xcc]);
        assert_eq!(entry_patch(0x1_0000_0000, 0x1000_0000_0000, 10), None);
    }

    #[cfg(windows)]
    mod running {
        use super::*;
        use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualFree};

        const IMAGE: usize = 0x10000;
        const FUNCTION: usize = 0x100;
        const GLOBAL: usize = 0x800;

        /// A fake image of our own with the fake function (`mov rax, rcx ;
        /// sub rax, [rip+disp32] ; ret`) at +0x100 and 0x1000 at +0x800.
        fn fake_image() -> *mut u8 {
            // SAFETY: fresh memory of our own.
            unsafe {
                let image = VirtualAlloc(std::ptr::null(), IMAGE, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE) as *mut u8;
                assert!(!image.is_null());
                (image.add(GLOBAL) as *mut u64).write_unaligned(0x1000);
                let mut function = ENTRY.to_vec();
                function[6..10].copy_from_slice(&((GLOBAL - (FUNCTION + 10)) as i32).to_le_bytes());
                function.push(0xc3);
                std::ptr::copy_nonoverlapping(function.as_ptr(), image.add(FUNCTION), function.len());
                image
            }
        }

        fn entry_of(image: *mut u8) -> [u8; 10] {
            // SAFETY: inside the fake image.
            unsafe { std::slice::from_raw_parts(image.add(FUNCTION), 10) }.try_into().unwrap()
        }

        static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
        static CALLS: AtomicU64 = AtomicU64::new(0);

        extern "system" fn counting(slot: u64) -> u64 {
            CALLS.fetch_add(1, SeqCst);
            let original: extern "system" fn(u64) -> u64 =
                // SAFETY: place stored the moved function before the entry changed.
                unsafe { std::mem::transmute(ORIGINAL.load(SeqCst)) };
            original(slot) + 1
        }

        #[test]
        fn the_detoured_function_runs_ours_and_the_original_still_answers() {
            let image = fake_image();
            let entry = entry_of(image);
            let run: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(image.add(FUNCTION)) };
            assert_eq!(run(0x5000), 0x4000);
            let site = Site { at: FUNCTION, entry: &entry, rip_relative: &[6] };
            let hook: extern "system" fn(u64) -> u64 = counting;
            // SAFETY: our fake image, which nothing runs; a hook of the signature.
            unsafe {
                assert_eq!(place(image as usize, IMAGE, &site, hook as usize, &ORIGINAL), Ok(()));
                assert_eq!(run(0x5000), 0x4001);
                assert_eq!(CALLS.load(SeqCst), 1);
                let original: extern "system" fn(u64) -> u64 = std::mem::transmute(ORIGINAL.load(SeqCst));
                assert_eq!(original(0x5000), 0x4000, "the moved displacement still reads +0x800");
                assert_eq!(CALLS.load(SeqCst), 1, "the original does not call the hook");
                let after = std::slice::from_raw_parts(image.add(FUNCTION), 10);
                assert_eq!(after[0], 0xe9);
                assert!(after[5..].iter().all(|&b| b == 0xcc));
                assert_eq!(place(image as usize, IMAGE, &site, hook as usize, &ORIGINAL), Err(Refused::Differs));
                VirtualFree(image.cast(), 0, MEM_RELEASE);
            }
        }

        #[test]
        fn the_relay_keeps_the_callers_volatile_registers() {
            let image = fake_image();
            let entry = entry_of(image);
            // The hook wrecks r8 to r11, rdx and xmm1, and returns rcx.
            let hook_code: &[u8] = &[
                0x49, 0xc7, 0xc0, 0xff, 0xff, 0xff, 0xff, // mov r8, -1
                0x49, 0xc7, 0xc1, 0xff, 0xff, 0xff, 0xff, // mov r9, -1
                0x49, 0xc7, 0xc2, 0xff, 0xff, 0xff, 0xff, // mov r10, -1
                0x49, 0xc7, 0xc3, 0xff, 0xff, 0xff, 0xff, // mov r11, -1
                0x48, 0xc7, 0xc2, 0xff, 0xff, 0xff, 0xff, // mov rdx, -1
                0x66, 0x0f, 0xef, 0xc9, // pxor xmm1, xmm1
                0x48, 0x89, 0xc8, // mov rax, rcx
                0xc3, // ret
            ];
            let mut caller_code = vec![
                0x48, 0x83, 0xec, 0x28, // sub rsp, 28h
                0x41, 0xba, 0x77, 0x00, 0x00, 0x00, // mov r10d, 77h
                0x41, 0xb8, 0x00, 0x01, 0x00, 0x00, // mov r8d, 100h
                0xb9, 0x05, 0x00, 0x00, 0x00, // mov ecx, 5
                0x48, 0xb8, // mov rax, function
            ];
            // SAFETY: inside the fake image.
            unsafe {
                caller_code.extend((image.add(FUNCTION) as u64).to_le_bytes());
                caller_code.extend([
                    0xff, 0xd0, // call rax
                    0x4c, 0x01, 0xd0, // add rax, r10
                    0x4c, 0x01, 0xc0, // add rax, r8
                    0x48, 0x83, 0xc4, 0x28, // add rsp, 28h
                    0xc3, // ret
                ]);
                std::ptr::copy_nonoverlapping(hook_code.as_ptr(), image.add(0x400), hook_code.len());
                std::ptr::copy_nonoverlapping(caller_code.as_ptr(), image.add(0x500), caller_code.len());
                let original = AtomicUsize::new(0);
                let site = Site { at: FUNCTION, entry: &entry, rip_relative: &[6] };
                assert_eq!(place(image as usize, IMAGE, &site, image.add(0x400) as usize, &original), Ok(()));
                let caller: extern "system" fn() -> u64 = std::mem::transmute(image.add(0x500));
                assert_eq!(caller(), 5 + 0x77 + 0x100);
                VirtualFree(image.cast(), 0, MEM_RELEASE);
            }
        }

        static SEEN: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());

        /// Walks its own stack with the system's unwinder and keeps every
        /// return address it gets, as far as there is unwind data.
        extern "system" fn walking(_slot: u64) -> u64 {
            use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, RtlCaptureContext, RtlLookupFunctionEntry, RtlVirtualUnwind, UNW_FLAG_NHANDLER};
            #[repr(align(16))]
            struct Aligned(CONTEXT);
            // SAFETY: CONTEXT is plain data.
            let mut aligned = Aligned(unsafe { std::mem::zeroed() });
            let context = &mut aligned.0;
            let mut seen = Vec::new();
            // SAFETY: the system's own calls on a context of ours.
            unsafe {
                RtlCaptureContext(context);
                for _ in 0..8 {
                    let mut base = 0;
                    let entry = RtlLookupFunctionEntry(context.Rip, &mut base, std::ptr::null_mut());
                    if entry.is_null() {
                        break;
                    }
                    let (mut data, mut frame) = (std::ptr::null_mut(), 0);
                    RtlVirtualUnwind(UNW_FLAG_NHANDLER, base, context.Rip, entry, context, &mut data, &mut frame, std::ptr::null_mut());
                    seen.push(context.Rip);
                }
            }
            *SEEN.lock().unwrap() = seen;
            0
        }

        #[test]
        fn the_system_unwinds_through_the_relay_to_the_caller() {
            let image = fake_image();
            let entry = entry_of(image);
            let mut caller_code = vec![
                0x48, 0x83, 0xec, 0x28, // sub rsp, 28h
                0x48, 0xb8, // mov rax, function
            ];
            // SAFETY: inside the fake image.
            unsafe {
                caller_code.extend((image.add(FUNCTION) as u64).to_le_bytes());
                caller_code.extend([0xff, 0xd0, 0x48, 0x83, 0xc4, 0x28, 0xc3]); // call rax ; add rsp, 28h ; ret
                std::ptr::copy_nonoverlapping(caller_code.as_ptr(), image.add(0x500), caller_code.len());
                let return_to = image.add(0x500 + 16) as u64;
                let original = AtomicUsize::new(0);
                let site = Site { at: FUNCTION, entry: &entry, rip_relative: &[6] };
                let hook: extern "system" fn(u64) -> u64 = walking;
                assert_eq!(place(image as usize, IMAGE, &site, hook as usize, &original), Ok(()));
                let caller: extern "system" fn() -> u64 = std::mem::transmute(image.add(0x500));
                caller();
                let seen = SEEN.lock().unwrap().clone();
                let stub = (image.add(FUNCTION).read_unaligned() == 0xe9)
                    .then(|| image.add(FUNCTION + 5).wrapping_offset(i32::from_le_bytes(std::slice::from_raw_parts(image.add(FUNCTION + 1), 4).try_into().unwrap()) as isize) as u64)
                    .unwrap();
                assert!(seen.iter().any(|&rip| (stub..stub + 119).contains(&rip)), "the hook's frame returns into the relay: {seen:x?}");
                let at = seen.iter().position(|&rip| (stub..stub + 119).contains(&rip)).unwrap();
                assert_eq!(seen.get(at + 1), Some(&return_to), "past the relay is the caller: {seen:x?}");
                VirtualFree(image.cast(), 0, MEM_RELEASE);
            }
        }

        #[test]
        fn an_operand_outside_the_image_is_refused_and_nothing_written() {
            let image = fake_image();
            let entry = entry_of(image);
            let original = AtomicUsize::new(0);
            let site = Site { at: FUNCTION, entry: &entry, rip_relative: &[6] };
            // SAFETY: our fake image, which nothing runs.
            unsafe {
                let got = place(image as usize, 0x200, &site, 0x1234, &original);
                assert!(matches!(got, Err(Refused::Failed(_))), "{got:?}");
                assert_eq!(entry_of(image), entry);
                assert_eq!(original.load(SeqCst), 0);
                VirtualFree(image.cast(), 0, MEM_RELEASE);
            }
        }

        #[test]
        fn an_entry_outside_the_image_is_refused() {
            let image = fake_image();
            let entry = entry_of(image);
            let original = AtomicUsize::new(0);
            let site = Site { at: 0x20000, entry: &entry, rip_relative: &[6] };
            // SAFETY: our fake image, which nothing runs.
            unsafe {
                assert!(matches!(place(image as usize, IMAGE, &site, 0x1234, &original), Err(Refused::Failed(_))));
                assert_eq!(original.load(SeqCst), 0);
                VirtualFree(image.cast(), 0, MEM_RELEASE);
            }
        }
    }
}
