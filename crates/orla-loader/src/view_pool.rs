//! The title's function that gives a view slot back to its pool of single
//! views runs ours first (`ORLA_VIEW_SLOT_WATCH`, `ORLA_VIEW_SLOT_HOLD`;
//! `orla_gpu::slotfree`), off without them.
//!
//! What the title does (game_scarlett_master.exe 1.0.2.1, image offsets):
//! `+0x4fb0580(slot)`, with `rcx` the address of the slot's 32-byte record,
//! pushes the slot onto the pool's free list. The list is last in, first
//! out; the link goes into the record's first dword; there is no frame
//! count, no fence and no device call. Its first two instructions subtract
//! the pool's base, a global read rip-relative.
//!
//! The patch: those ten bytes, compared first, become a jump to ours
//! ([`crate::detour`]), and the function as it was stays callable. Another
//! build is left alone and said so.

use crate::detour::Site;

/// The function's offset in the image.
pub const FREE_AT: usize = 0x4fb_0580;
/// `mov rax, rcx ; sub rax, [rip+disp32]` (the pool's base): the bytes
/// compared and moved.
pub const ENTRY: [u8; 10] = [0x48, 0x89, 0xc8, 0x48, 0x2b, 0x05, 0x5e, 0x6f, 0x63, 0x02];
/// Where the `disp32` of [`ENTRY`] is.
pub const RIP_RELATIVE: [usize; 1] = [6];

/// The function as the detour wants it.
pub fn site() -> Site<'static> {
    Site { at: FREE_AT, entry: &ENTRY, rip_relative: &RIP_RELATIVE }
}

/// The line logged when the detour is in place.
pub fn placed_line() -> String {
    format!("view pool: the title's free function at title+{FREE_AT:#x} runs ours first (ORLA_VIEW_SLOT_WATCH, ORLA_VIEW_SLOT_HOLD)")
}

/// The address of the global that holds the pool's base, for the image at
/// `base`.
pub fn pool_base_at(base: usize) -> Option<usize> {
    crate::detour::operand(base.checked_add(FREE_AT)?, &ENTRY, RIP_RELATIVE[0])
}

/// Puts `hook` (an `extern "system" fn(slot: u64) -> u64`) in the free
/// function of the image of `size` bytes at `base`; `original` gets where
/// the function as it was can be called. The address of the pool's base
/// global when it is placed, saying what was done in the log either way.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet; `hook` is a
/// function of that signature that does not unwind and lives as long as the
/// image.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize, hook: usize, original: &std::sync::atomic::AtomicUsize) -> Option<usize> {
    use crate::detour::{Refused, place};
    let site = format_args!("{FREE_AT:#x}");
    // SAFETY: as the caller says.
    match unsafe { place(base, size, &self::site(), hook, original) } {
        Ok(()) => {
            tracing::info!("{}", placed_line());
            let at = pool_base_at(base);
            if at.is_none() {
                tracing::warn!("view pool: the pool's base global is out of reach; nothing is recorded");
            }
            at
        }
        Err(Refused::Differs) => {
            tracing::warn!(%site, "view pool: not detoured, the title's bytes there are not the ones expected (another build?); ORLA_VIEW_SLOT_WATCH and ORLA_VIEW_SLOT_HOLD do nothing");
            None
        }
        Err(Refused::Failed(why)) => {
            tracing::warn!(%site, why, "view pool: not detoured; ORLA_VIEW_SLOT_WATCH and ORLA_VIEW_SLOT_HOLD do nothing");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_is_two_whole_instructions_with_one_displacement() {
        assert_eq!(ENTRY.len(), 10);
        assert!(crate::detour::check(&ENTRY, &RIP_RELATIVE).is_ok());
        assert_eq!(ENTRY[..3], [0x48, 0x89, 0xc8]);
        assert_eq!(ENTRY[3..6], [0x48, 0x2b, 0x05]);
        assert_eq!(site().at, FREE_AT);
    }

    #[test]
    fn the_placed_line_names_the_offset_to_search_for() {
        let line = placed_line();
        assert!(line.contains("title+0x4fb0580"), "{line}");
        assert!(line.contains("ORLA_VIEW_SLOT_WATCH") && line.contains("ORLA_VIEW_SLOT_HOLD"));
    }

    #[test]
    fn the_pool_base_is_where_the_entry_reads_it() {
        assert_eq!(crate::detour::operand(0x4fb_0580, &ENTRY, 6), Some(0x75e_74e8));
        assert_eq!(pool_base_at(0x1_4000_0000), Some(0x1_4000_0000 + 0x75e_74e8));
        assert_eq!(pool_base_at(0x1_4000_0000).unwrap() % 8, 0);
    }
}
