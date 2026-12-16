//! Optional offscreen sibling for 2..=4 ordinary MS b0 records. The normal
//! PSO, signature and binding plan remain intact. No dispatch is authorized
//! by the existence of a sibling. Equal X, Y=Z=1 per original command,
//! equal non-MS-b0 state, ownership, hazards and raster order still need
//! separate proof at publication.
use super::{
    GraphicsState, HostPipeline, Stage, USER_DATA_SPACE, code_bytes, mesh_pipeline, root_flags,
    root_param_dwords, root_signature,
};
use crate::pipeline::{Dxil, blobs};
use larp_shader::{HwStage, emit, native::ResourceType};
use std::sync::OnceLock;
use windows::Win32::Graphics::Direct3D12::*;

const MAX_CAPACITY: u32 = 4;

pub(crate) struct Batch {
    pub(crate) pso: ID3D12PipelineState,
    pub(crate) root: ID3D12RootSignature,
    /// DWORDs per complete ordinary MS record, including padding. The
    /// sibling's root parameter reserves width * capacity DWORDs.
    pub(crate) width: u32,
    pub(crate) param: u32,
    pub(crate) capacity: u32,
    /// Number of root parameters, including this one (not a DWORD cost).
    pub(crate) parameters: u32,
}

type Pair = ([u8; 16], [u8; 16]);

fn pair(mesh: &str, pixel: &str) -> Option<Pair> {
    fn key(s: &str) -> Option<[u8; 16]> {
        let bytes = <[u8; 16]>::try_from(s.as_bytes()).ok()?;
        bytes.iter().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b)).then_some(bytes)
    }
    Some((key(mesh)?, key(pixel)?))
}

fn parse(spec: &str) -> Option<Vec<Pair>> {
    let mut pairs = Vec::new();
    for token in spec.split(',') {
        let (m, p) = token.split_once('+')?;
        pairs.push(pair(m, p)?);
    }
    pairs.sort_unstable();
    (!pairs.windows(2).any(|w| w[0] == w[1])).then_some(pairs)
}

pub(super) fn enabled(mesh: &str, pixel: &str) -> bool {
    static SPEC: OnceLock<Option<Vec<Pair>>> = OnceLock::new();
    let Some(pairs) = SPEC.get_or_init(|| {
        if larp_core::host::on_wine() || std::env::var_os("LARP_ROOT_REPLAY_CAPTURE").is_some() {
            return None;
        }
        parse(&std::env::var("LARP_MESH_BATCH").ok()?)
    }) else {
        return false;
    };
    pair(mesh, pixel).is_some_and(|key| pairs.binary_search(&key).is_ok())
}

fn ordinary(s: &Stage, stage: HwStage) -> bool {
    if s.quad || s.fallback || s.lean || s.walks_listed || s.heap_structures {
        return false;
    }
    let t = s.translated();
    let h = &t.host;
    let source = &s.shader.container;
    h.stage == stage
        && !source.is_empty()
        && &blake3::hash(source).to_hex()[..16] == s.shader.hash.as_str()
        && !t.mode.quad
        && !t.mode.unpromoted
        && !t.replaced
        // The native store scan marks undecodable or indirect code as
        // writing. Also exclude read-only UAVs and ambiguous view classes.
        && !t.stores
        && !t.stores_by_address
        && !t.stores_images
        && t.used.iter().all(|r| {
            matches!(r.kind, ResourceType::Srv | ResourceType::Sampler | ResourceType::Cbv)
        })
        && h.root_indexed_views.is_empty()
        && h.root_uavs.is_empty()
        && h.promoted_table_uavs.is_empty()
        && s.root_uavs.is_empty()
        && s.promoted_table_uavs.is_empty()
        && s.promoted_uav_bundle.is_none()
        && s.user_data.map_or(0, |(_, width)| width) == h.user_data_dwords()
}

fn widen(
    params: &[D3D12_ROOT_PARAMETER1],
    (param, width): (u32, u32),
    pixel: Option<(u32, u32)>,
) -> Option<(Vec<D3D12_ROOT_PARAMETER1>, u32)> {
    if !(8..=emit::ROOT_SIGNATURE_DWORDS / 2).contains(&width)
        || width % 4 != 0
        || params.len() > emit::ROOT_SIGNATURE_DWORDS as usize
    {
        return None;
    }
    // Only the two ordinary b0 blocks can be constants. Require the
    // selected stage positions, visibilities and sizes exactly. Retain
    // every other root index and the caller's live descriptor ranges.
    let mut found = [None; 2];
    for (i, p) in params.iter().enumerate() {
        match p.ParameterType {
            D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS => {
                let slot = match p.ShaderVisibility {
                    D3D12_SHADER_VISIBILITY_MESH => 0,
                    D3D12_SHADER_VISIBILITY_PIXEL => 1,
                    _ => return None,
                };
                // SAFETY: this parameter has the checked constants tag.
                let b = unsafe { p.Anonymous.Constants };
                let size = b.Num32BitValues;
                if b.ShaderRegister != 0
                    || b.RegisterSpace != USER_DATA_SPACE
                    || !(1..=emit::ROOT_SIGNATURE_DWORDS).contains(&size)
                    || size % 4 != 0
                    || found[slot].replace((i as u32, size)).is_some()
                {
                    return None;
                }
            }
            D3D12_ROOT_PARAMETER_TYPE_CBV
            | D3D12_ROOT_PARAMETER_TYPE_SRV
            | D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE => {}
            _ => return None,
        }
    }
    if found != [Some((param, width)), pixel] {
        return None;
    }
    // The ordinary promotion budgets are per stage. The actual limit on
    // an already frozen, widened *pair* is the complete serialized root.
    // Charge shared parameters once, including the original MS b0 once.
    // Leave the parameter count and all indices unchanged. A single record
    // would add a new PSO without grouping any work.
    let other = root_param_dwords(params).checked_sub(width)?;
    let available = emit::ROOT_SIGNATURE_DWORDS.checked_sub(other)?;
    let capacity = (available / width).min(MAX_CAPACITY);
    if capacity < 2 {
        return None;
    }
    let mut out = params.to_vec();
    out[param as usize].Anonymous.Constants.Num32BitValues = width * capacity;
    (root_param_dwords(&out) <= emit::ROOT_SIGNATURE_DWORDS).then_some((out, capacity))
}

#[cfg(test)]
fn check_archive(mesh: &str, capacity: u32, candidate: &[u8]) {
    // A different capacity changes both b0 extent annotations and the
    // contract with the driver. Never fall back to a wider artifact.
    const DIRS: [&str; 3] = ["LARP_TEST_BATCH_DIR_2", "LARP_TEST_BATCH_DIR_3", "LARP_TEST_BATCH_DIR"];
    // Preserve the existing K4 driver smoke check without a comparison
    // archive. Shorter siblings must always present an explicit control.
    if capacity == 4 && DIRS.iter().all(|name| std::env::var_os(name).is_none()) {
        return;
    }
    let name = DIRS[(capacity - 2) as usize];
    let dir = std::env::var_os(name).unwrap_or_else(|| panic!("missing K={capacity} archive {name}"));
    let path = std::path::PathBuf::from(dir).join(format!("{mesh}.batch.dxil"));
    assert!(path.is_absolute());
    assert!(
        std::fs::read(&path).unwrap() == candidate,
        "different K={capacity} batch shader at {path:?}"
    );
    eprintln!("batch shader matched {mesh} bytes={}", candidate.len());
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build(
    device: &ID3D12Device,
    base: &HostPipeline,
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    flags: D3D12_ROOT_SIGNATURE_FLAGS,
    places: &[u8],
    state: &str,
    ms: D3D12_SHADER_BYTECODE,
    ps: D3D12_SHADER_BYTECODE,
    g: &GraphicsState,
    mask: u32,
    depth: bool,
    link: Option<&(Dxil, Dxil)>,
) -> Option<Box<Batch>> {
    let [m, p] = base.stages.as_slice() else { return None };
    if !enabled(&m.shader.hash, &p.shader.hash)
        || link.is_some()
        || !base.mesh
        || base.compute
        || base.quad_stage
        || base.record.is_some()
        || base.table_sibling.is_some()
        || base.grade.is_some()
        || m.shader.stage != "mesh"
        || p.shader.stage != "pixel"
        || flags != root_flags(false, true, true, false, true)
        || mask != g.sample_mask
        || mask != base.sample_mask
        || !ordinary(m, HwStage::Ms)
        || !ordinary(p, HwStage::Ps)
    {
        return None;
    }
    let (param, width) = m.user_data?;
    let (enlarged, capacity) = widen(params, (param, width), p.user_data)?;
    let selected = code_bytes(&ms);
    let pixel = code_bytes(&ps);
    if selected.is_empty() || pixel.is_empty() {
        return None;
    }
    // Both comparisons cover the full selected program and binding ABI.
    // Use the emitter directly so an optional retranslation neither reads
    // nor populates the ordinary shader cache. The emitter compares the
    // MS after all translation attempts, including retries.
    let b = p.translated();
    let fresh = b.mode.scoped(|| emit::translate(&p.shader.container)).ok()?;
    if b.matching_dxil(fresh)? != pixel {
        return None;
    }
    let a = m.translated();
    let bytes = a.mode.scoped(|| {
        emit::batch_mesh_stage_with_capacity(&m.shader.container, &a.host, selected, capacity)
    })?;
    #[cfg(test)]
    check_archive(&m.shader.hash, capacity, &bytes);
    let (root, blob) = root_signature(device, &enlarged, samplers, flags).ok()?;
    let mut key = blob.to_vec();
    key.extend_from_slice(places);
    let name = blobs::name("mesh triangles", &key, &[&bytes, pixel], state);
    let code = D3D12_SHADER_BYTECODE {
        pShaderBytecode: bytes.as_ptr().cast(),
        BytecodeLength: bytes.len(),
    };
    let pso = blobs::record_mesh("batch", &name, || {
        mesh_pipeline(device, &root, code, ps, g, mask, depth, &name)
    })
    .inspect_err(|error| tracing::warn!(?error, "optional mesh batch PSO refused"))
    .ok()?;
    Some(Box::new(Batch {
        pso,
        root,
        width,
        param,
        capacity,
        parameters: enlarged.len() as u32,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(vis: D3D12_SHADER_VISIBILITY, width: u32) -> D3D12_ROOT_PARAMETER1 {
        D3D12_ROOT_PARAMETER1 {
            ShaderVisibility: vis,
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0,
                    RegisterSpace: USER_DATA_SPACE,
                    Num32BitValues: width,
                },
            },
        }
    }

    #[test]
    fn complete_lowercase_pair_list_or_nothing() {
        let m = "0123456789abcdef";
        let p = "fedcba9876543210";
        let exact = format!("{m}+{p}");
        let list = parse(&format!("{p}+{p},{exact}")).unwrap();
        assert!(list.contains(&pair(m, p).unwrap()));
        assert!(!list.contains(&pair(p, m).unwrap()));
        for bad in ["", "1", m, "+", "0123456789ABCDEF+fedcba9876543210",
                    "0123456789abcdeg+fedcba9876543210", "0123456789abcdef+fedcba987654321"] {
            assert!(parse(bad).is_none());
            assert!(parse(&format!("{exact},{bad}")).is_none());
        }
        assert!(parse(&format!("{exact},{exact}")).is_none());
    }

    #[test]
    fn full_root_includes_both_stages_and_other_bindings() {
        let srv = D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
            ..Default::default()
        };
        let mut params = vec![srv, block(D3D12_SHADER_VISIBILITY_MESH, 12),
                              block(D3D12_SHADER_VISIBILITY_PIXEL, 12), srv];
        let (root, capacity) = widen(&params, (1, 12), Some((2, 12))).unwrap();
        assert_eq!(capacity, 4);
        assert_eq!(root_param_dwords(&root), 64);
        assert_eq!(root_param_dwords(&params), 28);
        assert_eq!(root[0].ParameterType, D3D12_ROOT_PARAMETER_TYPE_SRV);
        assert_eq!(root[3].ParameterType, D3D12_ROOT_PARAMETER_TYPE_SRV);
        // SAFETY: these two positions are constants in the checked root.
        unsafe {
            assert_eq!(root[1].Anonymous.Constants.Num32BitValues, 48);
            assert_eq!(root[2].Anonymous.Constants.Num32BitValues, 12);
        }
        params.push(srv);
        let (root, capacity) = widen(&params, (1, 12), Some((2, 12))).unwrap();
        assert_eq!(capacity, 3);
        assert_eq!(root_param_dwords(&root), 54);
    }

    #[test]
    fn largest_complete_capacity_or_drop_the_sibling() {
        let table = D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            ..Default::default()
        };
        // Cross every limit by exactly one DWORD. These are shape-only
        // placeholders. No descriptor range pointer is read or serialized.
        for width in (8..=32).step_by(4) {
            for extra in 0..=64 {
                let mut params = vec![block(D3D12_SHADER_VISIBILITY_MESH, width)];
                params.extend(std::iter::repeat_n(table, extra as usize));
                let expected = (2..=4).rev().find(|&k| k * width + extra <= 64);
                let actual = widen(&params, (0, width), None);
                assert_eq!(actual.as_ref().map(|(_, k)| *k), expected, "{width} + {extra}");
                if let Some((root, k)) = actual {
                    assert_eq!(root.len(), params.len());
                    assert_eq!(root_param_dwords(&root), k * width + extra);
                }
                assert_eq!(root_param_dwords(&params), width + extra);
            }
        }
    }

    #[test]
    fn reject_overlapping_or_inexact_root_state() {
        let ms = block(D3D12_SHADER_VISIBILITY_MESH, 8);
        let ps = block(D3D12_SHADER_VISIBILITY_PIXEL, 8);
        let valid = |params: &[D3D12_ROOT_PARAMETER1]| widen(params, (0, 8), Some((1, 8))).is_some();
        assert!(valid(&[ms, ps]));
        assert!(!valid(&[ps, ms]));
        assert!(!valid(&[ms, ms]));
        assert!(!valid(&[ms, ps, ps]));
        assert!(!valid(&[ms]));
        assert!(!valid(&[block(D3D12_SHADER_VISIBILITY_ALL, 8), ps]));
        assert!(!valid(&[ms, block(D3D12_SHADER_VISIBILITY_PIXEL, 12)]));
        for n in [0, 1, 4, 7, 17, 33, 36, u32::MAX] {
            assert!(widen(&[block(D3D12_SHADER_VISIBILITY_MESH, n)], (0, n), None).is_none());
        }
        let mut wrong = ms;
        wrong.Anonymous.Constants.ShaderRegister = 1;
        assert!(!valid(&[wrong, ps]));
        wrong = ms;
        wrong.Anonymous.Constants.RegisterSpace = USER_DATA_SPACE + 1;
        assert!(!valid(&[wrong, ps]));
        wrong.ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
        assert!(!valid(&[ms, ps, wrong]));
    }
}
