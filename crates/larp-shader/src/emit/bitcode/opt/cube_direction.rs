//! Compose the six constant leaves of the guest cube-face selector with
//! the host's direction decoder. Keep the *actual* rounded u, v, -u, -v
//! scalars, including the original FMads and subtraction from negative
//! zero. Feeding the unprojected direction to a host sampler instead can
//! change the selected texel. Neither sampling nor any FP math moves here.

use super::{Bin, Cast, Const, MdDef, Module, Op, Tree, TypeDef, V, for_each_operand, pred};
use crate::emit::lower;
use std::sync::OnceLock;

#[cfg(test)]
mod tests;

#[cfg(test)]
thread_local! {
    pub(in crate::emit) static TEST_DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn run(m: &mut Module) {
    static ACTIVE: OnceLock<bool> = OnceLock::new();
    if !*ACTIVE.get_or_init(|| std::env::var("LARP_CUBE_DIRECTION").as_deref() == Ok("1"))
        || !cfg!(windows)
        || larp_core::host::on_wine()
        || !lower::host_nvidia()
        || lower::host_max_wave() != 32
        || !lower::host_uses_wave32()
        || crate::emit::by_hash::current_hash() != 0x1cd9_bc63_4417_a981
    {
        return;
    }
    #[cfg(test)]
    if TEST_DISABLED.get() {
        return;
    }
    let _result = transform(m);
    #[cfg(test)]
    match _result {
        Ok(t) => eprintln!(
            "cube direction sites={} removed={} peak={} candidate={}",
            t.sites,
            10 * t.sites,
            t.before,
            t.after
        ),
        Err(why) => eprintln!("cube direction declined {why}"),
    }
}

type Check<T> = Result<T, &'static str>;

#[derive(Debug)]
struct Trial {
    sites: usize,
    before: usize,
    after: usize,
}

struct Site {
    block: usize,
    face: [u32; 5],
    decoder: [u32; 20],
    // Original conditions in the five face selects.
    tests: [V; 5],
    // Coordinate, then +X, -X, +Y, -Y, +Z, -Z.
    leaves: [[V; 6]; 3],
}

fn float(m: &Module, v: V) -> bool {
    matches!(v, V::Inst(_) | V::Const(_)) && m.types[m.type_of(v).0 as usize] == TypeDef::Float
}

fn literal(m: &Module, v: V, n: f32) -> bool {
    m.f32_value(v).map(f32::to_bits) == Some(n.to_bits())
}

fn kind(m: &Module, handle: V) -> Option<u64> {
    let &[code, _, V::Const(props)] = m.call_args(handle, "dx.op.annotateHandle")? else {
        return None;
    };
    let Const::Aggregate(words) = &m.consts[props as usize].1 else {
        return None;
    };
    let &[k, _] = words.as_slice() else {
        return None;
    };
    let (32, k) = m.int_k(V::Const(k))? else {
        return None;
    };
    (m.int_k(code) == Some((32, 216))).then_some(k)
}

// The predicates will have additional uses. Reject explicit undef in
// their cones, including on phi edges and in unused raw-load components.
// Ignore only documented, non-value slots of the source intrinsics.
// Possible poison (e.g. an out-of-domain FP conversion upstream) is
// different: preserve its propagation through the same choice of arms.
fn inputs(m: &Module, roots: &[V]) -> bool {
    let mut todo = roots.to_vec();
    let mut seen = vec![false; m.insts.len()];
    let mut budget = 8192usize;
    while let Some(v) = todo.pop() {
        if budget == 0 {
            return false;
        }
        budget -= 1;
        let i = match v {
            V::Inst(i) => i,
            V::Const(k) => {
                match &m.consts[k as usize].1 {
                    Const::Undef => return false,
                    Const::Aggregate(fields) => todo.extend(fields.iter().copied().map(V::Const)),
                    _ => (),
                }
                continue;
            }
            _ => return false,
        };
        if std::mem::replace(&mut seen[i as usize], true) {
            continue;
        }
        let op = &m.insts[i as usize].op;
        match op {
            Op::Call(f, args) => match (m.funcs[*f as usize].name.as_str(), args.as_slice()) {
                ("dx.op.loadInput.f32", [code, id, row, col, unused])
                    if m.int_k(*code) == Some((32, 4)) && m.undef_value(*unused) =>
                {
                    todo.extend([*id, *row, *col]);
                }
                ("dx.op.rawBufferLoad.f32", [code, h, at, unused, mask, align])
                    if m.int_k(*code) == Some((32, 139))
                        && m.raw_srv_load(i).is_some()
                        && m.undef_value(*unused) =>
                {
                    todo.extend([*h, *at, *mask, *align]);
                }
                (
                    "dx.op.textureLoad.f32" | "dx.op.textureLoad.i32",
                    [code, h, level, x, y, z, dx, dy, dz],
                ) if m.int_k(*code) == Some((32, 66))
                    && [*dx, *dy, *dz].into_iter().all(|k| m.undef_value(k)) =>
                {
                    match kind(m, *h) {
                        Some(2) if m.undef_value(*z) => (),
                        Some(4) => todo.push(*z),
                        _ => return false,
                    }
                    todo.extend([*h, *level, *x, *y]);
                }
                (
                    "dx.op.tertiary.f32"
                    | "dx.op.binary.f32"
                    | "dx.op.unary.f32"
                    | "dx.op.tertiary.i32"
                    | "dx.op.binary.i32"
                    | "dx.op.unaryBits.i32"
                    | "dx.op.createHandleFromBinding"
                    | "dx.op.annotateHandle"
                    | "dx.op.cbufferLoadLegacy.i32"
                    | "dx.op.legacyF16ToF32"
                    | "dx.op.waveReadLaneFirst.i32"
                    | "dx.op.isHelperLane.i1"
                    | "dx.op.waveActiveOp.i32"
                    | "dx.op.waveActiveBit.i32",
                    _,
                ) => {
                    todo.extend_from_slice(args);
                }
                _ => return false,
            },
            &Op::Extract(V::Inst(j), lane) if lane < 4 => {
                if let Some((_, args, _)) = m.raw_srv_load(j)
                    && !args
                        .get(4)
                        .and_then(|&v| m.int_k(v))
                        .is_some_and(|(bits, mask)| bits == 8 && mask & (1 << lane) != 0)
                {
                    return false;
                }
                todo.push(V::Inst(j));
            }
            Op::Bin(..) | Op::Cmp(..) | Op::Select(..) | Op::Cast(..) | Op::Phi(..) => {
                for_each_operand(op, |x| todo.push(x));
            }
            _ => return false,
        }
    }
    true
}

// Match exactly the five fp32 selects produced by the guest cube ID.
// The magnitude and sign comparisons remain untouched. This proof uses
// their *results*, with no assumptions about axis ties or NaNs.
fn face(m: &Module, body: &[u32], root: V, uses: &[u32]) -> Option<([u32; 5], [V; 5])> {
    let end = body.iter().position(|&i| V::Inst(i) == root)?;
    let ids: [u32; 5] = body.get(end.checked_sub(4)?..=end)?.try_into().ok()?;
    let [z, y, x, xy, _] = ids.map(V::Inst);
    let sign = |v, n: f32| {
        let &Op::Select(test, neg, pos) = m.op_of(v)? else {
            return None;
        };
        let &Op::Cmp(pred::OLT, val, zero) = m.op_of(test)? else {
            return None;
        };
        (float(m, val) && literal(m, zero, 0.0) && literal(m, neg, n + 1.0) && literal(m, pos, n))
            .then_some(test)
    };
    let &Op::Select(ym, y_arm, x_arm) = m.op_of(xy)? else {
        return None;
    };
    let &Op::Select(zm, z_arm, others) = m.op_of(root)? else {
        return None;
    };
    let &Op::Bin(Bin::And, zx, zy) = m.op_of(zm)? else {
        return None;
    };
    if (y_arm, x_arm, z_arm, others) != (y, x, z, xy)
        || [zx, zy, ym]
            .into_iter()
            .any(|v| !matches!(m.op_of(v), Some(Op::Cmp(pred::OGE, ..))))
        || ids
            .iter()
            .any(|&i| uses[i as usize] != 1 || !float(m, V::Inst(i)))
    {
        return None;
    }
    let tests = [sign(z, 4.0)?, sign(y, 2.0)?, sign(x, 0.0)?, ym, zm];
    if !tests.iter().all(|&c| {
        m.int_bits(m.type_of(c)) == Some(1) && body[..end - 4].iter().any(|&i| c == V::Inst(i))
    }) {
        return None;
    }
    Some((ids, tests))
}

fn site(m: &Module, block: usize, pos: usize, uses: &[u32]) -> Option<Site> {
    let body = &m.blocks[block].body;
    let sample = V::Inst(*body.get(pos)?);
    let &[code, handle, _, x, y, z, _, _, _, _, _] =
        m.call_args(sample, "dx.op.sampleLevel.f32")?
    else {
        return None;
    };
    let start = pos.checked_sub(20)?;
    let decoder: [u32; 20] = body[start..pos].try_into().ok()?;
    let d = decoder.map(V::Inst);
    let &Op::Cast(Cast::FpToUi, root) = m.op_of(d[0])? else {
        return None;
    };
    if m.int_k(code) != Some((32, 62))
        || kind(m, handle) != Some(5)
        || [x, y, z] != [d[10], d[14], d[19]]
        || m.int_bits(m.type_of(d[0])) != Some(32)
    {
        return None;
    }
    let (face, tests) = face(m, &body[..start.checked_sub(4)?], root, uses)?;
    let uv: [u32; 4] = body[start - 4..start].try_into().ok()?;
    let [u, v, nu, nv] = uv.map(V::Inst);
    for (positive, negative) in [(u, nu), (v, nv)] {
        let &[op, source, two, three] = m.call_args(positive, "dx.op.tertiary.f32")? else {
            return None;
        };
        let &Op::Bin(Bin::Sub, zero, arg) = m.op_of(negative)? else {
            return None;
        };
        if m.int_k(op) != Some((32, 46))
            || !float(m, source)
            || m.undef_value(source)
            || !float(m, positive)
            || !float(m, negative)
            || !literal(m, two, 2.0)
            || !literal(m, three, -3.0)
            || !literal(m, zero, -0.0)
            || arg != positive
        {
            return None;
        }
    }
    // Exact decoder for face IDs 0..5. Every use is accounted for below,
    // including the three terminal values consumed once by the same sample.
    for (slot, k) in [(1, 1), (3, 2), (4, 3), (6, 4), (9, 5)] {
        let &Op::Cmp(pred::EQ, arg, n) = m.op_of(d[slot])? else {
            return None;
        };
        if arg != d[0] || m.int_k(n) != Some((32, k)) {
            return None;
        }
    }
    for (slot, a, b) in [(5, 4, 3), (7, 6, 5), (13, 9, 6)] {
        let &Op::Bin(Bin::Or, lhs, rhs) = m.op_of(d[slot])? else {
            return None;
        };
        if (lhs, rhs) != (d[a], d[b]) {
            return None;
        }
    }
    let &Op::Select(_, minus, plus) = m.op_of(d[2])? else {
        return None;
    };
    if !literal(m, minus, -1.0) || !literal(m, plus, 1.0) {
        return None;
    }
    for (slot, cond, a, b) in [
        (2, 1, minus, plus),
        (8, 7, u, d[2]),
        (10, 9, nu, d[8]),
        (11, 3, plus, nv),
        (12, 4, minus, d[11]),
        (14, 13, nv, d[12]),
        (15, 1, u, nu),
        (16, 3, v, d[15]),
        (17, 4, nv, d[16]),
        (18, 6, plus, d[17]),
        (19, 9, minus, d[18]),
    ] {
        let &Op::Select(test, yes, no) = m.op_of(d[slot])? else {
            return None;
        };
        if !float(m, d[slot]) || (test, yes, no) != (d[cond], a, b) {
            return None;
        }
    }
    if decoder.map(|i| uses[i as usize])
        != [5, 2, 1, 3, 3, 1, 3, 1, 1, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]
    {
        return None;
    }
    Some(Site {
        block,
        face,
        decoder,
        tests,
        leaves: [
            [plus, minus, u, u, u, nu],
            [nv, nv, plus, minus, nv, nv],
            [nu, u, v, nv, plus, minus],
        ],
    })
}

impl Site {
    fn emit(&self, m: &mut Module) {
        let b = self.block;
        let [nz, ny, nx, ym, zm] = self.tests;
        // Finish Z first (last use of v), then X (u and nu), then Y.
        // Keep *both* arms even when identical. Each result visits the
        // same predicates as the original face, so a poison sign poisons
        // every component iff that axis won. Never OR eager predicates.
        for (axis, result) in [(2, 19), (0, 10), (1, 14)] {
            let [px, mx, py, my, pz, mz] = self.leaves[axis];
            let z = m.select(b, nz, mz, pz);
            let y = m.select(b, ny, my, py);
            let x = m.select(b, nx, mx, px);
            let xy = m.select(b, ym, y, x);
            let i = self.decoder[result];
            m.insts[i as usize].op = Op::Select(zm, z, xy);
            m.blocks[b].body.push(i);
        }
    }
}

fn transform(m: &mut Module) -> Check<Trial> {
    if !m.pixel_stage
        || m.blocks.is_empty()
        || m.blocks.len() > 512
        || m.insts.len() > 131072
        || m.mds
            .iter()
            .any(|md| matches!(md, MdDef::Value(_, V::Inst(_))))
    {
        return Err("module");
    }
    let tree = m.dominator_tree();
    let uses = m.instruction_uses();
    let mut sites = Vec::new();
    let mut retired = vec![false; m.insts.len()];
    let mut touched = Vec::new();
    let mut roots = Vec::new();
    let mut seen = vec![false; m.blocks.len()];
    let mut backedges = 0;
    for &b in &tree.order {
        // The liveness solver performs at most sixteen reverse sweeps.
        for &p in &tree.preds[b] {
            if !seen[p] {
                backedges += 1;
                if backedges > 14 || !Module::dominates(&tree.idom, b, p) {
                    return Err("loop shape");
                }
            }
        }
        seen[b] = true;
        for (pos, &i) in m.blocks[b].body.iter().enumerate() {
            let Some([_, h, ..]) = m.call_args(V::Inst(i), "dx.op.sampleLevel.f32") else {
                continue;
            };
            if kind(m, *h) != Some(5) {
                continue;
            }
            let plan = site(m, b, pos, &uses).ok_or("decode")?;
            if sites.len() >= 16
                || plan
                    .face
                    .iter()
                    .chain(&plan.decoder)
                    .any(|&id| std::mem::replace(&mut retired[id as usize], true))
            {
                return Err("overlap or budget");
            }
            if touched.last() != Some(&b) {
                touched.push(b);
            }
            roots.extend(plan.tests);
            sites.push(plan);
        }
    }
    if sites.is_empty() || !inputs(m, &roots) {
        return Err("no sites or undefined predicate");
    }
    let strict = m.strict_fp_insts();
    let (_, width, live_in, live_out, _, before) = m.compute_liveness_info(&tree);
    let old_len = m.insts.len();
    let mut saved = Vec::new();
    let mut bodies = Vec::new();
    for b in touched {
        let body = std::mem::take(&mut m.blocks[b].body);
        for &i in &body {
            if !retired[i as usize] {
                m.blocks[b].body.push(i);
            } else if let Some(s) = sites.iter().find(|s| s.decoder[0] == i) {
                for k in [10, 14, 19] {
                    let id = s.decoder[k];
                    saved.push((id, m.insts[id as usize].op.clone()));
                }
                s.emit(m);
            }
        }
        bodies.push((b, body));
    }
    let result = check(
        m,
        &tree,
        &strict,
        &retired,
        sites.len(),
        before,
        width,
        &live_in,
        &live_out,
    );
    if result.is_err() {
        m.insts.truncate(old_len);
        for (id, op) in saved {
            m.insts[id as usize].op = op;
        }
        for (b, body) in bodies {
            m.blocks[b].body = body;
        }
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn check(
    m: &Module,
    tree: &Tree,
    strict: &[bool],
    retired: &[bool],
    sites: usize,
    before: usize,
    width: usize,
    live_in: &[u64],
    live_out: &[u64],
) -> Check<Trial> {
    let now = m.strict_fp_insts();
    if strict
        .iter()
        .enumerate()
        .any(|(i, old)| !retired[i] && *old != now[i])
    {
        return Err("precision");
    }
    // No new or removed cross-block value. Compare every block's
    // incoming and outgoing bitsets, including all loop backedges.
    let (_, w, input, output, _, after) = m.compute_liveness_info(tree);
    let trial = Trial {
        sites,
        before,
        after,
    };
    if width != w || input != live_in || output != live_out || trial.after > trial.before {
        return Err("liveness");
    }
    if trial.sites == 0 {
        return Err("no sites");
    }
    Ok(trial)
}
