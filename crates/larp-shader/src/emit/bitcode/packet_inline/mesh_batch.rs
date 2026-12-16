//! Lift the complete b0 of a one-dimensional mesh dispatch into Y.
//! Keep the original group X and every local thread, group and output.
//! This compiler proof alone cannot admit any command. The caller must
//! separately prove ordering and equality of all other live inputs.
use super::*;

/// Four equally sized MS records in one b0. Dispatch (X, K, 1) for 1..=4
/// adjacent draws formerly (X, 1, 1). Padding and USER_ZERO must be set
/// exactly as on the ordinary path. Shader-visible state outside MS b0
/// (including PS inputs and static samplers) must be unchanged. The host
/// must check root costs, complete lifetimes and all shader side effects.
pub fn batch_mesh_stage(source: &[u8], base: &HostShader, selected: &[u8]) -> Option<Vec<u8>> {
    batch_mesh_stage_with_capacity(source, base, selected, 4)
}

/// As for [batch_mesh_stage], with two to four rows selected by the
/// joint root budget. The dispatch Y dimension must not exceed capacity.
pub fn batch_mesh_stage_with_capacity(
    source: &[u8],
    base: &HostShader,
    selected: &[u8],
    capacity: u32,
) -> Option<Vec<u8>> {
    if !(2..=4).contains(&capacity)
        || base.stage != HwStage::Ms
        || !base.root_uavs.is_empty()
        || !base.promoted_table_uavs.is_empty()
        || !base.root_indexed_views.is_empty()
        || !base.half_views.is_empty()
        || base.half_accesses != 0
        || base.user_data_dwords() > emit::ROOT_SIGNATURE_DWORDS / capacity
    {
        return None;
    }
    let (_, bytes) = translate(source, base, selected, None, Some(capacity))?;
    (!bytes.is_empty() && bytes != selected).then_some(bytes)
}

// Limit the first family to reviewed side-effect-free intrinsic calls
// and per-group mesh outputs. In particular no DispatchThreadID, atomics,
// ray queries, payload, wave prefix over groups or additional grid axes.
fn compatible(s: &Shader) -> Option<()> {
    let mut group = false;
    let mut counts = false;
    let mut emit = false;
    for block in &s.m.blocks {
        for &id in &block.body {
            let Op::Call(f, args) = &s.m.insts[id as usize].op else {
                continue;
            };
            let fun = &s.m.funcs[*f as usize];
            match fun.name.strip_prefix("dx.op.")? {
                "groupId.i32" => {
                    let &[op, axis] = args.as_slice() else {
                        return None;
                    };
                    if literal(&s.m, op)? != 94
                        || literal(&s.m, axis)? != 0
                        || fun.attr != Some(Attr::ReadNone)
                    {
                        return None;
                    }
                    group = true;
                }
                "setMeshOutputCounts" => counts = true,
                "emitIndices" => emit = true,
                "storeVertexOutput.i32"
                | "storeVertexOutput.f32"
                | "flattenedThreadIdInGroup.i32"
                | "waveReadLaneFirst.i32"
                | "binary.f32"
                | "binary.i32"
                | "binaryWithTwoOuts.i32"
                | "tertiary.f32"
                | "tertiary.i32"
                | "unary.f32"
                | "legacyF16ToF32"
                | "legacyF32ToF16"
                | "annotateHandle"
                | "createHandleFromBinding"
                | "createHandleFromHeap"
                | "cbufferLoadLegacy.i32"
                | "getDimensions"
                | "sampleLevel.f32"
                | "textureGather.f32"
                | "textureLoad.f32"
                | "bufferLoad.f32"
                | "rawBufferLoad.f32"
                | "rawBufferLoad.i32" => {}
                _ => return None,
            }
        }
    }
    (group && counts && emit).then_some(())
}

pub(super) fn expand(s: &mut Shader, proof: &Trace, capacity: u32) -> Option<u32> {
    compatible(s)?;
    let rows = proof.image.size.div_ceil(4);
    let width = rows.checked_mul(4)?.checked_mul(capacity)?;
    if !(2..=4).contains(&capacity) || width > emit::ROOT_SIGNATURE_DWORDS || rows < 2 {
        return None;
    }
    let entry = s.entry;
    let first = proof.reads.first()?.id;
    let place = s.m.blocks[entry].body.iter().position(|&id| id == first)?;
    let before = s.m.insts.len();
    let y = s.m.i32(1);
    let group = s.op(entry, "groupId.i32", Attr::ReadNone, s.t.i32, 94, &[y]);
    let stride = s.m.i32(rows);
    let base = s.m.bin(entry, Bin::Mul, group, stride);
    if s.m.insts.len() != before + 2 {
        return None;
    }
    s.m.blocks[entry].body[place..].rotate_right(2);
    for read in &proof.reads {
        let Op::Call(_, args) = &s.m.insts[read.id as usize].op else {
            return None;
        };
        let old = args[2];
        let at = s.m.bin(entry, Bin::Add, old, base);
        let body = &mut s.m.blocks[entry].body;
        let pos = body.iter().position(|&id| id == read.id)?;
        body[pos..].rotate_right(1);
        let Op::Call(_, args) = &mut s.m.insts[read.id as usize].op else {
            return None;
        };
        args[2] = at;
    }
    if s.m.insts.len() != before + 2 + proof.reads.len() {
        return None;
    }
    let fields = [s.m.i32(13), s.m.i32(width * 4)];
    let props = s.m.aggregate(s.t.props, &fields);
    let Op::Call(_, args) = &mut s.m.insts[proof.cb as usize].op else {
        return None;
    };
    args[2] = props;
    s.user_data = width;
    Some(width)
}
