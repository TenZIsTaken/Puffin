//! Experimental lowering of a read-only, straight-line mesh entry. Flat
//! thread zero computes group-invariant scalars once. Every invocation
//! reaches the same TGSM barrier before the original branch or wave op.
//! Run after the optimizer so descriptor placement and load hoisting cannot
//! move the leader's reads back across the new branch.
use super::{
    Attr, Bin, Cast, Const, Effect, FxHashSet, MdDef, Module, Op, Term, USER_DATA_SPACE, V,
    for_each_operand, map_operands, pred, successors,
};
use crate::emit::{lower, shader::Shader};
use std::sync::OnceLock;

#[cfg(test)]
mod tests;

pub(in crate::emit) fn run(s: &mut Shader) {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var("LARP_MESH_SHARED_PREFIX").as_deref() == Ok("1"))
        || !cfg!(windows)
        || larp_core::host::on_wine()
        || !lower::host_nvidia()
        || lower::host_max_wave() != 32
        || !lower::host_uses_wave32()
    {
        return;
    }
    let trial = plan(s);
    #[cfg(test)]
    {
        let hash = crate::emit::by_hash::current_hash();
        match &trial {
            Ok(p) => eprintln!(
                "mesh shared prefix hash={hash:016x} leader={} loads={} words={} lane={} peak={} prefix_bound={}",
                p.leader.len(),
                p.loads,
                p.words.len(),
                p.lane.len(),
                p.peak,
                p.bound
            ),
            Err(why) => eprintln!("mesh shared prefix hash={hash:016x} declined {why}"),
        }
    }
    if let Ok(plan) = trial {
        apply(s, plan);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Flat,
    Lane,
    Uniform,
    Handle,
    Row,
    UserWord,
    Raw(u8),
}

struct Plan {
    flat: V,
    before: Vec<u32>,
    leader: Vec<u32>,
    lane: Vec<u32>,
    words: Vec<u32>,
    #[cfg(test)]
    loads: usize,
    #[cfg(test)]
    peak: usize,
    #[cfg(test)]
    bound: usize,
}

fn props(m: &Module, value: V) -> Option<(u64, u64)> {
    let V::Const(c) = value else { return None };
    let Const::Aggregate(fields) = &m.consts[c as usize].1 else {
        return None;
    };
    let &[first, second] = fields.as_slice() else {
        return None;
    };
    let (32, a) = m.int_k(V::Const(first))? else {
        return None;
    };
    let (32, b) = m.int_k(V::Const(second))? else {
        return None;
    };
    Some((a, b))
}

// The only lane source accepted is the physical flat index. Prove uniformity
// in definition order. A varying value may flow through pure integer ops but
// never into an address, handle or read. Only enabled data components of raw
// loads are defined here. A status, undef, forward reference or unrecognized
// op declines the whole entry.
fn classify(s: &Shader, id: u32, known: &[Option<Kind>]) -> Option<Kind> {
    let m = &s.m;
    let inst = &m.insts[id as usize];
    let kind = |v| match v {
        V::Inst(i) => known[i as usize],
        V::Const(i) if matches!(m.consts[i as usize].1, Const::Float(_) | Const::Int(_)) => {
            Some(Kind::Uniform)
        }
        _ => None,
    };
    let scalar = |args: &[V]| {
        let mut result = Kind::Uniform;
        for &v in args {
            match kind(v)? {
                Kind::Uniform | Kind::UserWord => (),
                Kind::Flat | Kind::Lane => result = Kind::Lane,
                _ => return None,
            }
        }
        Some(result)
    };
    let uniform_index = |x| m.type_of(x) == s.t.i32 && scalar(&[x]) == Some(Kind::Uniform);
    let lit = |v| match m.int_k(v) {
        Some((32, n)) => Some(n),
        _ => None,
    };
    match &inst.op {
        Op::Bin(op, a, b) if inst.ty == s.t.i32 => {
            match op {
                Bin::And | Bin::Or | Bin::Xor | Bin::Add | Bin::Sub | Bin::Mul => (),
                Bin::Shl | Bin::LShr | Bin::AShr if lit(*b)? < 32 => (),
                _ => return None,
            }
            scalar(&[*a, *b])
        }
        Op::Cmp(32..=41, a, b) if m.type_of(*a) == s.t.i32 => scalar(&[*a, *b]),
        Op::Select(c, a, b) if inst.ty == s.t.i32 => scalar(&[*c, *a, *b]),
        Op::Cast(Cast::Bitcast, v)
            if (inst.ty == s.t.i32 && m.type_of(*v) == s.t.f32)
                || (inst.ty == s.t.f32 && m.type_of(*v) == s.t.i32) =>
        {
            scalar(&[*v])
        }
        Op::Extract(v, i) if *i < 4 => match kind(*v)? {
            Kind::Row => Some(Kind::UserWord),
            Kind::Raw(mask) if mask & (1 << *i) != 0 => Some(Kind::Uniform),
            _ => None,
        },
        Op::Call(f, args) => {
            let func = &m.funcs[*f as usize];
            let (&opcode, params) = args.split_first()?;
            let op = lit(opcode)?;
            let pure = func.attr == Some(Attr::ReadNone);
            let read = func.attr == Some(Attr::ReadOnly);
            match (func.name.as_str(), op, params) {
                ("dx.op.flattenedThreadIdInGroup.i32", 96, []) if pure => Some(Kind::Flat),
                ("dx.op.groupId.i32", 94, &[axis]) if pure && lit(axis)? < 3 => Some(Kind::Uniform),
                ("dx.op.binary.i32", 39 | 40, [_, _]) if pure => scalar(params),
                ("dx.op.tertiary.i32", 52, &[width, offset, v])
                    if pure && lit(width)? > 0 && lit(width)? + lit(offset)? <= 32 =>
                {
                    scalar(&[v])
                }
                ("dx.op.createHandleFromBinding", 217, &[V::Const(c), index, flag])
                    if pure && m.int_k(flag) == Some((1, 0)) =>
                {
                    let Const::Aggregate(binding) = &m.consts[c as usize].1 else {
                        return None;
                    };
                    let &[lo, hi, space, class] = binding.as_slice() else {
                        return None;
                    };
                    let reg = lit(V::Const(lo))?;
                    (reg == lit(V::Const(hi))?
                        && reg == lit(index)?
                        && lit(V::Const(space)).is_some()
                        && matches!(m.int_k(V::Const(class)), Some((8, 0 | 2))))
                    .then_some(Kind::Handle)
                }
                ("dx.op.createHandleFromHeap", 218, &[index, sampler, flag])
                    if pure
                        && uniform_index(index)
                        && m.int_k(sampler) == Some((1, 0))
                        && m.int_k(flag) == Some((1, 0)) =>
                {
                    Some(Kind::Handle)
                }
                ("dx.op.annotateHandle", 216, &[handle, p])
                    if pure
                        && kind(handle) == Some(Kind::Handle)
                        && matches!(props(m, p)?, (11, 0) | (1..=9 | 13, _)) =>
                {
                    Some(Kind::Handle)
                }
                ("dx.op.cbufferLoadLegacy.i32", 59, &[handle, row])
                    if read
                        && kind(handle) == Some(Kind::Handle)
                        && m.singleton_binding(handle)
                            == Some((0, u64::from(USER_DATA_SPACE), 2))
                        && uniform_index(row) =>
                {
                    Some(Kind::Row)
                }
                (
                    "dx.op.rawBufferLoad.i32" | "dx.op.rawBufferLoad.f32",
                    139,
                    &[handle, offset, unused, mask, align],
                ) if read
                    && kind(handle) == Some(Kind::Handle)
                    && uniform_index(offset)
                    && m.raw_srv_load(id).is_some()
                    && m.type_of(unused) == s.t.i32
                    && m.undef_value(unused)
                    && lit(align) == Some(4) =>
                {
                    let (8, bits @ (1 | 3 | 7 | 15)) = m.int_k(mask)? else {
                        return None;
                    };
                    Some(Kind::Raw(bits as u8))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

// No side effects anywhere except the original mesh outputs. A read-only
// resource cannot race with a shader write, even across invocations which
// visit opposite sides of the original branch. Keep reads and wave ops in
// the suffix where they already are.
fn suffix(m: &Module, external: &mut [bool]) -> Result<(), &'static str> {
    let effects = m.effects();
    let reached = m.reached();
    let mut counts = 0;
    let mut mark = |v| {
        if let V::Inst(id) = v {
            external[id as usize] = true;
        }
    };
    for (b, block) in m.blocks.iter().enumerate() {
        if !reached[b] {
            continue;
        }
        if block.term.is_none() || successors(block.term).contains(&0) {
            return Err("entry edge");
        }
        if let Some(Term::CondBr(c, ..)) = block.term {
            mark(c);
        }
        if b == 0 {
            continue;
        }
        for &id in block.phis.iter().chain(&block.body) {
            let op = &m.insts[id as usize].op;
            for_each_operand(op, &mut mark);
            match op {
                Op::Call(f, args) => {
                    let name = m.funcs[*f as usize].name.as_str();
                    let opcode = args.first().and_then(|&v| m.int_k(v));
                    if name == "dx.op.annotateHandle"
                        && !args
                            .get(2)
                            .and_then(|&v| props(m, v))
                            .is_some_and(|(a, _)| a & 0x1000 == 0)
                    {
                        return Err("UAV annotation");
                    }
                    match (name, opcode) {
                        ("dx.op.setMeshOutputCounts", Some((32, 168))) => counts += 1,
                        ("dx.op.emitIndices", Some((32, 169)))
                        | (
                            "dx.op.storeVertexOutput.i32" | "dx.op.storeVertexOutput.f32",
                            Some((32, 171)),
                        )
                        | (
                            "dx.op.storePrimitiveOutput.i32" | "dx.op.storePrimitiveOutput.f32",
                            Some((32, 172)),
                        ) => (),
                        _ if effects[*f as usize] == Effect::Writes => return Err("effect"),
                        _ => (),
                    }
                }
                Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => return Err("write"),
                Op::Load(..) if m.class(&effects, id) != Effect::Pure => {
                    return Err("mutable load");
                }
                _ => (),
            }
        }
    }
    if counts != 1 {
        return Err("counts");
    }
    Ok(())
}

// The suffix has the same live values modulo one-for-one scalar renaming.
// Bound the changed region by scanning backwards over the new order. Count
// even handles and tuples, assume all words are live together until stored,
// and reserve room for address calculation and a cast (or the leader test).
fn prefix_bound(m: &Module, plan: &Plan, external: &[bool]) -> usize {
    let mut live = FxHashSet::default();
    for &id in &m.blocks[0].body {
        if external[id as usize] {
            live.insert(id);
        }
    }
    let mut peak = live.len();
    for section in [&plan.lane, &plan.leader, &plan.before] {
        for &id in section.iter().rev() {
            live.remove(&id);
            for_each_operand(&m.insts[id as usize].op, |v| {
                if let V::Inst(i) = v {
                    live.insert(i);
                }
            });
            peak = peak.max(live.len());
        }
    }
    peak + 2
}

fn plan(s: &Shader) -> Result<Plan, &'static str> {
    let m = &s.m;
    if s.entry != 0
        || s.mesh.is_none()
        || s.threads != Some([128, 1, 1])
        || s.pixel
        || m.pixel_stage
        || s.geometry.is_some()
        || s.wave_size.is_some()
        || s.lds_dwords != 0
        || !s.root_uavs.is_empty()
        || !s.table_uavs.is_empty()
        || m.globals
            .iter()
            .any(|g| g.space != 0 || g.private || g.init.is_none())
        || m.mds
            .iter()
            .any(|md| matches!(md, MdDef::Value(_, V::Inst(_))))
    {
        return Err("stage or storage");
    }
    let e = &m.blocks[0];
    if !e.phis.is_empty()
        || !matches!(e.term, Some(Term::CondBr(..)))
        || !(48..=256).contains(&e.body.len())
        || m.blocks.len() > 768
        || m.insts.len() > 131072
    {
        return Err("entry shape");
    }

    let mut known = vec![None; m.insts.len()];
    let mut flat = None;
    for &id in &e.body {
        let k = classify(s, id, &known).ok_or("entry operation")?;
        if k == Kind::Flat && flat.replace(V::Inst(id)).is_some() {
            return Err("two flat IDs");
        }
        known[id as usize] = Some(k);
    }
    let flat = flat.ok_or("no flat ID")?;
    let mut external = vec![false; m.insts.len()];
    suffix(m, &mut external)?;

    // Keep b0 reads including dynamic rows, every handle that escapes and
    // their complete operand cones. The remaining uniform results crossing
    // into either lane arithmetic or the original CFG need a shared word.
    let mut keep = vec![false; m.insts.len()];
    let mut needed = external.clone();
    for &id in e.body.iter().rev() {
        let i = id as usize;
        let k = known[i].unwrap();
        if matches!(k, Kind::Flat | Kind::Row | Kind::UserWord)
            || (k == Kind::Handle && needed[i])
            || keep[i]
        {
            keep[i] = true;
            for_each_operand(&m.insts[i].op, |v| {
                if let V::Inst(src) = v {
                    keep[src as usize] = true;
                }
            });
        } else if k == Kind::Lane {
            for_each_operand(&m.insts[i].op, |v| {
                if let V::Inst(src) = v {
                    needed[src as usize] = true;
                }
            });
        }
    }
    let mut p = Plan {
        flat,
        before: Vec::new(),
        leader: Vec::new(),
        lane: Vec::new(),
        words: Vec::new(),
        #[cfg(test)]
        loads: 0,
        #[cfg(test)]
        peak: 0,
        #[cfg(test)]
        bound: 0,
    };
    let mut loads = 0;
    for &id in &e.body {
        let i = id as usize;
        let kind = known[i].unwrap();
        if matches!(kind, Kind::Raw(_)) && needed[i] {
            return Err("escaping tuple");
        }
        if keep[i] {
            p.before.push(id);
        } else if kind == Kind::Lane {
            p.lane.push(id);
        } else {
            p.leader.push(id);
            if matches!(kind, Kind::Raw(_)) {
                loads += 1;
            }
            if needed[i] {
                let t = m.insts[i].ty;
                if kind != Kind::Uniform || (t != s.t.i32 && t != s.t.f32 && t != s.t.i1) {
                    return Err("non-scalar transfer");
                }
                p.words.push(id);
            }
        }
    }
    if loads < 4 || p.leader.len() < 48 || !(1..=8).contains(&p.words.len()) {
        return Err("work or payload");
    }
    let peak = m.peak_live_scalars();
    let bound = prefix_bound(m, &p, &external);
    if bound > peak {
        return Err("pressure");
    }
    #[cfg(test)]
    {
        p.loads = loads;
        p.peak = peak;
        p.bound = bound;
    }
    Ok(p)
}

// No fallible transformations after planning. The original entry dominates
// both the single-leader path and its bypass. Their only join starts with
// GroupMemoryBarrierWithGroupSync, before any original branch can execute.
// Every word has one writer, a fixed address and no later overwrite.
fn apply(s: &mut Shader, p: Plan) {
    let leader = s.m.new_block();
    let join = s.m.new_block();
    let old_term = s.m.blocks[0].term.take().unwrap();
    s.m.blocks[0].body = p.before;
    let zero = s.m.i32(0);
    let first = s.m.cmp(0, pred::EQ, p.flat, zero);
    s.m.terminate(0, Term::CondBr(first, leader, join));
    s.m.blocks[leader].body = p.leader;
    s.lds_dwords = p.words.len() as u32;
    let lds = s.lds();
    let mode = s.m.i32(1 | 8);
    s.op(join, "barrier", Attr::NoDuplicate, s.t.void, 80, &[mode]);

    let mut replacements = Vec::with_capacity(p.words.len());
    for (slot, &id) in p.words.iter().enumerate() {
        let source = V::Inst(id);
        let ty = s.m.type_of(source);
        let slot = s.m.i32(slot as u32);
        let bits = if ty == s.t.i32 {
            source
        } else {
            let cast = if ty == s.t.i1 {
                Cast::ZExt
            } else {
                Cast::Bitcast
            };
            s.m.cast(leader, cast, source, s.t.i32)
        };
        let to = s.m.element(leader, lds, slot);
        s.m.store(leader, to, bits);

        let from = s.m.element(join, lds, slot);
        let bits = s.m.load(join, from);
        let value = if ty == s.t.i32 {
            bits
        } else {
            let cast = if ty == s.t.i1 {
                Cast::Trunc
            } else {
                Cast::Bitcast
            };
            s.m.cast(join, cast, bits, ty)
        };
        replacements.push((source, value));
    }
    s.m.terminate(leader, Term::Br(join));
    s.m.terminate(join, old_term);

    // Rewrite original consumers only. The leader (including stores) must
    // keep its own definitions. A phi formerly on the entry edge now reads
    // the reloaded value on the join edge, even on a loop's first visit.
    let replace = |v| {
        replacements
            .iter()
            .find(|&&(old, _)| old == v)
            .map_or(v, |&(_, new)| new)
    };
    let m = &mut s.m;
    for b in (1..leader).chain(std::iter::once(join)) {
        let block = &mut m.blocks[b];
        if let Some(Term::CondBr(c, ..)) = &mut block.term {
            *c = replace(*c);
        }
        let body = if b == join { &p.lane } else { &block.body };
        for &id in block.phis.iter().chain(body) {
            let op = &mut m.insts[id as usize].op;
            map_operands(op, replace);
            if let Op::Phi(edges) = op {
                for (_, from) in edges {
                    if *from == 0 {
                        *from = join;
                    }
                }
            }
        }
    }
    m.blocks[join].body.extend(p.lane);
}
