//! Placing addresses for a report: the image mapping an address is in, and
//! the unwind table's function covering it. Used when a window ends, never
//! while a thread is suspended.

use std::collections::HashMap;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::Diagnostics::Debug::RtlLookupFunctionEntry;
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};

use super::report::{Located, Module, Resolver};
use crate::crash::read_memory;

/// The module an address is in: its base, or `None` for no module.
fn module_base(address: u64) -> Option<usize> {
    let mut module: HMODULE = null_mut();
    // SAFETY: looks up the module containing `address`; no reference taken.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            address as usize as *const u16,
            &mut module,
        )
    };
    (found != 0 && !module.is_null()).then_some(module as usize)
}

/// The file name of the module at `base` (no folder).
pub(super) fn file_name(base: usize) -> String {
    if base == 0 {
        return "-".to_string();
    }
    let mut path = [0u16; 260];
    // SAFETY: the buffer length is passed; an unknown module gives length 0.
    let len = unsafe { GetModuleFileNameW(base as HMODULE, path.as_mut_ptr(), path.len() as u32) };
    let path = String::from_utf16_lossy(&path[..(len as usize).min(path.len())]);
    path.rsplit('\\').next().unwrap_or(&path).to_string()
}

/// The module this code is in.
fn our_module() -> Option<usize> {
    module_base(our_module as *const () as usize as u64)
}

/// Places addresses with the system's own tables. The title image is
/// module 0; the others are numbered from 1 as they first appear.
pub(super) struct Placer {
    title: usize,
    ours: Option<usize>,
    modules: HashMap<usize, (u32, String)>,
    placed: HashMap<u64, (Option<usize>, u64, Option<(u64, u64)>)>,
}

impl Placer {
    pub(super) fn new(title: usize) -> Self {
        Placer {
            title,
            ours: our_module(),
            modules: HashMap::new(),
            placed: HashMap::new(),
        }
    }

    /// The module's index, numbering it if it is new.
    fn index_of(&mut self, base: usize) -> u32 {
        if let Some((index, _)) = self.modules.get(&base) {
            return *index;
        }
        let index = if base == self.title {
            0
        } else {
            u32::try_from(self.modules.values().filter(|(i, _)| *i != 0).count() + 1)
                .unwrap_or(u32::MAX)
        };
        self.modules.insert(base, (index, file_name(base)));
        index
    }

    fn place(address: u64) -> (Option<usize>, u64, Option<(u64, u64)>) {
        let Some(base) = module_base(address) else {
            return (None, 0, None);
        };
        let rva = address - base as u64;
        let mut image = 0;
        // SAFETY: looks up the function table entry covering `address`;
        // nothing keeps a reference to the entry past this call.
        let entry = unsafe { RtlLookupFunctionEntry(address, &mut image, null_mut()) };
        let function = if entry.is_null() {
            None
        } else {
            // SAFETY: a non-null entry belongs to `image`, which the lookup
            // wrote; its addresses are offsets into that image.
            let (begin, end) = unsafe { ((*entry).BeginAddress, (*entry).EndAddress) };
            let shift = image.wrapping_sub(base as u64);
            Some((
                shift.wrapping_add(u64::from(begin)),
                shift.wrapping_add(u64::from(end)),
            ))
        };
        (Some(base), rva, function)
    }
}

impl Resolver for Placer {
    fn locate(&mut self, address: u64) -> Located {
        let (base, rva, function) = match self.placed.get(&address) {
            Some(known) => *known,
            None => {
                let placed = Self::place(address);
                self.placed.insert(address, placed);
                placed
            }
        };
        match base {
            None => Located {
                module: None,
                rva: 0,
                function: None,
                ours: false,
            },
            Some(base) => {
                let module = self.index_of(base);
                Located {
                    module: Some(module),
                    rva,
                    function,
                    ours: self.ours == Some(base),
                }
            }
        }
    }

    fn follows_syscall(&mut self, address: u64) -> bool {
        let mut bytes = [0u8; 2];
        address
            .checked_sub(2)
            .is_some_and(|at| read_memory(at as usize, &mut bytes))
            && bytes == [0x0f, 0x05]
    }

    fn modules(&self) -> Vec<Module> {
        let mut all: Vec<Module> = self
            .modules
            .iter()
            .map(|(&base, (index, name))| Module {
                index: *index,
                base: base as u64,
                name: name.clone(),
            })
            .collect();
        all.sort_unstable_by_key(|m| m.index);
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The title is module 0 whenever it appears; the others are numbered
    /// from 1 as they first appear.
    #[test]
    fn modules_are_numbered_by_first_appearance_with_the_title_first() {
        let mut placer = Placer::new(0x4000);
        assert_eq!(placer.index_of(0x9000), 1);
        assert_eq!(placer.index_of(0x4000), 0);
        assert_eq!(placer.index_of(0x7000), 2);
        assert_eq!(placer.index_of(0x9000), 1);
        let seen: Vec<(u32, u64)> = placer.modules().iter().map(|m| (m.index, m.base)).collect();
        assert_eq!(seen, [(0, 0x4000), (1, 0x9000), (2, 0x7000)]);
    }

    /// An address in our own image is ours, and is placed in a module with
    /// a function; one in no image is placed nowhere.
    #[test]
    fn an_address_is_placed_in_its_image() {
        let here = modules_are_numbered_by_first_appearance_with_the_title_first as *const () as usize;
        let mut placer = Placer::new(0);
        let at = placer.locate(here as u64);
        assert!(at.ours && at.module == Some(1), "{:?}", at.module);
        assert!(at.function.is_some_and(|(b, e)| (b..e).contains(&at.rva)));
        assert!(placer.locate(8).module.is_none());
    }
}
