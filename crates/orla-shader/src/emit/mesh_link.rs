//! Per-pipeline mesh output specialization. The ordinary per-container cache
//! remains independent of which pixel shader a later pipeline links to it.
use std::{cell::RefCell, collections::BTreeSet};

use super::{
    HostShader, USER_MESH_SPLIT,
    bitcode::Interface,
    container::{MESH_OUTPUT_LIMIT, SigElement, mesh_output_bytes},
    shader::{Mesh, Shader},
};
use crate::{Container, FourCC, HwStage, RootType, ShaderError};

type Semantic = (String, u32);

/// Both modules belong to this link. In particular, use the returned mesh's
/// user data when determining its dispatch multiplier (one group).
#[derive(Debug)]
pub struct MeshPixelSpecialization {
    pub mesh: HostShader,
    pub pixel: HostShader,
    pub removed: Vec<(String, u32)>,
    /// Bytes that the original outputs would require in one unsplit group.
    pub output_bytes_before: u64,
    pub output_bytes_after: u64,
}

fn split_factor(shader: &HostShader) -> u32 {
    shader
        .user_data
        .iter()
        .find(|u| u.root == RootType::Other(USER_MESH_SPLIT))
        .map_or(1, |u| u.dword)
}

/// Works with previously cached HostShaders. Only the small part headers,
/// PSV limits and signature masks are read. May be memoized by mesh identity.
pub fn mesh_pixel_fit_candidate(mesh: &HostShader) -> bool {
    if mesh.stage != HwStage::Ms {
        return false;
    }
    cached_output_bytes(&mesh.dxil)
        .is_some_and(|bytes| split_factor(mesh) == 4 || bytes > MESH_OUTPUT_LIMIT)
}

fn single_view_info(p: &[u8], stage: u8) -> Option<&[u8]> {
    let size = u32::from_le_bytes(p.get(..4)?.try_into().ok()?) as usize;
    let info = p.get(4..4usize.checked_add(size)?)?;
    // PSVRuntimeInfo1 ShaderStage and UsesViewID. Per-view output storage
    // depends on pipeline view instancing; this linker only fits single-view.
    (*info.get(24)? == stage && *info.get(25)? == 0).then_some(info)
}

fn cached_output_bytes(dxil: &[u8]) -> Option<u64> {
    let c = Container::parse(dxil).ok()?;
    let info = single_view_info(c.part(FourCC::PSV0)?.data, 13)?;
    let maximum = |at| {
        Some(
            u64::from(u16::from_le_bytes(info.get(at..at + 2)?.try_into().ok()?))
                .next_multiple_of(32),
        )
    };
    let components = |kind| {
        let data = match c.part(kind) {
            Some(part) => part.data,
            None => return Some(0u64),
        };
        let count = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
        let at = u32::from_le_bytes(data.get(4..8)?.try_into().ok()?) as usize;
        let rows = data.get(at..at.checked_add(count.checked_mul(32)?)?)?;
        Some(
            rows.chunks_exact(32)
                .map(|r| u64::from((r[24] & 15).count_ones()))
                .sum::<u64>(),
        )
    };
    Some(4 * (maximum(12)? * components(FourCC::OSG1)? + maximum(14)? * components(FourCC::PSG1)?))
}

struct MeshFields {
    limits: Mesh,
    vertices: Vec<SigElement>,
    primitives: Vec<SigElement>,
}

struct PixelFields {
    inputs: Vec<SigElement>,
    read: BTreeSet<usize>,
}

enum Pass {
    ObserveMesh(Option<MeshFields>),
    ObservePixel(Option<PixelFields>),
    Remove {
        stage: HwStage,
        fields: BTreeSet<Semantic>,
        verified: bool,
    },
}

// Lowering may retry a stage with a different wave strategy. Scope the link
// pass to this caller across those retries, like the wave overrides in lower.
thread_local! { static PASS: RefCell<Option<Pass>> = const { RefCell::new(None) }; }

struct Restore(Option<Pass>);
impl Drop for Restore {
    fn drop(&mut self) {
        PASS.set(self.0.take());
    }
}

fn run(source: &[u8], pass: Pass) -> Result<(HostShader, Pass), ShaderError> {
    let _restore = Restore(PASS.replace(Some(pass)));
    let host = super::translate(source)?;
    let pass = PASS.take().expect("active specialization");
    Ok((host, pass))
}

pub(super) fn emitting_unsplit_mesh() -> bool {
    PASS.with_borrow(|pass| {
        matches!(
            pass,
            Some(Pass::Remove {
                stage: HwStage::Ms,
                ..
            })
        )
    })
}

fn key(field: &SigElement) -> Semantic {
    (field.name.to_ascii_uppercase(), field.index)
}

fn drop_fields(shader: &mut Shader, interface: Interface, removed: &BTreeSet<Semantic>) -> bool {
    let fields = match interface {
        Interface::PixelInput => &mut shader.inputs,
        Interface::VertexOutput => &mut shader.outputs,
        Interface::PrimitiveOutput => &mut shader.prims,
    };
    let mut next = 0;
    let map: Vec<_> = fields
        .iter()
        .map(|f| {
            if f.kind == 0 && removed.contains(&key(f)) {
                return None;
            }
            let id = next;
            next += 1;
            Some(id)
        })
        .collect();
    if next as usize == fields.len() {
        return true;
    }
    let Some(uses) = shader.m.signature_accesses(interface, fields.len()) else {
        return false;
    };
    if !shader.m.remap_signature(interface, &uses, &map) {
        return false;
    }
    fields.retain(|f| f.kind != 0 || !removed.contains(&key(f)));
    true
}

pub(super) fn after_optimization(shader: &mut Shader) {
    PASS.with_borrow_mut(|pass| match pass {
        Some(Pass::ObservePixel(result)) if shader.pixel => {
            *result = shader
                .m
                .signature_accesses(Interface::PixelInput, shader.inputs.len())
                .map(|accesses| PixelFields {
                    inputs: shader.inputs.clone(),
                    read: accesses.into_iter().map(|(_, id)| id).collect(),
                });
        }
        Some(Pass::ObserveMesh(result)) => {
            *result = shader.mesh.map(|limits| MeshFields {
                limits,
                vertices: shader.outputs.clone(),
                primitives: shader.prims.clone(),
            });
        }
        Some(Pass::Remove {
            stage,
            fields,
            verified,
        }) => {
            *verified = match stage {
                HwStage::Ps if shader.pixel => drop_fields(shader, Interface::PixelInput, fields),
                HwStage::Ms if shader.mesh.is_some() => {
                    drop_fields(shader, Interface::VertexOutput, fields)
                        && drop_fields(shader, Interface::PrimitiveOutput, fields)
                }
                _ => false,
            };
        }
        _ => {}
    });
}

fn choose_fields(mesh: &MeshFields, pixel: &PixelFields) -> Option<(BTreeSet<Semantic>, u64, u64)> {
    let m = mesh.limits;
    let before = mesh_output_bytes(
        &mesh.vertices,
        &mesh.primitives,
        m.max_vertices,
        m.max_primitives,
    );
    if before <= MESH_OUTPUT_LIMIT {
        return None;
    }
    let all = mesh.vertices.iter().chain(&mesh.primitives);
    let mut candidates = Vec::new();
    for (fields, maximum) in [
        (&mesh.vertices, m.max_vertices),
        (&mesh.primitives, m.max_primitives),
    ] {
        for f in fields {
            if f.kind != 0 || f.cols == 0 {
                continue;
            }
            let matches = |other: &SigElement| {
                other.name.eq_ignore_ascii_case(&f.name) && other.index == f.index
            };
            if all.clone().filter(|other| matches(other)).count() != 1 {
                continue;
            }
            let mut consumer = pixel
                .inputs
                .iter()
                .enumerate()
                .filter(|(_, input)| matches(input));
            if let Some((id, input)) = consumer.next()
                && (consumer.next().is_some()
                    || input.kind != 0
                    || pixel.read.contains(&id)
                    || input.usage != 0)
            {
                continue;
            }
            let bytes = 4 * u64::from(maximum).next_multiple_of(32) * u64::from(f.cols);
            if bytes > 0 {
                candidates.push((key(f), bytes));
            }
        }
    }
    let mut selected = BTreeSet::new();
    let mut after = before;
    while after > MESH_OUTPUT_LIMIT {
        let need = after - MESH_OUTPUT_LIMIT;
        // Prefer the smallest single field that finishes the fit. Otherwise
        // take the largest saving, breaking ties in original signature order.
        let (i, _) = candidates
            .iter()
            .enumerate()
            .min_by_key(|(_, (_, bytes))| {
                if *bytes >= need {
                    (0, *bytes)
                } else {
                    (1, u64::MAX - *bytes)
                }
            })?;
        let (semantic, bytes) = candidates.remove(i);
        after -= bytes;
        selected.insert(semantic);
    }
    Some((selected, before, after))
}

/// Return a matched, freshly emitted pair only when a one-group mesh fits
/// without changing any consumed user semantic or any system value. Supply
/// the *original title containers* alongside their existing host translations.
/// Unknown signatures, changed compiler settings or insufficient savings leave
/// the caller's original pipeline available. Errors concern translation itself.
pub fn specialize_mesh_pixel(
    mesh_container: &[u8],
    pixel_container: &[u8],
    mesh: &HostShader,
    pixel: &HostShader,
) -> Result<Option<MeshPixelSpecialization>, ShaderError> {
    if pixel.stage != HwStage::Ps || !mesh_pixel_fit_candidate(mesh) {
        return Ok(None);
    }
    let single_view_pixel = Container::parse(&pixel.dxil).ok().is_some_and(|c| {
        c.part(FourCC::PSV0)
            .and_then(|p| single_view_info(p.data, 0))
            .is_some()
    });
    if !single_view_pixel {
        return Ok(None);
    }
    let (old_mesh, observed) = run(mesh_container, Pass::ObserveMesh(None))?;
    if old_mesh != *mesh {
        return Ok(None);
    }
    let Pass::ObserveMesh(Some(mut layout)) = observed else {
        return Ok(None);
    };
    match split_factor(mesh) {
        1 => {}
        // The existing four-way lowering emits three quarters of the 128
        // original vertices. Applying the link pass bypasses that split.
        4 if layout.limits.max_vertices == 96 => layout.limits.max_vertices = 128,
        _ => return Ok(None),
    }
    let (old_pixel, observed) = run(pixel_container, Pass::ObservePixel(None))?;
    if old_pixel != *pixel {
        return Ok(None);
    }
    let Pass::ObservePixel(Some(inputs)) = observed else {
        return Ok(None);
    };
    let Some((fields, before, after)) = choose_fields(&layout, &inputs) else {
        return Ok(None);
    };
    let apply = |source, stage| {
        let (host, pass) = run(
            source,
            Pass::Remove {
                stage,
                fields: fields.clone(),
                verified: false,
            },
        )?;
        Ok(matches!(pass, Pass::Remove { verified: true, .. }).then_some(host))
    };
    let Some(mesh) = apply(mesh_container, HwStage::Ms)? else {
        return Ok(None);
    };
    if split_factor(&mesh) != 1 || cached_output_bytes(&mesh.dxil) != Some(after) {
        return Ok(None);
    }
    let Some(pixel) = apply(pixel_container, HwStage::Ps)? else {
        return Ok(None);
    };
    Ok(Some(MeshPixelSpecialization {
        mesh,
        pixel,
        removed: fields.into_iter().collect(),
        output_bytes_before: before,
        output_bytes_after: after,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::bitcode::{Attr, Bin};

    fn element(index: u32, cols: u8) -> SigElement {
        SigElement {
            name: "TEXCOORD".into(),
            index,
            kind: 0,
            comp: 9,
            interp: 2,
            row: Some(index),
            col: 0,
            cols,
            usage: 0,
            half: false,
        }
    }

    #[test]
    fn linked_mesh_selects_dead_element_and_keeps_system_values_and_live_columns() {
        let mut vertices: Vec<_> = (0..16).map(|i| element(i, 4)).collect();
        vertices[0].name = "SV_Position".into();
        vertices[0].kind = 3;
        vertices.push(element(16, 2));
        let mut pixel = PixelFields {
            inputs: vertices.clone(),
            read: (1..16).collect(),
        };
        let mesh = MeshFields {
            limits: Mesh {
                max_vertices: 128,
                max_primitives: 128,
                topology: 2,
            },
            vertices,
            primitives: vec![],
        };
        let (fields, before, after) = choose_fields(&mesh, &pixel).unwrap();
        assert_eq!(fields, BTreeSet::from([("TEXCOORD".into(), 16)]));
        assert_eq!((before, after), (33792, 32768));
        pixel.read.insert(16);
        assert!(choose_fields(&mesh, &pixel).is_none());
    }

    #[test]
    fn attribution_and_unknown_element_ids_cannot_be_dropped() {
        let mut s = Shader::new(true);
        let old_id = s.m.i32(2);
        let col = s.m.i8(1);
        let zero = s.m.i32(0);
        let vertex = s.m.i8(0);
        s.op(
            s.entry,
            "attributeAtVertex.f32",
            Attr::ReadNone,
            s.t.f32,
            137,
            &[old_id, zero, col, vertex],
        );
        let uses = s.m.signature_accesses(Interface::PixelInput, 3).unwrap();
        assert_eq!(uses[0].1, 2);
        assert!(!s.m.remap_signature(Interface::PixelInput, &uses, &[Some(0), Some(1), None]));
        assert!(s.m.remap_signature(Interface::PixelInput, &uses, &[Some(0), None, Some(1)]));
        assert_eq!(
            s.m.signature_accesses(Interface::PixelInput, 2).unwrap()[0].1,
            1
        );
        let dynamic = s.m.bin(s.entry, Bin::Add, zero, old_id);
        s.op(
            s.entry,
            "loadInput.f32",
            Attr::ReadNone,
            s.t.f32,
            4,
            &[dynamic, zero, col, zero],
        );
        assert!(s.m.signature_accesses(Interface::PixelInput, 3).is_none());
    }

    #[test]
    fn unknown_intrinsics_keep_original_interfaces() {
        let mut shader = Shader::new(true);
        shader.op(
            shader.entry,
            "futureOpcode.f32",
            Attr::ReadNone,
            shader.t.f32,
            999,
            &[],
        );
        for interface in [
            Interface::PixelInput,
            Interface::VertexOutput,
            Interface::PrimitiveOutput,
        ] {
            assert!(shader.m.signature_accesses(interface, 0).is_none());
        }
    }

    #[test]
    fn cached_modules_require_known_single_view_stage() {
        let mut data = [0u8; 52];
        data[..4].copy_from_slice(&48u32.to_le_bytes());
        for stage in [0, 13] {
            data[28] = stage;
            data[29] = 0;
            assert!(single_view_info(&data, stage).is_some());
            assert!(single_view_info(&data, 5).is_none());
            data[29] = 1;
            assert!(single_view_info(&data, stage).is_none());
        }
        assert!(single_view_info(&data[..28], 0).is_none());
    }

    #[test]
    fn linked_mesh_budget_includes_primitive_fields_and_alignment() {
        let mut vertices: Vec<_> = (0..16).map(|i| element(i, 4)).collect();
        let flat = element(16, 1);
        let pixel = PixelFields {
            inputs: vertices.clone(),
            read: (0..16).collect(),
        };
        let mesh = MeshFields {
            limits: Mesh {
                max_vertices: 120,
                max_primitives: 33,
                topology: 2,
            },
            vertices: std::mem::take(&mut vertices),
            primitives: vec![flat],
        };
        let (fields, before, after) = choose_fields(&mesh, &pixel).unwrap();
        assert_eq!(fields, BTreeSet::from([("TEXCOORD".into(), 16)]));
        assert_eq!((before, after), (33024, 32768));
    }
}
