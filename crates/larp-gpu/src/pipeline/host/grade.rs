//! A private twin of the final color pass. Keep the title PSO and root
//! untouched. The twin has identical stages except for a digest-pinned
//! pixel program reading the same three buffers as constant buffers.
use super::*;
use crate::draw::fullscreen_capture::vertex;

mod original;
pub(crate) use original::Original;

pub(crate) const ORIGINAL: &str =
    "104f3b4fe5710bbbb8ded6eab537f1e48ac7ed74bc4ce79556f10a35cb11664e";
pub(crate) const TRIAL: &str = "7adccc5a9eaa1dd237d0420f0e9f9c7905eeb6e325a58692b8d4a4cf8d886d54";
pub(crate) const COMPACT: &str = "47335340d789ac73c661cb9f74d795c3ef240898e17ae43d08ab65ce803fd2b1";
pub(crate) const BUNDLE: &str = "30dfff441923b992c3cae67a454015a9f750df1bf45bfec142b4e6c3e440cfbe";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Variant {
    Constants,
    Compact,
    Bundle,
}

impl Variant {
    pub(crate) fn digest(self) -> &'static str {
        match self {
            Self::Constants => TRIAL,
            Self::Compact => COMPACT,
            Self::Bundle => BUNDLE,
        }
    }

    fn identify(len: usize, digest: &str) -> Option<Self> {
        match (len, digest) {
            (15928, TRIAL) => Some(Self::Constants),
            (15116, COMPACT) if cfg!(all(windows, not(feature = "diagnostics"))) => Some(Self::Compact),
            (15984, BUNDLE) if cfg!(all(windows, not(feature = "diagnostics"))) => Some(Self::Bundle),
            _ => None,
        }
    }

    pub(crate) fn count(self) -> u32 {
        match self {
            Self::Constants | Self::Bundle => 3,
            Self::Compact => 4,
        }
    }
}

pub(crate) struct Twin {
    pub(crate) variant: Variant,
    pub(crate) vertex: Option<vertex::Contract>,
    pub(crate) original: Option<Arc<Original>>,
    pub(crate) root: ID3D12RootSignature,
    pub(crate) pso: ID3D12PipelineState,
    pub(crate) parameters: Vec<Parameter>,
    pub(crate) format: DXGI_FORMAT,
}

#[derive(Clone, Copy)]
pub(crate) enum Parameter {
    Constants(u32),
    Table,
    Cbv,
    Srv,
}

fn program() -> Option<(&'static [u8], Variant)> {
    static CODE: OnceLock<Option<(Vec<u8>, Variant)>> = OnceLock::new();
    CODE.get_or_init(|| {
        if !crate::draw::fullscreen_capture::twin_requested() {
            return None;
        }
        let path = std::path::PathBuf::from(std::env::var_os("LARP_FULLSCREEN_TWIN")?);
        let read = || {
            use std::io::Read;
            if !path.is_absolute() {
                return None;
            }
            let mut data = Vec::new();
            std::fs::File::open(path)
                .ok()?
                .take(15985)
                .read_to_end(&mut data)
                .ok()?;
            let variant = Variant::identify(data.len(), blake3::hash(&data).to_hex().as_str())?;
            Some((data, variant))
        };
        let data = read();
        if data.is_none() {
            tracing::warn!("fullscreen twin requires the pinned CBV trial program");
        }
        data
    })
    .as_ref()
    .map(|(code, variant)| (code.as_slice(), *variant))
}

fn eligible(desc: &D3D12_GRAPHICS_PIPELINE_STATE_DESC) -> bool {
    let target = desc.BlendState.RenderTarget[0];
    desc.NumRenderTargets == 1
        && desc.SampleDesc.Count == 1
        && desc.SampleDesc.Quality == 0
        && desc.SampleMask & 1 != 0
        && desc.PrimitiveTopologyType == D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE
        && !desc.DepthStencilState.DepthEnable.as_bool()
        && !desc.DepthStencilState.StencilEnable.as_bool()
        && !desc.BlendState.AlphaToCoverageEnable.as_bool()
        && !target.BlendEnable.as_bool()
        && !target.LogicOpEnable.as_bool()
        && target.RenderTargetWriteMask == D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8
        && desc.GS.BytecodeLength == 0
        && desc.HS.BytecodeLength == 0
        && desc.DS.BytecodeLength == 0
        && desc.StreamOutput.NumEntries == 0
        && desc.StreamOutput.NumStrides == 0
}

fn layout(params: &[D3D12_ROOT_PARAMETER1], variant: Variant) -> Option<Vec<Parameter>> {
    let extra = 2 * variant.count() + if variant == Variant::Bundle { 2 } else { 0 };
    if root_param_dwords(params).checked_add(extra)? > larp_shader::emit::ROOT_SIGNATURE_DWORDS {
        return None;
    }
    params
        .iter()
        .map(|p| {
            Some(match p.ParameterType {
                D3D12_ROOT_PARAMETER_TYPE_CBV => Parameter::Cbv,
                D3D12_ROOT_PARAMETER_TYPE_SRV => Parameter::Srv,
                D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE => Parameter::Table,
                // SAFETY: the parameter type identifies the live union member.
                D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS => {
                    Parameter::Constants(unsafe { p.Anonymous.Constants.Num32BitValues })
                }
                _ => return None,
            })
        })
        .collect()
}

// The guest's s_swappc_b64 vertex-fetch call conservatively marks both
// buffer and address stores. Only these two complete, reviewed host VS
// containers have the read-only instruction streams in windows-grade-eligibility.md.
// This exception is local to the replay probe. Keep all scheduling flags.
const TABLE_VS: &str = "b28abf91dd5404cbba4d68ec64b6651fa40c9461fe24e75881e5443d28b6fec1";
const INDEXED_VS: &str = "539c479722729aef42bb37b67e0e5703ce035c42b3f7cd83c702325d09351670";

fn audited_vertex(stores: [bool; 3], indexed: bool, size: usize, digest: &str) -> bool {
    stores == [true, true, false]
        && matches!(
            (indexed, size, digest),
            (false, 3697, TABLE_VS) | (true, 3641, INDEXED_VS)
        )
}

pub(super) fn build(
    device: &ID3D12Device,
    stages: &[Stage],
    desc: &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    flags: D3D12_ROOT_SIGNATURE_FLAGS,
    grade_root: (&ID3D12RootSignature, &Arc<[u8]>),
) -> Option<Box<Twin>> {
    let (code, variant) = program()?;
    let [vs, ps] = stages else { return None };
    if vs.shader.hash != "7affbd5bbaa830f3"
        || ps.shader.hash != "7c649c422f6208e4"
        || !eligible(desc)
        || stages.iter().any(|s| {
            s.quad
                || s.fallback
                || s.lean
                || !s.root_uavs.is_empty()
                || !s.promoted_table_uavs.is_empty()
                || s.promoted_uav_bundle.is_some()
        })
    {
        return None;
    }
    let vertex = vs.translated();
    let pixel = ps.translated();
    let bytes = code_bytes(&desc.VS);
    if vertex.host.stage != larp_shader::HwStage::Vs
        || vertex.replaced
        || pixel.host.stage != larp_shader::HwStage::Ps
        || !pixel.replaced
        || pixel.stores
        || pixel.stores_by_address
        || pixel.stores_images
        || !audited_vertex(
            [vertex.stores, vertex.stores_by_address, vertex.stores_images],
            vertex.host.indexed_srvs(),
            bytes.len(),
            blake3::hash(bytes).to_hex().as_str(),
        )
        || blake3::hash(code_bytes(&desc.PS)).to_hex().as_str() != ORIGINAL
    {
        return None;
    }
    let mut twin = make(device, desc, params, samplers, flags, code, variant)?;
    // SAFETY: same live shader and input layout passed synchronously to
    // CreateGraphicsPipelineState above. No pointer escapes the contract.
    twin.vertex = unsafe { vertex::Contract::from_pso(desc) };
    if crate::descriptor::host::physical::enabled() && twin.vertex.is_some() {
        // SAFETY: this is the accepted original descriptor and its exact
        // root, still borrowing the same live input and shader slices.
        twin.original = unsafe {
            Original::capture(desc, grade_root, params.len(), samplers.len(), flags)
        };
    }
    Some(twin)
}

fn make(
    device: &ID3D12Device,
    desc: &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    params: &[D3D12_ROOT_PARAMETER1],
    samplers: &[D3D12_STATIC_SAMPLER_DESC],
    flags: D3D12_ROOT_SIGNATURE_FLAGS,
    code: &[u8],
    variant: Variant,
) -> Option<Box<Twin>> {
    let parameters = layout(params, variant)?;
    let mut extended = params.to_vec();
    for reg in 128..128 + variant.count() {
        extended.push(D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                    ShaderRegister: reg,
                    RegisterSpace: ROOT_CBV_SPACE,
                    Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        });
    }
    // Preserve SRV bounds checks including the three raw buffers. Each
    // descriptor is an exact copy into a private, immutable visible run.
    let range = D3D12_DESCRIPTOR_RANGE1 {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 23,
        BaseShaderRegister: 0,
        RegisterSpace: 2,
        Flags: D3D12_DESCRIPTOR_RANGE_FLAG_DESCRIPTORS_VOLATILE | D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE,
        OffsetInDescriptorsFromTableStart: 0,
    };
    if variant == Variant::Bundle {
        extended.push(D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 131,
                    RegisterSpace: ROOT_CBV_SPACE,
                    Num32BitValues: 1,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        });
        extended.push(D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE1 {
                    NumDescriptorRanges: 1,
                    pDescriptorRanges: &range,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        });
    }
    let (root, _) = root_signature(device, &extended, samplers, flags).ok()?;
    // The caller borrowed the original root in a ManuallyDrop field.
    // Copy the remaining descriptor by value without cloning its COM pointer.
    let trial = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        // SAFETY: root lives through synchronous PSO creation and is retained.
        pRootSignature: unsafe { std::mem::transmute_copy(&root) },
        PS: D3D12_SHADER_BYTECODE {
            pShaderBytecode: code.as_ptr().cast(),
            BytecodeLength: code.len(),
        },
        CachedPSO: Default::default(),
        ..*desc
    };
    // SAFETY: all the source stage slices, inputs and the trial program remain live.
    let pso = unsafe {
        super::compiler_guard::create(
            PipelineDesc::Graphics(device, &trial),
            "fullscreen-twin",
            "trial",
        )
    }
    .map_err(|e| tracing::warn!(%e, "fullscreen twin PSO refused"))
    .ok()?;
    Some(Box::new(Twin {
        variant,
        vertex: None,
        original: None,
        root,
        pso,
        parameters,
        format: desc.RTVFormats[0],
    }))
}

#[cfg(test)]
pub(crate) fn test_variant(
    device: &ID3D12Device,
    desc: &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    params: &[D3D12_ROOT_PARAMETER1],
    code: &[u8],
    variant: Variant,
) -> Box<Twin> {
    assert!(eligible(desc));
    make(
        device,
        desc,
        params,
        &[],
        D3D12_ROOT_SIGNATURE_FLAG_NONE,
        code,
        variant,
    )
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_audited_vertex_programs_and_exact_store_profiles_can_repeat() {
        for (indexed, size, digest) in [(false, 3697, TABLE_VS), (true, 3641, INDEXED_VS)] {
            let flags = [true, true, false];
            assert!(audited_vertex(flags, indexed, size, digest));
            for bits in 0..8 {
                let stores = [bits & 1 != 0, bits & 2 != 0, bits & 4 != 0];
                assert_eq!(audited_vertex(stores, indexed, size, digest), stores == flags);
            }
            assert!(!audited_vertex(flags, !indexed, size, digest));
            assert!(!audited_vertex(flags, indexed, size - 1, digest));
            assert!(!audited_vertex(flags, indexed, size, &digest[..16]));
            let unknown = blake3::hash(&vec![0; size]).to_hex();
            assert!(!audited_vertex(flags, indexed, size, unknown.as_str()));
        }
    }

    #[test]
    fn twin_requires_a_single_opaque_color_write() {
        let mut d = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            NumRenderTargets: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            SampleMask: 1,
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            ..Default::default()
        };
        d.BlendState.RenderTarget[0].RenderTargetWriteMask = 15;
        assert!(eligible(&d));
        d.BlendState.RenderTarget[0].BlendEnable = true.into();
        assert!(!eligible(&d));
        d.BlendState.RenderTarget[0].BlendEnable = false.into();
        d.DepthStencilState.StencilEnable = true.into();
        assert!(!eligible(&d));
        d.DepthStencilState.StencilEnable = false.into();
        d.SampleMask = 0;
        assert!(!eligible(&d));
    }

    #[test]
    fn twin_reserves_all_cbvs_and_rejects_unordered_access() {
        let param = |words| D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER1_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    Num32BitValues: words,
                    ..Default::default()
                },
            },
            ..Default::default()
        };
        assert!(layout(&[param(58)], Variant::Constants).is_some());
        assert!(layout(&[param(59)], Variant::Constants).is_none());
        assert!(layout(&[param(56)], Variant::Compact).is_some());
        assert!(layout(&[param(57)], Variant::Compact).is_none());
        assert!(layout(&[param(56)], Variant::Bundle).is_some());
        assert!(layout(&[param(57)], Variant::Bundle).is_none());
        assert_eq!(Variant::identify(15984, COMPACT), None);
        assert_eq!(Variant::identify(15928, BUNDLE), None);
        #[cfg(all(windows, not(feature = "diagnostics")))]
        assert_eq!(Variant::identify(15984, BUNDLE), Some(Variant::Bundle));
        assert_eq!(Variant::identify(15928, TRIAL), Some(Variant::Constants));
        assert_eq!(Variant::identify(15928, COMPACT), None);
        assert_eq!(Variant::identify(15116, TRIAL), None);
        assert_eq!(Variant::identify(15116, &COMPACT[..60]), None);
        #[cfg(all(windows, not(feature = "diagnostics")))]
        assert_eq!(Variant::identify(15116, COMPACT), Some(Variant::Compact));
        assert!(
            layout(&[D3D12_ROOT_PARAMETER1 {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                ..Default::default()
            }], Variant::Constants)
            .is_none()
        );
    }
}
