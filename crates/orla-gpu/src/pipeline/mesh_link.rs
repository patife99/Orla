//! Per-pipeline mesh and pixel translations. A shader shared by two materials
//! keeps its original interface outside the pair that proved a field unused.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};

use super::{KEPT, Shader, Translated, library};
use crate::shader_cache;
use orla_shader::HwStage;
use orla_shader::emit::{HostShader, specialize_mesh_pixel};

pub(super) struct Linked {
    pub mesh: Arc<Translated>,
    pub pixel: Arc<Translated>,
}

type PairCell = Arc<OnceLock<Option<Arc<Linked>>>>;
static PAIRS: OnceLock<Mutex<HashMap<blake3::Hash, PairCell>>> = OnceLock::new();
static CACHE: OnceLock<PathBuf> = OnceLock::new();

/// Shared by play and warm workers, including workers without a driver library.
pub(super) fn use_folder(pipelines: &Path) {
    let _ = CACHE.set(pipelines.join("mesh-links"));
}

// Include the actual cached bytecode as well as the native inputs. Previously
// built base shaders can still be present when an update is first launched.
fn key(mesh: &[u8], pixel: &[u8], base_mesh: &[u8], base_pixel: &[u8]) -> blake3::Hash {
    let mut h = blake3::Hasher::new_derive_key("Orla linked mesh and pixel cache version 1");
    h.update(env!("ORLA_TRANSLATOR").as_bytes());
    h.update(&shader_cache::translation());
    for part in [mesh, pixel, base_mesh, base_pixel] {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part);
    }
    h.finalize()
}

pub(super) fn for_stages(mesh: &Shader, pixel: &Shader) -> Option<Arc<Linked>> {
    let original_mesh = mesh.translated()?;
    if !original_mesh.mesh_fit_candidate {
        return None;
    }
    let original_pixel = pixel.translated()?;
    // A per-shader diagnostic can deliberately produce a different translation.
    // Preserve it instead of re-emitting that shader without its private override.
    if std::env::var("ORLA_ZERO_MIP_LOADS").is_ok_and(|names| {
        names
            .split(',')
            .map(str::trim)
            .any(|s| s == mesh.hash || s == pixel.hash)
    }) {
        return None;
    }
    let id = key(
        &mesh.container,
        &pixel.container,
        &original_mesh.host.dxil,
        &original_pixel.host.dxil,
    );
    let cell = PAIRS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(id)
        .or_default()
        .clone();
    // No map lock is held during storage I/O or code generation. Other PSOs
    // with the same two stages wait only for this pair.
    cell.get_or_init(|| {
        let path = CACHE.get().map(|dir| dir.join(id.to_hex().as_str()));
        let cached = path.as_ref().and_then(|file| std::fs::read(file).ok())
            .and_then(|bytes| decode_pair(&id, &bytes));
        let (ms, ps) = match cached {
            Some(pair) => {
                tracing::info!(mesh = %mesh.hash, pixel = %pixel.hash, cache_key = %id, "loaded linked mesh outputs");
                pair
            }
            None => {
                let result = match specialize_mesh_pixel(&mesh.container, &pixel.container, &original_mesh.host, &original_pixel.host) {
                    Ok(result) => result?,
                    Err(error) => {
                        tracing::warn!(mesh = %mesh.hash, pixel = %pixel.hash, %error, "could not link mesh outputs");
                        return None;
                    }
                };
                tracing::info!(mesh = %mesh.hash, pixel = %pixel.hash, cache_key = %id, removed = ?result.removed,
                    before_bytes = result.output_bytes_before, after_bytes = result.output_bytes_after, "linked mesh outputs");
                if let Some(path) = path
                    && let Err(error) = save_pair(&path, &id, &result.mesh, &result.pixel)
                {
                    tracing::warn!(%error, path = %path.display(), "linked shaders available in memory; disk write failed");
                }
                (result.mesh, result.pixel)
            }
        };
        if let Some(folder) = std::env::var_os("ORLA_SHADER_SAVE") {
            let folder = Path::new(&folder);
            for (stage, code) in [("mesh", &ms.dxil), ("pixel", &ps.dxil)] {
                let file = folder.join(format!("{}-{}.linked.{stage}.dxil", mesh.hash, pixel.hash));
                if let Err(error) = library::write_atomically(&file, code) {
                    tracing::warn!(%error, path = %file.display(), "could not save diagnostic linked shader");
                }
            }
        }
        Some(Arc::new(Linked {
            mesh: stage_variant(original_mesh, ms),
            pixel: stage_variant(original_pixel, ps),
        }))
    }).clone()
}

fn stage_variant(original: &Translated, host: HostShader) -> Arc<Translated> {
    let tables = crate::draw::TablePlan::new(&original.used, &host.root_indexed_views);
    KEPT[2].fetch_add(1, Ordering::Relaxed);
    KEPT[3].fetch_add(host.dxil.len() as u64, Ordering::Relaxed);
    Arc::new(Translated {
        host,
        mesh_fit_candidate: false,
        threads: original.threads,
        used: original.used.clone(),
        tables,
        stores: original.stores,
        stores_by_address: original.stores_by_address,
        picks: Default::default(),
    })
}

fn encode_pair(key: &blake3::Hash, mesh: &HostShader, pixel: &HostShader) -> Vec<u8> {
    let ms = shader_cache::encode(mesh, "");
    let ps = shader_cache::encode(pixel, "");
    let mut data = Vec::with_capacity(40 + ms.len() + ps.len());
    data.extend_from_slice(&[0; 32]);
    data.extend_from_slice(&(ms.len() as u64).to_le_bytes());
    data.extend(ms);
    data.extend(ps);
    let digest = blake3::keyed_hash(key.as_bytes(), &data[32..]);
    data[..32].copy_from_slice(digest.as_bytes());
    data
}

fn decode_pair(key: &blake3::Hash, bytes: &[u8]) -> Option<(HostShader, HostShader)> {
    let (digest, payload) = bytes.split_at_checked(32)?;
    if blake3::keyed_hash(key.as_bytes(), payload).as_bytes() != digest {
        return None;
    }
    let (length, data) = payload.split_at_checked(8)?;
    let len = usize::try_from(u64::from_le_bytes(length.try_into().ok()?)).ok()?;
    let (ms, ps) = data.split_at_checked(len)?;
    let (ms, _) = shader_cache::decode(ms)?;
    let (ps, _) = shader_cache::decode(ps)?;
    (ms.stage == HwStage::Ms && ps.stage == HwStage::Ps).then_some((ms, ps))
}

fn save_pair(
    path: &Path,
    id: &blake3::Hash,
    mesh: &HostShader,
    pixel: &HostShader,
) -> std::io::Result<()> {
    std::fs::create_dir_all(
        path.parent()
            .expect("linked shader cache has a parent directory"),
    )?;
    library::write_atomically(path, &encode_pair(id, mesh, pixel))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shader(stage: HwStage) -> HostShader {
        HostShader {
            stage,
            dxil: vec![1, 2, 3],
            user_data: vec![],
            samplers: vec![],
            static_samplers: vec![],
            root_cbvs: vec![2],
            root_srvs: vec![],
            root_uavs: vec![],
            root_indexed_views: vec![],
        }
    }

    #[test]
    fn a_linked_cache_entry_preserves_both_stages_or_neither() {
        let key = blake3::hash(b"mesh and first pixel");
        let ms = shader(HwStage::Ms);
        let ps = shader(HwStage::Ps);
        let mut blob = encode_pair(&key, &ms, &ps);
        assert_eq!(decode_pair(&key, &blob), Some((ms.clone(), ps.clone())));
        assert!(decode_pair(&blake3::hash(b"mesh and a different pixel"), &blob).is_none());
        assert!(decode_pair(&key, &encode_pair(&key, &ps, &ms)).is_none());
        blob.pop();
        assert!(decode_pair(&key, &blob).is_none());
    }
}
