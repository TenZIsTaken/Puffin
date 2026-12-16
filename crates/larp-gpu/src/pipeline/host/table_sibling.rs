//! Build both mesh PSOs before publishing a shared enlarged signature.
//! On any refusal, retain the original root, shader and retry policy.
use super::{
    GraphicsState, Stage, USER_DATA_SPACE, code_bytes, mesh_pipeline, root_param_dwords,
    root_signature,
};
use crate::pipeline::blobs;
use crate::shader_cache::TranslationMode;
use larp_shader::emit::{self, ProjectedMesh};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{IUnknown, Interface};

pub(crate) struct Alternate {
    pub(crate) pso: ID3D12PipelineState,
    pub(crate) unknown: IUnknown,
    pub(crate) entries: Box<[(u8, u32)]>,
    pub(crate) width: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(n: u32) -> D3D12_ROOT_PARAMETER1 {
        D3D12_ROOT_PARAMETER1 {
            ShaderVisibility: D3D12_SHADER_VISIBILITY_MESH,
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0,
                    RegisterSpace: USER_DATA_SPACE,
                    Num32BitValues: n,
                },
            },
        }
    }

    #[test]
    fn wide_root_is_atomic_and_refuses_incompatible_layouts() {
        let mut layout = [block(48), block(8)];
        let wide = widen(&layout, 1, 8, 16).unwrap();
        assert_eq!(root_param_dwords(&wide), 64);
        assert_eq!(root_param_dwords(&layout), 56);
        for (param, before, after) in [(0, 8, 16), (1, 8, 13), (1, 8, 4), (1, 8, 20), (2, 8, 16)] {
            assert!(widen(&layout, param, before, after).is_none());
        }
        layout[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        assert!(widen(&layout, 1, 8, 16).is_none());
        layout[1] = block(8);
        layout[1].Anonymous.Constants.ShaderRegister = 1;
        assert!(widen(&layout, 1, 8, 16).is_none());
    }

    #[test]
    fn extra_shader_does_not_claim_the_warm_manifest() {
        let _ = blobs::take_last_name();
        let (answer, skipped) = blobs::unless_on_disk(true, || {
            blobs::supplemental_mesh(|| {
                assert!(!blobs::passed_over());
                42
            })
        });
        assert_eq!((answer, skipped), (42, false));
        assert!(blobs::take_last_name().is_none());
    }
}

pub(super) struct Pair {
    pub(super) name: String,
    pub(super) param: u32,
    pub(super) root: ID3D12RootSignature,
    pub(super) baseline: windows::core::Result<ID3D12PipelineState>,
    pub(super) sibling: Box<Alternate>,
}

fn selected(hash: &str) -> bool {
    static SELECT: OnceLock<String> = OnceLock::new();
    let spec = SELECT.get_or_init(|| {
        if larp_core::host::on_wine() {
            return String::new();
        }
        std::env::var("LARP_MESH_TABLES").unwrap_or_default()
    });
    spec == "1" || (hash.len() == 16 && spec.split(',').any(|s| s == hash))
}

#[derive(Hash, PartialEq, Eq)]
struct Key([u8; 32], [u8; 32], TranslationMode);

#[derive(Default)]
struct Cache {
    bytes: usize,
    by_key: HashMap<
        Key,
        (
            std::sync::Weak<super::Translated>,
            Option<Arc<ProjectedMesh>>,
        ),
    >,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);
const MAX_BYTES: usize = 16 << 20;
const MAX_KEYS: usize = 2048;

pub(in crate::pipeline) fn clear() -> u64 {
    let old = std::mem::take(&mut *CACHE.lock().unwrap_or_else(|e| e.into_inner()));
    old.bytes as u64
}

pub(super) fn compile(stage: &Stage, actual: &[u8]) -> Option<Arc<ProjectedMesh>> {
    let t = stage.translated();
    let source = &stage.shader.container;
    if actual.is_empty()
        || source.is_empty()
        || !stage.plan.lists
        || t.replaced
        || t.mode.quad
        || t.mode.unpromoted
        || t.mode.indexed_disabled
        || t.host.stage != larp_shader::HwStage::Ms
        || t.host.indexed_srv_inputs()?.is_empty()
    {
        return None;
    }
    let key = Key(
        *blake3::hash(source).as_bytes(),
        *blake3::hash(actual).as_bytes(),
        t.mode,
    );
    if let Some((owner, hit)) = CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .by_key
        .get(&key)
        .cloned()
        && std::ptr::eq(owner.as_ptr(), t)
    {
        return hit;
    }
    let result = t.mode.scoped(|| {
        // A link can change instructions while retaining the exact bindings.
        let fresh = emit::translate(source).ok()?;
        if t.matching_dxil(fresh)?.as_slice() != actual {
            return None;
        }
        emit::project_mesh_tables(source, &t.host).map(Arc::new)
    });
    let size = result.as_ref().map_or(0, |r| {
        r.dxil.len() + std::mem::size_of_val(r.entries.as_slice())
    });
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.by_key.len() < MAX_KEYS
        && size <= MAX_BYTES - cache.bytes
        && !cache.by_key.contains_key(&key)
    {
        cache.bytes += size;
        // Hold only allocation identity. Shed translations and independent
        // metadata owners must re-establish exact bindings on their own.
        cache.by_key.insert(
            key,
            (Arc::downgrade(&stage.plan.translation), result.clone()),
        );
    }
    result
}

fn widen(
    params: &[D3D12_ROOT_PARAMETER1],
    param: u32,
    before: u32,
    after: u32,
) -> Option<Vec<D3D12_ROOT_PARAMETER1>> {
    let mut enlarged = params.to_vec();
    let p = enlarged.get_mut(param as usize)?;
    if p.ParameterType != D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS
        || p.ShaderVisibility != D3D12_SHADER_VISIBILITY_MESH
        || before == 0
        || before > after
        || after % 4 != 0
        || after > emit::stage_root_cap(larp_shader::HwStage::Ms)
    {
        return None;
    }
    // SAFETY: the checked tag denotes this member of the union.
    let b0 = unsafe { &mut p.Anonymous.Constants };
    if b0.ShaderRegister != 0 || b0.RegisterSpace != USER_DATA_SPACE || b0.Num32BitValues != before
    {
        return None;
    }
    b0.Num32BitValues = after;
    (root_param_dwords(&enlarged) <= emit::ROOT_SIGNATURE_DWORDS).then_some(enlarged)
}

static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(crate) fn chosen(projected: bool) {
    COUNTS[2 + usize::from(projected)].fetch_add(1, Relaxed);
}

pub(crate) fn report() {
    let counts = COUNTS.each_ref().map(|v| v.swap(0, Relaxed));
    if counts != [0; 4] {
        tracing::info!(
            ?counts,
            "mesh tables candidate, dual PSO, ordinary and projected binds (LARP_MESH_TABLES)"
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build(
    device: &ID3D12Device,
    stages: &[Stage],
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
) -> Option<Pair> {
    let stage = stages.first()?;
    if !selected(&stage.shader.hash)
        || stages.iter().any(|s| {
            let t = s.translated();
            t.replaced || s.lean || s.quad || s.fallback || t.mode.quad || t.mode.unpromoted
        })
    {
        return None;
    }
    let (param, before) = stage.user_data?;
    if before != stage.translated().host.user_data_dwords() {
        return None;
    }
    let projected = compile(stage, code_bytes(&ms))?;
    COUNTS[0].fetch_add(1, Relaxed);
    let enlarged = widen(params, param, before, projected.width)?;
    let (root, blob) = root_signature(device, &enlarged, samplers, flags).ok()?;
    let mut key = blob.to_vec();
    key.extend_from_slice(places);
    let blob_name =
        |bytes: &[u8]| blobs::name("mesh triangles", &key, &[bytes, code_bytes(&ps)], state);
    let code = D3D12_SHADER_BYTECODE {
        pShaderBytecode: projected.dxil.as_ptr().cast(),
        BytecodeLength: projected.dxil.len(),
    };
    let extra = blob_name(&projected.dxil);
    let pso =
        blobs::supplemental_mesh(|| mesh_pipeline(device, &root, code, ps, g, mask, depth, &extra))
            .inspect_err(|err| tracing::warn!(?err, "mesh table sibling refused"))
            .ok()?;
    let unknown = pso.cast::<IUnknown>().ok()?;
    let name = blob_name(code_bytes(&ms));
    let baseline = mesh_pipeline(device, &root, ms, ps, g, mask, depth, &name);
    if let Err(error) = &baseline {
        if !blobs::passed_over() {
            tracing::warn!(
                ?error,
                "widened mesh baseline refused, restoring original root"
            );
            return None;
        }
        // Honor the original warm manifest skip without a retry.
    } else {
        COUNTS[1].fetch_add(1, Relaxed);
        tracing::debug!(shader = %stage.shader.hash, before, width = projected.width,
            entries = projected.entries.len(), "mesh table siblings ready");
    }
    Some(Pair {
        name,
        param,
        root,
        baseline,
        sibling: Box::new(Alternate {
            pso,
            unknown,
            entries: projected.entries.clone().into(),
            width: projected.width,
        }),
    })
}
