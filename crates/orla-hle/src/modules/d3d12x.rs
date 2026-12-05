//! `d3d12_xs.dll`: virtual memory setup, device creation, root signature
//! serialization. The device and everything it creates live in
//! `orla-gpu`.

use std::ffi::c_void;

use orla_gpu::device;
use orla_gpu::object::{HRESULT, Iid, Object};

use crate::{HleExport, HleModule};

/// Device creation; first hands the device the title's general allocator
/// (`XMemAlloc`, which honours the title's hooks) for resource memory.
extern "system" fn create_device(
    adapter: *const c_void,
    parameters: *const u32,
    iid: *const Iid,
    out: *mut *const Object,
) -> HRESULT {
    orla_gpu::resource::use_allocator(super::xmem::XMemAlloc, super::xmem::XMemFree);
    orla_gpu::resource::use_page_mapper(super::xmem::map_alias);
    // (In the call, or beside it with ORLA_ASYNC_ALIAS=1.)
    orla_gpu::resource::use_many_page_mapper(super::xmem::map_aliases_later);
    #[cfg(windows)]
    orla_gpu::on_failure(host_gpu_failed);
    device::create(adapter, parameters, iid, out)
}

/// A host GPU failure ends the run like a crash: reported to the crash log,
/// then the process ends as the console ends a title.
#[cfg(windows)]
fn host_gpu_failed(what: &str) -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    orla_loader::log_crash(&format!("Orla: host GPU failure: {what}"));
    orla_gpu::pipeline::known::flush_on_gpu_failure();
    const DXGI_ERROR_DEVICE_REMOVED: u32 = 0x887A_0005;
    // SAFETY: ends our own process.
    unsafe { TerminateProcess(GetCurrentProcess(), DXGI_ERROR_DEVICE_REMOVED) };
    unreachable!("the process has ended")
}

/// Translates `container` into the cache ([`use_shader_cache`]) ahead of
/// any run: whether it was there already, or why it does not translate.
pub fn precompile(container: &[u8]) -> Result<bool, String> {
    #[cfg(windows)]
    {
        orla_gpu::shader_cache::precompile(container)
    }
    #[cfg(not(windows))]
    {
        let _ = container;
        Err("no host".into())
    }
}

/// Persistent per-container result for the offline shader scanner.
#[cfg(windows)]
pub use orla_gpu::shader_cache::{precompile_stored, storage as shader_storage};

#[cfg(not(windows))]
pub fn precompile_stored(_: &[u8]) -> std::io::Result<(bool, Option<(std::path::PathBuf, u64)>)> {
    Err(std::io::Error::other("no persistent host shader cache on this platform"))
}

#[cfg(not(windows))]
pub fn shader_storage() -> Option<Option<u64>> { None }

/// Of the cached translations met since the start: those an earlier build
/// of the translator made, those translated again, and those that came out
/// different (`orla_gpu::shader_cache`).
pub fn stale_shaders() -> (u64, u64, u64) {
    #[cfg(windows)]
    {
        orla_gpu::shader_cache::stale_counts()
    }
    #[cfg(not(windows))]
    {
        (0, 0, 0)
    }
}

/// Offline warm-up (`Orla translate --warm`), by
/// [`precompile`]: whether it was translated now.
pub fn warm_shader(container: &[u8]) -> Result<bool, String> {
    #[cfg(windows)]
    {
        orla_gpu::shader_cache::precompile(container).map(|was_there| !was_there)
    }
    #[cfg(not(windows))]
    {
        let _ = container;
        Err("no shader cache on this host".into())
    }
}

/// Current shader translation cache build key (hex), including active
/// environment flags and host GPU capabilities.
pub fn translation_key() -> String {
    #[cfg(windows)]
    {
        orla_gpu::shader_cache::translation_hex()
    }
    #[cfg(not(windows))]
    {
        String::new()
    }
}

/// Keeps the host's translations of the title's shaders in `dir` (a
/// folder of the cache) across runs, and its compiled pipelines beside it
/// (`pipelines`).
pub fn use_shader_cache(dir: std::path::PathBuf) {
    #[cfg(windows)]
    {
        orla_gpu::pipeline::use_pipeline_cache(dir.with_file_name("pipelines"));
        orla_gpu::shader_cache::use_shader_cache(dir);
    }
    #[cfg(not(windows))]
    let _ = dir;
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "d3d12x",
        dlls: &["d3d12_xs.dll"],
        exports: vec![
            HleExport {
                name: "D3D12ConfigureVirtualMemoryX",
                address: device::configure_virtual_memory as *const () as usize,
            },
            HleExport {
                name: "D3D12XboxCreateDevice",
                address: create_device as *const () as usize,
            },
            HleExport {
                name: "D3D12SerializeRootSignature",
                address: orla_gpu::root::serialize as *const () as usize,
            },
            HleExport {
                name: "D3D12SerializeVersionedRootSignature",
                address: orla_gpu::root::serialize_versioned as *const () as usize,
            },
            // The AMD upscaler's (Series S).
            HleExport {
                name: "D3D12CreateRootSignatureDeserializer",
                address: orla_gpu::root::create_deserializer as *const () as usize,
            },
            // A data import: the title reads the id at this address.
            HleExport {
                name: "IID_ID3D12Device",
                address: (&raw const device::IID) as usize,
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HleResolver, HostPolicy};
    use orla_loader::ImportResolver;
    use orla_loader::Resolution;
    use orla_pe::ImportSymbol;

    #[test]
    fn the_interface_id_import_is_bound_to_data() {
        let symbol = ImportSymbol::Name {
            hint: 0,
            name: "IID_ID3D12Device".into(),
        };
        let r = HleResolver::new(HostPolicy::none());
        let Resolution::Found { address, .. } = r.resolve("d3d12_xs.dll", &symbol) else {
            panic!("not bound");
        };
        // SAFETY: the address is our static id.
        assert_eq!(unsafe { *(address as *const [u8; 16]) }, device::IID);
    }
}
