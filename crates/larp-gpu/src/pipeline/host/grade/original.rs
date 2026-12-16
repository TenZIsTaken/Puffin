//! Accepted graphics PSO input for the one reviewed grading program.
//! No COM handles, compiler cache payloads, title pointers, descriptor
//! padding or formatted Debug representations belong to this archive.
//! The serialized original root includes all static samplers. The trial
//! root and replacement pixel stage never enter this module.

use super::*;
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::Path;

pub(crate) struct Original {
    root: Arc<[u8]>,
    vs: Box<[u8]>,
    ps: Box<[u8]>,
    state: Box<[u8]>,
}

// The same immutable bytes were accepted by CreateRootSignature. Check
// the envelope here too: the cache name may have a private suffix and
// the trial root carries extra parameters. No second serialization.
fn root_matches(
    bytes: &[u8],
    parameters: usize,
    samplers: usize,
    flags: D3D12_ROOT_SIGNATURE_FLAGS,
) -> bool {
    if !(68..=131_072).contains(&bytes.len()) || !bytes.len().is_multiple_of(4) {
        return false;
    }
    let Ok(container) = larp_shader::Container::parse(bytes) else {
        return false;
    };
    let [part] = container.parts.as_slice() else {
        return false;
    };
    if container.size != bytes.len()
        || container.version != (1, 0)
        || part.fourcc != larp_shader::FourCC::RTS0
        || part.offset != 36
        || part.data.len() + 44 != bytes.len()
    {
        return false;
    }
    // A serialized v1.1 header contains two DWORD count/offset pairs.
    let word = |i: usize| u32::from_le_bytes(part.data[4 * i..4 * i + 4].try_into().unwrap());
    let table = |i: usize, count: usize, stride: usize| {
        let offset = word(i + 1) as usize;
        word(i) as usize == count
            && (count == 0
                || (offset >= 24
                    && offset.is_multiple_of(4)
                    && part
                        .data
                        .len()
                        .checked_sub(offset)
                        .is_some_and(|room| count <= room / stride)))
    };
    word(0) == D3D_ROOT_SIGNATURE_VERSION_1_1.0 as u32
        && (1..=64).contains(&parameters)
        && table(1, parameters, 12)
        && table(3, samplers, 52)
        && word(5) == flags.0 as u32
}

const MAGIC: &[u8; 8] = b"PFPSO001";
const POSITION: &[u8; 8] = b"POSITION";
const WORDS: usize = 135;
const SIZE: usize = MAGIC.len() + 4 * WORDS + POSITION.len();

// Disabled channels are still archived, including unused target slots.
// A zeroed optional description is representable. Reject stray values
// outside defined enums, typeless RTV/DSV formats and unknown high bits.
fn blend_ok(t: &D3D12_RENDER_TARGET_BLEND_DESC) -> bool {
    let blend = t.BlendEnable.as_bool();
    let factor = |v: D3D12_BLEND| matches!(v.0, 1..=11 | 14..=21) || (!blend && v.0 == 0);
    let op = |v: D3D12_BLEND_OP| matches!(v.0, 1..=5) || (!blend && v.0 == 0);
    [t.SrcBlend, t.DestBlend, t.SrcBlendAlpha, t.DestBlendAlpha]
        .into_iter()
        .all(factor)
        && op(t.BlendOp)
        && op(t.BlendOpAlpha)
        && (0..=15).contains(&t.LogicOp.0)
        && t.RenderTargetWriteMask <= 15
}

fn color(format: DXGI_FORMAT) -> bool {
    matches!(format.0, 0 | 2..=4 | 6..=8 | 10..=14 | 16..=18 | 24..=26 | 28..=32
        | 34..=38 | 41..=43 | 49..=52 | 54 | 56..=59 | 61..=65 | 87 | 88 | 91 | 93)
}

fn supported(d: &D3D12_GRAPHICS_PIPELINE_STATE_DESC) -> bool {
    let r = &d.RasterizerState;
    let z = &d.DepthStencilState;
    let face = |f: D3D12_DEPTH_STENCILOP_DESC| {
        [
            f.StencilFailOp.0,
            f.StencilDepthFailOp.0,
            f.StencilPassOp.0,
            f.StencilFunc.0,
        ]
        .into_iter()
        .all(|v| (0..=8).contains(&v))
    };
    eligible(d)
        && d.RTVFormats[0] == DXGI_FORMAT_R10G10B10A2_UNORM
        && d.RTVFormats.iter().copied().all(color)
        && matches!(d.DSVFormat.0, 0 | 20 | 40 | 45 | 55)
        && d.NodeMask == 0
        && d.Flags.0 == 0
        && d.CachedPSO.CachedBlobSizeInBytes == 0
        && d.CachedPSO.pCachedBlob.is_null()
        && d.StreamOutput.RasterizedStream == 0
        && d.StreamOutput.pSODeclaration.is_null()
        && d.StreamOutput.pBufferStrides.is_null()
        && d.GS.pShaderBytecode.is_null()
        && d.HS.pShaderBytecode.is_null()
        && d.DS.pShaderBytecode.is_null()
        && d.InputLayout.NumElements == 1
        && (0..=2).contains(&d.IBStripCutValue.0)
        && matches!(r.FillMode.0, 2 | 3)
        && matches!(r.CullMode.0, 1..=3)
        && r.DepthBiasClamp.is_finite()
        && r.SlopeScaledDepthBias.is_finite()
        && matches!(r.ForcedSampleCount, 0 | 1 | 2 | 4 | 8 | 16)
        && matches!(r.ConservativeRaster.0, 0 | 1)
        && matches!(z.DepthWriteMask.0, 0 | 1)
        && matches!(z.DepthFunc.0, 0..=8)
        && face(z.FrontFace)
        && face(z.BackFace)
        && d.BlendState.RenderTarget.iter().all(blend_ok)
}

// Each field has one little-endian DWORD, including masks and BOOLs.
// Signed bias is two's complement and finite float bits are never
// converted through text. The only variable-length field is pinned to
// the single reviewed input semantic. No implicit trailing alignment.
fn state(
    d: &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    input: &D3D12_INPUT_ELEMENT_DESC,
    name: &[u8],
) -> Option<Box<[u8]>> {
    if !supported(d)
        || name != POSITION
        || input.SemanticIndex != 0
        || input.Format != DXGI_FORMAT_R32G32_FLOAT
        || input.InputSlot != 0
        || input.AlignedByteOffset != 0
        || input.InputSlotClass != D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA
        || input.InstanceDataStepRate != 0
    {
        return None;
    }
    let mut out = Vec::with_capacity(SIZE);
    out.extend_from_slice(MAGIC);
    let mut append = |values: &[u32]| {
        for value in values {
            out.extend_from_slice(&value.to_le_bytes());
        }
    };
    // 0..82: global blend settings and all eight ten-word RTV slots.
    let b = &d.BlendState;
    append(&[
        b.AlphaToCoverageEnable.as_bool() as u32,
        b.IndependentBlendEnable.as_bool() as u32,
    ]);
    for t in &b.RenderTarget {
        append(&[
            t.BlendEnable.as_bool() as u32,
            t.LogicOpEnable.as_bool() as u32,
            t.SrcBlend.0 as u32,
            t.DestBlend.0 as u32,
            t.BlendOp.0 as u32,
            t.SrcBlendAlpha.0 as u32,
            t.DestBlendAlpha.0 as u32,
            t.BlendOpAlpha.0 as u32,
            t.LogicOp.0 as u32,
            u32::from(t.RenderTargetWriteMask),
        ]);
    }
    // 82..94: sample mask followed by the complete rasterizer.
    let r = &d.RasterizerState;
    append(&[
        d.SampleMask,
        r.FillMode.0 as u32,
        r.CullMode.0 as u32,
        r.FrontCounterClockwise.as_bool() as u32,
        r.DepthBias as u32,
        r.DepthBiasClamp.to_bits(),
        r.SlopeScaledDepthBias.to_bits(),
        r.DepthClipEnable.as_bool() as u32,
        r.MultisampleEnable.as_bool() as u32,
        r.AntialiasedLineEnable.as_bool() as u32,
        r.ForcedSampleCount,
        r.ConservativeRaster.0 as u32,
    ]);
    // 94..108: depth and stencil, front followed by back.
    let z = &d.DepthStencilState;
    append(&[
        z.DepthEnable.as_bool() as u32,
        z.DepthWriteMask.0 as u32,
        z.DepthFunc.0 as u32,
        z.StencilEnable.as_bool() as u32,
        u32::from(z.StencilReadMask),
        u32::from(z.StencilWriteMask),
    ]);
    for f in [z.FrontFace, z.BackFace] {
        append(&[
            f.StencilFailOp.0 as u32,
            f.StencilDepthFailOp.0 as u32,
            f.StencilPassOp.0 as u32,
            f.StencilFunc.0 as u32,
        ]);
    }
    // 108..127: assembly, all formats, samples, node, flags and SO.
    append(&[
        d.IBStripCutValue.0 as u32,
        d.PrimitiveTopologyType.0 as u32,
        d.NumRenderTargets,
    ]);
    append(&d.RTVFormats.map(|v| v.0 as u32));
    append(&[
        d.DSVFormat.0 as u32,
        d.SampleDesc.Count,
        d.SampleDesc.Quality,
        d.NodeMask,
        d.Flags.0 as u32,
        d.StreamOutput.RasterizedStream,
        d.StreamOutput.NumEntries,
        d.StreamOutput.NumStrides,
    ]);
    // 127..135 and the eight semantic bytes.
    append(&[
        d.InputLayout.NumElements,
        input.SemanticIndex,
        input.Format.0 as u32,
        input.InputSlot,
        input.AlignedByteOffset,
        input.InputSlotClass.0 as u32,
        input.InstanceDataStepRate,
        name.len() as u32,
    ]);
    out.extend_from_slice(name);
    (out.len() == SIZE).then(|| out.into_boxed_slice())
}

impl Original {
    /// # Safety
    /// The accepted descriptor still borrows its root, shader bytecode
    /// slices, and the element array with owned NUL-terminated names.
    /// The root/blob pair is the unmodified root_signature return value.
    pub(super) unsafe fn capture(
        d: &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
        (root, blob): (&ID3D12RootSignature, &Arc<[u8]>),
        parameters: usize,
        samplers: usize,
        flags: D3D12_ROOT_SIGNATURE_FLAGS,
    ) -> Option<Arc<Self>> {
        if d.pRootSignature.as_ref()?.as_raw() != root.as_raw()
            || !root_matches(blob, parameters, samplers, flags)
            || d.InputLayout.NumElements != 1
            || d.InputLayout.pInputElementDescs.is_null()
            || !matches!(d.VS.BytecodeLength, 3641 | 3697)
            || d.PS.BytecodeLength != 16960
        {
            return None;
        }
        // SAFETY: exactly one host-owned element with a live C string.
        let e = unsafe { &*d.InputLayout.pInputElementDescs };
        if e.SemanticName.0.is_null() {
            return None;
        }
        // SAFETY: name is a CString owned by the live GraphicsState.
        let name = unsafe { CStr::from_ptr(e.SemanticName.0.cast()) }.to_bytes();
        let state = state(d, e, name)?;
        let vs = code_bytes(&d.VS);
        let ps = code_bytes(&d.PS);
        if !matches!(
            (vs.len(), blake3::hash(vs).to_hex().as_str()),
            (3697, TABLE_VS) | (3641, INDEXED_VS)
        ) || blake3::hash(ps).to_hex().as_str() != ORIGINAL
        {
            return None;
        }
        Some(Arc::new(Self {
            root: Arc::clone(blob),
            vs: Box::from(vs),
            ps: Box::from(ps),
            state,
        }))
    }

    pub(crate) fn save(&self, dir: &Path, report: &mut String) -> io::Result<()> {
        self.emit(report, |file, data| {
            let mut output = std::fs::File::create_new(dir.join(file))?;
            output.write_all(data)?;
            output.flush()
        })
    }

    fn emit(
        &self,
        report: &mut String,
        mut write: impl FnMut(&str, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut receipts = String::new();
        for (key, file, data) in [
            ("pso_root", "pso_root.bin", &*self.root),
            ("pso_vs", "pso_vs.dxil", &*self.vs),
            ("pso_ps", "pso_ps.dxil", &*self.ps),
            ("pso_state", "pso_state.bin", &*self.state),
        ] {
            write(file, data)?;
            writeln!(receipts, "{key}={},{}", data.len(), blake3::hash(data))
                .map_err(io::Error::other)?;
        }
        // A partial directory is never accompanied by a successful PSO
        // receipt. Files are create-new only, including on a retry.
        report.push_str(&receipts);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
