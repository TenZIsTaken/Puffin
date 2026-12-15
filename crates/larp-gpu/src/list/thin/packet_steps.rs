//! Only state_bind commands are consumed by a setter run. Everything
//! else needs an explicit classification here or becomes a hard cut.
use super::{
    BARRIER, BARRIER_GROUPS, BLEND_FACTOR, HEAPS, Plain, SCISSORS, TARGETS, VIEWPORTS, state_bind,
};
use crate::draw::packets::{Chunk, Gap, Step};
use std::sync::atomic::AtomicBool;

fn boundary(op: u64) -> Option<Gap> {
    if state_bind(op) || op == Plain::SET_PIPELINE as u64 {
        None
    } else if matches!(op, BARRIER | BARRIER_GROUPS) {
        Some(Gap::Barrier)
    } else if op == Plain::BEGIN_QUERY as u64
        || op == Plain::END_QUERY as u64
        || op == Plain::RESOLVE_QUERIES as u64
    {
        Some(Gap::Query)
    } else if matches!(op, VIEWPORTS | SCISSORS | BLEND_FACTOR | TARGETS | HEAPS)
        || op == Plain::TOPOLOGY as u64
        || op == Plain::STENCIL_REF as u64
        || op == Plain::DEPTH_BOUNDS as u64
    {
        Some(Gap::FixedState)
    } else {
        Some(Gap::Other)
    }
}

pub(super) fn observe<'a>(
    chunk: &'a mut Chunk,
    op: u64,
    words: &[u64],
    abandoned: &'a AtomicBool,
) -> Option<Step<'a>> {
    if op == Plain::DRAW as u64 {
        return chunk.draw(words, 4, abandoned);
    }
    if op == Plain::DRAW_INDEXED as u64 {
        return chunk.draw(words, 5, abandoned);
    }
    if let Some(gap) = boundary(op) {
        chunk.cut(gap);
    }
    None
}

#[cfg(all(test, not(feature = "diagnostics")))]
#[test]
fn only_recognized_cpu_setters_can_extend_a_draw_run() {
    use super::*;
    // Independent exhaustive whitelist, including the input setters
    // whose final physical bindings are compared separately.
    for op in 0..=u16::MAX as u64 {
        let permitted = matches!(
            op,
            INDEX_BUFFER
                | VERTEX_BUFFERS
                | TABLE
                | ROOT_VIEW
                | GRAPHICS_CONSTANTS
                | COMPUTE_CONSTANTS
        ) || [
            Plain::QUAD_MASK,
            Plain::SET_PIPELINE,
            Plain::GRAPHICS_VIEW,
            Plain::COMPUTE_VIEW,
            Plain::GRAPHICS_CONSTANT,
            Plain::COMPUTE_CONSTANT,
        ]
        .into_iter()
        .any(|v| op == v as u64);
        assert_eq!(boundary(op).is_none(), permitted);
    }
    assert_eq!(boundary(Plain::END_QUERY as u64), Some(Gap::Query));
    assert_eq!(boundary(BARRIER_GROUPS), Some(Gap::Barrier));
    assert_eq!(boundary(Plain::EXECUTE_INDIRECT as u64), Some(Gap::Other));
}
