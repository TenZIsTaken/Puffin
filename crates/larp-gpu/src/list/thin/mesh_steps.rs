//! Match the exact recorded command including the words that the
//! ordinary host implementation currently ignores. A setter run can
//! consume only state_bind successors. The final ordinary host bindings
//! and quad mask are checked at the eventual direct mesh call.
use super::{
    BARRIER, BARRIER_GROUPS, BLEND_FACTOR, HEAPS, Plain, SCISSORS, TARGETS, VIEWPORTS, state_bind,
};
use crate::draw::mesh_runs::{Chunk, Cut, Step};
use std::sync::atomic::AtomicBool;

fn classify(op: u64, words: &[u64]) -> Result<Option<u32>, Cut> {
    if state_bind(op) || op == Plain::SET_PIPELINE as u64 {
        return Ok(None);
    }
    let x = if op == Plain::DISPATCH_MESH as u64 {
        let &[x, 1, 1] = words else {
            return Err(Cut::Unsupported);
        };
        x
    } else if op == Plain::DISPATCH_MESH_X as u64 {
        let &[x, 0, 0, 0] = words else {
            return Err(Cut::Unsupported);
        };
        x
    } else {
        return Err(if matches!(op, BARRIER | BARRIER_GROUPS) {
            Cut::Barrier
        } else if op == Plain::EXECUTE_INDIRECT as u64 {
            Cut::Indirect
        } else if op == Plain::BEGIN_QUERY as u64
            || op == Plain::END_QUERY as u64
            || op == Plain::RESOLVE_QUERIES as u64
        {
            Cut::Query
        } else if matches!(op, VIEWPORTS | SCISSORS | BLEND_FACTOR | TARGETS | HEAPS)
            || op == Plain::TOPOLOGY as u64
            || op == Plain::STENCIL_REF as u64
            || op == Plain::DEPTH_BOUNDS as u64
        {
            Cut::Fixed
        } else {
            Cut::Other
        });
    };
    if (1..=65_535).contains(&x) {
        Ok(Some(x as u32))
    } else {
        Err(Cut::Unsupported)
    }
}

pub(super) fn observe<'a>(
    c: &'a mut Chunk,
    op: u64,
    words: &[u64],
    abandoned: &'a AtomicBool,
) -> Option<Step<'a>> {
    match classify(op, words) {
        Ok(Some(x)) => c.begin(x, abandoned),
        Ok(None) => None,
        Err(Cut::Indirect) => c.indirect(abandoned),
        Err(Cut::Unsupported) => {
            c.refuse(Cut::Unsupported);
            None
        }
        Err(reason) => {
            c.cut(reason);
            None
        }
    }
}

#[cfg(all(test, not(feature = "diagnostics")))]
mod tests {
    use super::super::{
        COMPUTE_CONSTANTS, GRAPHICS_CONSTANTS, INDEX_BUFFER, ROOT_VIEW, TABLE, VERTEX_BUFFERS,
    };
    use super::*;
    #[test]
    fn only_regular_one_dimensional_mesh_can_open_a_run() {
        let m = Plain::DISPATCH_MESH as u64;
        let mx = Plain::DISPATCH_MESH_X as u64;
        for x in [0, 1, 65_535, 65_536, 0x100000001, u64::MAX] {
            let valid = (1..=65_535).contains(&x);
            for (op, words) in [(m, vec![x, 1, 1]), (mx, vec![x, 0, 0, 0])] {
                assert_eq!(
                    classify(op, &words),
                    if valid {
                        Ok(Some(x as u32))
                    } else {
                        Err(Cut::Unsupported)
                    }
                );
                for i in 1..words.len() {
                    let mut bad = words.clone();
                    bad[i] ^= 1;
                    assert_eq!(classify(op, &bad), Err(Cut::Unsupported));
                    assert_eq!(classify(op, &words[..i]), Err(Cut::Unsupported));
                }
                let mut extra = words.clone();
                extra.push(0);
                assert_eq!(classify(op, &extra), Err(Cut::Unsupported));
            }
        }
    }

    #[test]
    fn every_unrecognized_opcode_closes_an_open_run() {
        for op in 0..=u16::MAX as u64 {
            let setter = matches!(
                op,
                TABLE
                    | ROOT_VIEW
                    | COMPUTE_CONSTANTS
                    | GRAPHICS_CONSTANTS
                    | INDEX_BUFFER
                    | VERTEX_BUFFERS
            ) || [
                Plain::QUAD_MASK,
                Plain::GRAPHICS_VIEW,
                Plain::COMPUTE_VIEW,
                Plain::COMPUTE_CONSTANT,
                Plain::GRAPHICS_CONSTANT,
                Plain::SET_PIPELINE,
            ]
            .into_iter()
            .any(|p| p as u64 == op);
            let permit = classify(op, &[8, 1, 1]);
            assert_eq!(permit == Ok(None), setter);
            assert_eq!(
                matches!(permit, Ok(Some(_))),
                op == Plain::DISPATCH_MESH as u64
            );
        }
    }
}
