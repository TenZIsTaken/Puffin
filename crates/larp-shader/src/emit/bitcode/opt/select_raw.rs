//! Replace a bank of eight-way pixel selects with directly addressed
//! scalar SRV reads. Only use an existing, dominating row address, for
//! the same singleton SRV and byte-address convention. No descriptor,
//! root, control flow, sampler, arithmetic on floats or load width changes.
//!
//! Let k = UMin(x, 7). The exact equality chain selects row k for every
//! u32 x. With wrapping u32 adds and a component offset c,
//!
//!     (base + (k << 4)) + c == base + (c + 16*k)
//!
//! Select the address *before* applying the original UMin and view shift.
//! Even at wraparound, clamp saturation and view boundaries the retained
//! load reads exactly the bytes of the selected scalar. The unselected
//! reads must have no other use, effect or status observer.

use super::{
    Attr, Bin, Const, Effect, FxHashMap, FxHashSet, MdDef, Module, Op, Tree, TypeDef, V,
    for_each_operand, pred, successors,
};
use crate::emit::{lower, shader::PROMOTED_TABLE_SRV_SPACE};
use std::sync::OnceLock;

#[cfg(all(test, windows))]
mod fixture_tests;

#[cfg(test)]
thread_local! {
    pub(in crate::emit) static TEST_DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn run(m: &mut Module) {
    static MODE: OnceLock<Option<bool>> = OnceLock::new();
    let Some(report) = *MODE.get_or_init(|| match std::env::var("LARP_SELECT_RAW").as_deref() {
        Ok("1") => Some(false),
        Ok("report") => Some(true),
        _ => None,
    }) else {
        return;
    };
    #[cfg(test)]
    if TEST_DISABLED.get() {
        return;
    }
    if !m.pixel_stage
        || !cfg!(windows)
        || larp_core::host::on_wine()
        || !lower::host_nvidia()
        || lower::host_max_wave() != 32
        || !lower::host_uses_wave32()
    {
        return;
    }
    let trial = transform(m);
    if report {
        let hash = crate::emit::by_hash::current_hash();
        match trial {
            Ok(t) => eprintln!(
                "select raw hash={hash:016x} roots={} reads_removed={} removed={} local={} candidate={}",
                t.roots,
                t.roots * 7,
                t.removed,
                t.before,
                t.after
            ),
            Err(reason) => eprintln!("select raw hash={hash:016x} declined {reason}"),
        }
    }
}

#[derive(Debug)]
struct Trial {
    roots: usize,
    removed: usize,
    before: usize,
    after: usize,
}

fn literal(m: &Module, x: V) -> Option<u32> {
    let (32, k) = m.int_k(x)? else { return None };
    u32::try_from(k).ok()
}

fn id(v: V) -> Option<u32> {
    if let V::Inst(i) = v { Some(i) } else { None }
}

fn u32_value(m: &Module, v: V) -> bool {
    matches!(v, V::Inst(_) | V::Const(_)) && m.int_bits(m.type_of(v)) == Some(32)
}

fn umin(m: &Module, v: V) -> Option<(V, V)> {
    let Op::Call(f, args) = m.op_of(v)? else {
        return None;
    };
    let &[code, a, b] = args.as_slice() else {
        return None;
    };
    let fun = &m.funcs[*f as usize];
    (fun.name == "dx.op.binary.i32"
        && fun.attr == Some(Attr::ReadNone)
        && literal(m, code) == Some(40)
        && [a, b, v].into_iter().all(|x| u32_value(m, x)))
    .then_some((a, b))
}

// No heap descriptor indexing or runtime-selected register. The same
// annotated handle is retained. Restrict this trial to descriptor-table
// SRVs in pixel space, excluding host tables and root SRVs.
fn singleton(m: &Module, h: V) -> Option<()> {
    let [annotate, source, V::Const(props)] = m.call_args(h, "dx.op.annotateHandle")? else {
        return None;
    };
    let [create, _, _, _] = m.call_args(*source, "dx.op.createHandleFromBinding")? else {
        return None;
    };
    let Const::Aggregate(words) = &m.consts[*props as usize].1 else {
        return None;
    };
    let &[kind, flags] = words.as_slice() else {
        return None;
    };
    (matches!(m.singleton_binding(h), Some((_, space, 0)) if space == u64::from(PROMOTED_TABLE_SRV_SPACE))
        && literal(m, *annotate) == Some(216) && literal(m, *create) == Some(217)
        && literal(m, V::Const(kind)) == Some(11)
        && literal(m, V::Const(flags)) == Some(0)).then_some(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    base: V,
    shift: V,
    bound: V,
    handle: V,
    function: u32,
}

// Row-private nodes in dependency order. The retained chain's only
// operand edit will be to the first add. The fifth operation (extract)
// will take the result id of the original terminal select.
type Path = [u32; 5];

fn leaf(m: &Module, v: V) -> Option<(Source, u32, Path)> {
    let &Op::Extract(raw, 0) = m.op_of(v)? else {
        return None;
    };
    let (f, args, _) = m.raw_srv_load(id(raw)?)?;
    let &[op, handle, at, secondary, mask, alignment] = args else {
        return None;
    };
    let fun = &m.funcs[f as usize];
    if fun.attr != Some(Attr::ReadOnly)
        || !matches!(
            (fun.name.as_str(), &m.types[m.type_of(v).0 as usize]),
            ("dx.op.rawBufferLoad.f32", TypeDef::Float)
                | ("dx.op.rawBufferLoad.i32", TypeDef::Int(32))
        )
        || literal(m, op) != Some(139)
        || !u32_value(m, secondary)
        || !m.undef_value(secondary)
        || m.int_k(mask) != Some((8, 1))
        || literal(m, alignment) != Some(4)
    {
        return None;
    }
    let &Op::Bin(Bin::Add, clamped, shift) = m.op_of(at)? else {
        return None;
    };
    let (addr, bound) = umin(m, clamped)?;
    let &Op::Bin(Bin::Sub, limit, same_shift) = m.op_of(bound)? else {
        return None;
    };
    let &Op::Bin(Bin::Add, base, offset) = m.op_of(addr)? else {
        return None;
    };
    if ![at, shift, base].into_iter().all(|x| u32_value(m, x))
        || shift != same_shift
        || literal(m, limit) != Some(0x7fff_ffc0)
        || m.and_mask(shift, 12).is_none()
        || id(base).is_none()
    {
        return None;
    }
    let path = [id(addr)?, id(clamped)?, id(at)?, id(raw)?, id(v)?];
    Some((
        Source {
            base,
            shift,
            bound,
            handle,
            function: f,
        },
        literal(m, offset)?,
        path,
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Group {
    source: Source,
    selector: V,
    tests: [u32; 7],
}

// Equal SSA names are sufficient for all defined values, including
// wrapping and exceptional bit patterns. A literal undef can instead
// choose a different value for each use. Reject one anywhere upstream of
// a reused selector or address. Only ignore known non-data operands of
// our pixel intrinsics, including unused dimensions of Texture2D.
fn defined_inputs(m: &Module, group: Group) -> bool {
    let mut todo = vec![group.selector, group.source.base, group.source.shift];
    let mut seen = FxHashSet::default();
    while let Some(value) = todo.pop() {
        if m.undef_value(value) {
            return false;
        }
        let V::Inst(i) = value else { continue };
        if !seen.insert(i) {
            continue;
        }
        if seen.len() > 512 {
            return false;
        }
        match &m.insts[i as usize].op {
            Op::Call(f, args) => {
                let name = m.funcs[*f as usize].name.as_str();
                let code = args.first().and_then(|&v| literal(m, v));
                for (n, &arg) in args.iter().enumerate() {
                    if !m.undef_value(arg) {
                        todo.push(arg);
                        continue;
                    }
                    match (name, code, args.len(), n) {
                        ("dx.op.loadInput.f32" | "dx.op.loadInput.i32", Some(4), 5, 4) => (),
                        (
                            "dx.op.rawBufferLoad.i32" | "dx.op.rawBufferLoad.f32",
                            Some(139),
                            6,
                            3,
                        ) if m.raw_srv_load(i).is_some() => (),
                        ("dx.op.sampleBias.f32", Some(61), 12, 5 | 6 | 9 | 11) => {
                            let Some([_, _, V::Const(c)]) =
                                m.call_args(args[1], "dx.op.annotateHandle")
                            else {
                                return false;
                            };
                            let Const::Aggregate(props) = &m.consts[*c as usize].1 else {
                                return false;
                            };
                            if !props
                                .first()
                                .is_some_and(|&v| literal(m, V::Const(v)) == Some(2))
                            {
                                return false;
                            }
                        }
                        _ => return false,
                    }
                }
            }
            Op::Extract(x @ V::Inst(src), lane) => {
                if let Some((_, args, _)) = m.raw_srv_load(*src)
                    && (*lane > 3
                        || !args
                            .get(4)
                            .and_then(|&v| m.int_k(v))
                            .is_some_and(|(width, mask)| width == 8 && (mask & (1 << *lane)) != 0))
                {
                    return false;
                }
                todo.push(*x);
            }
            op => for_each_operand(op, |v| todo.push(v)),
        }
    }
    true
}

struct Chain {
    root: u32,
    keep: Path,
    nodes: Vec<u32>,
}

fn chain(m: &Module, root: u32) -> Option<(Group, Chain)> {
    let mut rows = [V::Inst(root); 8];
    let mut tests = [0; 7];
    let mut nodes = Vec::with_capacity(47);
    let mut tail = V::Inst(root);
    let mut selector = None;
    for row in (1..=7).rev() {
        let &Op::Select(c, yes, no) = m.op_of(tail)? else {
            return None;
        };
        let &Op::Cmp(pred::EQ, a, b) = m.op_of(c)? else {
            return None;
        };
        let k = if literal(m, a) == Some(row as u32) {
            b
        } else if literal(m, b) == Some(row as u32) {
            a
        } else {
            return None;
        };
        if selector.replace(k).is_some_and(|old| old != k)
            || m.type_of(yes) != m.type_of(tail)
            || m.type_of(no) != m.type_of(tail)
        {
            return None;
        }
        tests[row - 1] = id(c)?;
        nodes.push(id(tail)?);
        rows[row] = yes;
        tail = no;
    }
    rows[0] = tail;
    let selector = selector?;
    let (a, b) = umin(m, selector)?;
    if !(literal(m, a) == Some(7) && id(b).is_some() || literal(m, b) == Some(7) && id(a).is_some())
    {
        return None;
    }
    let (source, component, keep) = leaf(m, rows[0])?;
    if component & 3 != 0 {
        return None;
    }
    singleton(m, source.handle)?;
    nodes.extend(keep);
    for (i, &v) in rows.iter().enumerate().skip(1) {
        let (s, offset, path) = leaf(m, v)?;
        if s != source || component.checked_add(16 * i as u32)? != offset {
            return None;
        }
        nodes.extend(path);
    }
    Some((
        Group {
            source,
            selector,
            tests,
        },
        Chain { root, keep, nodes },
    ))
}

// A different invocation can visit a different block. Refuse UAV and
// shared-memory writes everywhere, even after all candidate reads.
fn read_only(m: &Module, tree: &Tree) -> bool {
    let effects = m.effects();
    for &b in &tree.order {
        for &i in &m.blocks[b].body {
            if m.class(&effects, i) != Effect::Writes {
                continue;
            }
            let Op::Call(f, args) = &m.insts[i as usize].op else {
                return false;
            };
            let name = m.funcs[*f as usize].name.as_str();
            let opcode = args.first().and_then(|&v| literal(m, v));
            if !matches!(
                (name, opcode),
                ("dx.op.discard", Some(82))
                    | ("dx.op.storeOutput.f32" | "dx.op.storeOutput.i32", Some(5))
            ) {
                return false;
            }
        }
    }
    true
}

// No movement past a kill, output, derivative, texture, wave, quad,
// implicit-LOD read or unknown operation. The sample which supplied x
// may precede the entire window.
fn transparent(m: &Module, i: u32) -> bool {
    match &m.insts[i as usize].op {
        Op::Bin(..) | Op::Cmp(..) | Op::Cast(..) | Op::Select(..) | Op::Extract(..) => true,
        Op::Call(f, args) => {
            let fun = &m.funcs[*f as usize];
            match (
                fun.name.as_str(),
                fun.attr,
                args.first().and_then(|&v| literal(m, v)),
            ) {
                ("dx.op.binary.i32", Some(Attr::ReadNone), Some(40))
                | ("dx.op.tertiary.f32", Some(Attr::ReadNone), Some(46)) => true,
                (
                    "dx.op.rawBufferLoad.i32" | "dx.op.rawBufferLoad.f32",
                    Some(Attr::ReadOnly),
                    Some(139),
                ) => m.raw_srv_load(i).is_some(),
                _ => false,
            }
        }
        _ => false,
    }
}

// Check the original and provisional bodies against real definition sites.
// In particular, the dynamic byte address must already dominate the new
// read. No assumptions about the numerical order of instruction ids.
fn available(m: &Module, tree: &Tree, target: usize) -> bool {
    let mut sites = vec![None; m.insts.len()];
    for &b in &tree.order {
        let block = &m.blocks[b];
        for (n, &i) in block.phis.iter().chain(&block.body).enumerate() {
            if sites[i as usize].replace((b, n)).is_some() {
                return false;
            }
        }
    }
    let block = &m.blocks[target];
    for (n, &i) in block.body.iter().enumerate() {
        let mut ok = true;
        for_each_operand(&m.insts[i as usize].op, |v| {
            if let V::Inst(x) = v {
                ok &= sites[x as usize].is_some_and(|(b, rank)| {
                    if b == target {
                        rank < block.phis.len() + n
                    } else {
                        Module::dominates(&tree.idom, b, target)
                    }
                });
            }
        });
        if !ok {
            return false;
        }
    }
    true
}

fn in_cycle(m: &Module, b: usize) -> bool {
    let mut seen = vec![false; m.blocks.len()];
    let mut todo = successors(m.blocks[b].term).to_vec();
    while let Some(x) = todo.pop() {
        if x == b {
            return true;
        }
        if !std::mem::replace(&mut seen[x], true) {
            todo.extend_from_slice(&successors(m.blocks[x].term));
        }
    }
    false
}

// Static local SSA envelope, including every value entering the body
// for its full duration and every live-out from its definition. No global
// loop-convergence assumption or physical register inference.
fn envelope(m: &Module, b: usize, uses: &[u32]) -> usize {
    let body = &m.blocks[b].body;
    let mut local = FxHashMap::<u32, u32>::default();
    for &i in body {
        local.insert(i, 0);
    }
    let mut live = FxHashSet::default();
    for &i in body {
        for_each_operand(&m.insts[i as usize].op, |v| {
            if let V::Inst(x) = v {
                if let Some(count) = local.get_mut(&x) {
                    *count += 1;
                } else {
                    live.insert(x);
                }
            }
        });
    }
    for (&i, &count) in &local {
        if uses[i as usize] > count {
            live.insert(i);
        }
    }
    let mut peak = live.len();
    for &i in body.iter().rev() {
        live.remove(&i);
        for_each_operand(&m.insts[i as usize].op, |v| {
            if let V::Inst(x) = v {
                live.insert(x);
            }
        });
        peak = peak.max(live.len());
    }
    peak
}

const MIN_CHAINS: usize = 4;
const MAX_CHAINS: usize = 64;

struct Plan {
    block: usize,
    dynamic: V,
    roots: FxHashMap<u32, Path>,
    remove: FxHashSet<u32>,
}

fn plan(m: &Module, b: usize, uses: &[u32]) -> Option<Plan> {
    let body = &m.blocks[b].body;
    if !(MIN_CHAINS * 47 + 7..=8192).contains(&body.len()) {
        return None;
    }
    let mut group = None;
    let mut roots = FxHashMap::default();
    let mut remove = FxHashSet::default();
    for &i in body {
        if !matches!(m.insts[i as usize].op, Op::Select(..)) {
            continue;
        }
        let Some((g, c)) = chain(m, i) else { continue };
        if group.replace(g).is_some_and(|old| old != g)
            || roots.len() >= MAX_CHAINS
            || uses[c.root as usize] == 0
        {
            return None;
        }
        for x in c.nodes {
            if !remove.insert(x) || (x != c.root && uses[x as usize] != 1) {
                return None;
            }
        }
        roots.insert(c.root, c.keep);
    }
    let g = group?;
    if roots.len() < MIN_CHAINS || !defined_inputs(m, g) {
        return None;
    }
    // All predicates must be private to this family. A malformed chain
    // sharing any predicate, including one with an extra status observer,
    // vetoes the entire transaction.
    for c in g.tests {
        if !remove.insert(c) || uses[c as usize] as usize != roots.len() {
            return None;
        }
    }
    let mut dynamic = None;
    let mut hits = 0;
    let mut start = body.len();
    let mut end = 0;
    for (n, &i) in body.iter().enumerate() {
        if remove.contains(&i) {
            hits += 1;
            start = start.min(n);
            end = n;
            if roots.contains_key(&i) && dynamic.is_none() {
                return None;
            }
            continue;
        }
        if let Op::Bin(Bin::Add, base, shl) = m.insts[i as usize].op
            && base == g.source.base
            && let Some(&Op::Bin(Bin::Shl, k, bits)) = m.op_of(shl)
            && k == g.selector
            && literal(m, bits) == Some(4)
            && u32_value(m, shl)
            && u32_value(m, V::Inst(i))
            && dynamic.replace(V::Inst(i)).is_some()
        {
            return None;
        }
    }
    if hits != remove.len() || body[start..=end].iter().any(|&i| !transparent(m, i)) {
        return None;
    }
    Some(Plan {
        block: b,
        dynamic: dynamic?,
        roots,
        remove,
    })
}

fn transform(m: &mut Module) -> Result<Trial, &'static str> {
    if !m.pixel_stage
        || m.blocks.is_empty()
        || m.blocks.len() > 2048
        || m.insts.len() > 262_144
        || m.mds
            .iter()
            .any(|md| matches!(md, MdDef::Value(_, V::Inst(_))))
        || !m
            .blocks
            .iter()
            .any(|block| block.body.len() >= MIN_CHAINS * 47 + 7)
    {
        return Err("module");
    }
    let tree = m.dominator_tree();
    let uses = m.instruction_uses();
    let mut candidates = tree.order.iter().filter_map(|&b| plan(m, b, &uses));
    let p = candidates.next().ok_or("shape")?;
    if candidates.next().is_some() {
        return Err("multiple blocks");
    }
    if !read_only(m, &tree) {
        return Err("shader writes");
    }
    let b = p.block;
    if in_cycle(m, b) || !available(m, &tree, b) {
        return Err("cycle or dominance");
    }
    let before = envelope(m, b, &uses);
    let old_flags = m.strict_fp_insts();
    let old = std::mem::take(&mut m.blocks[b].body);
    let mut saved = Vec::with_capacity(2 * p.roots.len());
    for &i in &old {
        if let Some(&[addr, clamp, shifted, load, extract]) = p.roots.get(&i) {
            // Keep the existing UMin, shift, load and extract. Reuse the
            // outermost select's SSA id so all consumers are unchanged.
            let op = &mut m.insts[addr as usize].op;
            saved.push((addr, op.clone()));
            let Op::Bin(Bin::Add, base, _) = op else {
                unreachable!()
            };
            *base = p.dynamic;
            let value = m.insts[extract as usize].op.clone();
            saved.push((i, std::mem::replace(&mut m.insts[i as usize].op, value)));
            m.blocks[b].body.extend([addr, clamp, shifted, load, i]);
        } else if !p.remove.contains(&i) {
            m.blocks[b].body.push(i);
        }
    }
    let after = envelope(m, b, &m.instruction_uses());
    let flags = m.strict_fp_insts();
    let changed = m.fast_fp
        && tree.order.iter().any(|&block| {
            m.blocks[block].body.iter().any(|&i| {
                let inst = &m.insts[i as usize];
                matches!(inst.op, Op::Bin(..))
                    && matches!(m.types[inst.ty.0 as usize], TypeDef::Float)
                    && flags[i as usize] != old_flags[i as usize]
            })
        });
    if changed || after > before || !available(m, &tree, b) {
        m.blocks[b].body = old;
        for (i, op) in saved {
            m.insts[i as usize].op = op;
        }
        return Err("precision, pressure or dominance");
    }
    Ok(Trial {
        roots: p.roots.len(),
        removed: old.len() - m.blocks[b].body.len(),
        before,
        after,
    })
}

#[cfg(test)]
mod tests {
    use super::super::Term;
    use super::*;

    const ROOTS: usize = 4;
    struct Fixture {
        m: Module,
        inputs: [V; 3],
        handle: V,
        dynamic: V,
        selector: V,
        roots: Vec<u32>,
        paths: Vec<Path>,
    }

    fn fixture() -> Fixture {
        let mut m = Module::default();
        m.pixel_stage = true;
        m.fast_fp = true;
        let b = m.new_block();
        let t = m.int(32);
        let f = m.float();
        let byte = m.int(8);
        let void = m.void();
        let hty = m.named_struct("dx.types.Handle", vec![t]);
        let props = m.named_struct("dx.types.ResourceProperties", vec![t, t]);
        let binding = m.named_struct("dx.types.ResBind", vec![t, t, t, byte]);
        let ret = m.named_struct("dx.types.ResRet.f32", vec![f, f, f, f, t]);
        let z = m.i32(0);
        let s = m.i32(PROMOTED_TABLE_SRV_SPACE);
        let class = m.i8(0);
        let slot = m.i32(17);
        let bind = m.aggregate(binding, &[slot, slot, s, class]);
        let uniform = m.bool(false);
        let raw = m.emit_dx_op(
            b,
            "createHandleFromBinding",
            Attr::ReadNone,
            hty,
            217,
            &[bind, slot, uniform],
        );
        let kind = m.i32(11);
        let desc = m.aggregate(props, &[kind, z]);
        let handle = m.emit_dx_op(b, "annotateHandle", Attr::ReadNone, hty, 216, &[raw, desc]);
        let inputs = std::array::from_fn(|n| {
            let col = m.i8(n as u8);
            m.emit_dx_op(b, "loadInput.i32", Attr::ReadNone, t, 4, &[z, z, col, z])
        });
        let [base, bias, x] = inputs;
        let mask = m.i32(12);
        let shift = m.bin(b, Bin::And, bias, mask);
        let end = m.i32(0x7fff_ffc0);
        let limit = m.bin(b, Bin::Sub, end, shift);
        let seven = m.i32(7);
        let selector = m.emit_dx_op(b, "binary.i32", Attr::ReadNone, t, 40, &[seven, x]);
        let four = m.i32(4);
        let secondary = m.undef(t);
        let scalar = m.i8(1);
        let mut paths = Vec::new();
        let mut banks = Vec::new();
        for j in 0..ROOTS {
            let mut rows = Vec::new();
            for row in 0..8 {
                let offset = m.i32(64 + j as u32 * 128 + 16 * row);
                let address = m.bin(b, Bin::Add, base, offset);
                let clamped =
                    m.emit_dx_op(b, "binary.i32", Attr::ReadNone, t, 40, &[address, limit]);
                let at = m.bin(b, Bin::Add, clamped, shift);
                let value = m.emit_dx_op(
                    b,
                    "rawBufferLoad.f32",
                    Attr::ReadOnly,
                    ret,
                    139,
                    &[handle, at, secondary, scalar, four],
                );
                let word = m.extract(b, value, 0);
                paths.push([address, clamped, at, value, word].map(|v| id(v).unwrap()));
                rows.push(word);
            }
            banks.push(rows);
        }
        let scaled = m.bin(b, Bin::Shl, selector, four);
        let dynamic = m.bin(b, Bin::Add, base, scaled);
        let tests: Vec<_> = (1..8)
            .map(|row| {
                let k = m.i32(row);
                if row % 2 == 0 {
                    m.cmp(b, pred::EQ, k, selector)
                } else {
                    m.cmp(b, pred::EQ, selector, k)
                }
            })
            .collect();
        let mut roots = Vec::new();
        for rows in banks {
            let mut value = rows[0];
            for j in 1..8 {
                value = m.select(b, tests[j - 1], rows[j], value);
            }
            roots.push(id(value).unwrap());
        }
        for (i, &root) in roots.iter().enumerate() {
            let col = m.i8(i as u8);
            m.emit_dx_op(
                b,
                "storeOutput.f32",
                Attr::NoUnwind,
                void,
                5,
                &[z, z, col, V::Inst(root)],
            );
        }
        m.terminate(b, Term::Ret);
        Fixture {
            m,
            inputs,
            handle,
            dynamic,
            selector,
            roots,
            paths,
        }
    }

    // Independent local interpreter. Float payloads never enter host
    // floating-point arithmetic. Include NaNs, infinities and signed zero.
    fn payload(addr: u32) -> u32 {
        match (addr >> 2) & 15 {
            0 => 0x7fc0_1122,
            1 => 0xff80_1234,
            2 => 0x8000_0000,
            3 => 0x7f80_0000,
            4 => 1,
            _ => addr.wrapping_mul(0x9e37_79b9),
        }
    }

    fn execute(f: &Fixture, input: [u32; 3]) -> (Vec<u32>, Vec<u32>) {
        let mut reads = Vec::new();
        let mut vals = vec![None; f.m.insts.len()];
        for &i in &f.m.blocks[0].body {
            let value = |v| match v {
                V::Inst(n) => vals[n as usize].unwrap(),
                _ => literal(&f.m, v).unwrap(),
            };
            let result = match &f.m.insts[i as usize].op {
                Op::Bin(Bin::Add, a, b) => value(*a).wrapping_add(value(*b)),
                Op::Bin(Bin::Sub, a, b) => value(*a).wrapping_sub(value(*b)),
                Op::Bin(Bin::And, a, b) => value(*a) & value(*b),
                Op::Bin(Bin::Shl, a, b) => value(*a) << value(*b),
                Op::Cmp(pred::EQ, a, b) => u32::from(value(*a) == value(*b)),
                Op::Select(c, a, b) => value(if value(*c) != 0 { *a } else { *b }),
                Op::Extract(v, 0) => value(*v),
                Op::Call(c, args) => match f.m.funcs[*c as usize].name.as_str() {
                    "dx.op.createHandleFromBinding"
                    | "dx.op.annotateHandle"
                    | "dx.op.storeOutput.f32" => continue,
                    "dx.op.loadInput.i32" => {
                        input[f.inputs.iter().position(|&x| x == V::Inst(i)).unwrap()]
                    }
                    "dx.op.binary.i32" => value(args[1]).min(value(args[2])),
                    "dx.op.rawBufferLoad.f32" => {
                        assert_eq!(args[1], f.handle);
                        let addr = value(args[2]);
                        reads.push(addr);
                        payload(addr)
                    }
                    _ => panic!("unexpected call"),
                },
                _ => panic!("unexpected instruction"),
            };
            vals[i as usize] = Some(result);
        }
        (
            f.roots.iter().map(|&i| vals[i as usize].unwrap()).collect(),
            reads,
        )
    }

    fn decline(f: &mut Fixture) {
        let before = format!("{:?} {:?}", f.m.blocks, f.m.insts);
        assert!(transform(&mut f.m).is_err());
        assert_eq!(before, format!("{:?} {:?}", f.m.blocks, f.m.insts));
    }

    #[test]
    fn selected_scalar_matches_all_rows_payloads_wrap_and_saturation() {
        let control = fixture();
        let mut trial = fixture();
        let result = transform(&mut trial.m).unwrap();
        assert_eq!(result.roots, ROOTS);
        assert_eq!(result.removed, 42 * ROOTS + 7);
        for base in [
            0,
            16,
            0x7fff_fdb0,
            0x7fff_ff78,
            0x8000_0000,
            0xffff_ff80,
            0xffff_fffc,
        ] {
            for shift in [0, 4, 8, 12] {
                for x in (0..10).chain([0x8000_0000, u32::MAX]) {
                    let input = [base, shift, x];
                    let (orig, addresses) = execute(&control, input);
                    let (new, actual) = execute(&trial, input);
                    assert_eq!(orig, new);
                    assert_eq!(addresses.len(), 8 * ROOTS);
                    assert_eq!(actual.len(), ROOTS);
                    for (j, addr) in actual.into_iter().enumerate() {
                        let offset = 64 + 128 * j as u32 + 16 * x.min(7);
                        assert_eq!(
                            base.wrapping_add(offset).min(0x7fff_ffc0 - shift) + shift,
                            addr
                        );
                        assert_eq!(addresses[8 * j + x.min(7) as usize], addr);
                    }
                }
            }
        }
        decline(&mut trial);
    }

    #[test]
    fn missing_bound_changed_stride_or_non_dominating_dynamic_base_declines() {
        for variant in 0..5 {
            let mut f = fixture();
            let dyn_id = id(f.dynamic).unwrap();
            let selector = id(f.selector).unwrap();
            let wrong = f.m.i32(8);
            let i = f.paths[3][0];
            match variant {
                0 => {
                    let Op::Call(_, ref mut args) = f.m.insts[selector as usize].op else {
                        unreachable!()
                    };
                    args[1] = wrong;
                }
                1 => {
                    let Op::Bin(_, _, ref mut k) = f.m.insts[i as usize].op else {
                        unreachable!()
                    };
                    *k = wrong;
                }
                2 => {
                    let body = &mut f.m.blocks[0].body;
                    body.retain(|&v| v != dyn_id);
                    body.push(dyn_id);
                }
                3 => {
                    let Op::Bin(_, ref mut base, _) = f.m.insts[dyn_id as usize].op else {
                        unreachable!()
                    };
                    *base = f.inputs[1];
                }
                _ => {
                    let Op::Select(_, ref mut a, ref mut b) = f.m.insts[f.roots[0] as usize].op
                    else {
                        unreachable!()
                    };
                    std::mem::swap(a, b);
                }
            }
            decline(&mut f);
        }
    }

    #[test]
    fn resource_identity_status_width_and_channel_observers_are_preserved() {
        for case in 0..8 {
            let mut f = fixture();
            let [_, clamp, _, raw, word] = f.paths[13];
            let one = f.m.i32(1);
            let wide = f.m.i8(3);
            let nonuniform = f.m.bool(true);
            match case {
                0 => {
                    f.m.extract(0, V::Inst(raw), 4);
                }
                1 => {
                    let Op::Extract(_, ref mut lane) = f.m.insts[word as usize].op else {
                        unreachable!()
                    };
                    *lane = 1;
                }
                2 => {
                    let Op::Call(_, ref mut args) = f.m.insts[clamp as usize].op else {
                        unreachable!()
                    };
                    args[2] = one;
                }
                3 => {
                    let Op::Call(_, args) = f.m.op_of(f.handle).unwrap() else {
                        unreachable!()
                    };
                    let bind = id(args[1]).unwrap();
                    let Op::Call(_, ref mut args) = f.m.insts[bind as usize].op else {
                        unreachable!()
                    };
                    args[3] = nonuniform;
                }
                _ => {
                    let Op::Call(_, ref mut args) = f.m.insts[raw as usize].op else {
                        unreachable!()
                    };
                    match case {
                        4 => args[4] = wide,
                        5 => args[1] = f.inputs[0],
                        6 => args[3] = one,
                        _ => args[5] = one,
                    }
                }
            }
            decline(&mut f);
        }
    }

    #[test]
    fn effects_anywhere_or_quad_and_implicit_sampling_in_window_decline() {
        for (name, attr, code, inside) in [
            ("bufferStore.f32", Attr::NoUnwind, 69, false),
            ("atomicBinOp.i32", Attr::NoUnwind, 78, false),
            ("discard", Attr::NoUnwind, 82, true),
            ("sampleBias.f32", Attr::ReadOnly, 61, true),
            ("waveReadLaneFirst.i32", Attr::ReadOnly, 118, true),
            ("unary.f32", Attr::ReadNone, 83, true),
        ] {
            let mut f = fixture();
            let t = f.m.int(32);
            let z = f.m.i32(0);
            f.m.emit_dx_op(0, name, attr, t, code, &[z]);
            if inside {
                let body = &mut f.m.blocks[0].body;
                let new = body.pop().unwrap();
                let n = body.iter().position(|&i| i == f.paths[4][4]).unwrap();
                body.insert(n, new);
            }
            decline(&mut f);
        }
    }

    #[test]
    fn legal_different_singleton_or_external_predicate_observer_vetoes_bank() {
        let mut f = fixture();
        let raw = f.paths[16][3];
        let &[annotation, original, props] =
            f.m.call_args(f.handle, "dx.op.annotateHandle").unwrap()
        else {
            unreachable!()
        };
        let &[create, bind, _, flag] =
            f.m.call_args(original, "dx.op.createHandleFromBinding")
                .unwrap()
        else {
            unreachable!()
        };
        let other = f.m.i32(18);
        let space = f.m.i32(PROMOTED_TABLE_SRV_SPACE);
        let class = f.m.i8(0);
        let ty = f.m.type_of(bind);
        let binding = f.m.aggregate(ty, &[other, other, space, class]);
        let Op::Call(create_fn, _) = f.m.insts[id(original).unwrap() as usize].op else {
            unreachable!()
        };
        let Op::Call(annotate_fn, _) = f.m.insts[id(f.handle).unwrap() as usize].op else {
            unreachable!()
        };
        let bare =
            f.m.call(0, V::Func(create_fn), vec![create, binding, other, flag]);
        let alternate =
            f.m.call(0, V::Func(annotate_fn), vec![annotation, bare, props]);
        assert!(singleton(&f.m, alternate).is_some());
        f.m.blocks[0].body.rotate_right(2);
        let Op::Call(_, ref mut args) = f.m.insts[raw as usize].op else {
            unreachable!()
        };
        args[1] = alternate;
        decline(&mut f);

        let mut f = fixture();
        let Op::Select(test, ..) = f.m.insts[f.roots[0] as usize].op else {
            unreachable!()
        };
        let x = f.m.new_block();
        let y = f.m.new_block();
        f.m.terminate(0, Term::CondBr(test, x, y));
        f.m.terminate(x, Term::Ret);
        f.m.terminate(y, Term::Ret);
        decline(&mut f);
    }

    #[test]
    fn selector_requires_defined_input_even_when_the_clamp_is_present() {
        for unknown in [false, true] {
            let mut f = fixture();
            let t = f.m.int(32);
            let k = id(f.selector).unwrap();
            let other = if unknown { f.m.undef(t) } else { f.inputs[0] };
            let choose = f.m.cmp(0, pred::EQ, f.inputs[0], f.inputs[1]);
            let input = f.m.select(0, choose, f.inputs[2], other);
            let body = &mut f.m.blocks[0].body;
            let pos = body.iter().position(|v| *v == k).unwrap();
            body[pos..].rotate_right(2);
            let Op::Call(_, ref mut args) = f.m.insts[k as usize].op else {
                unreachable!()
            };
            args[2] = input;
            if unknown {
                decline(&mut f);
            } else {
                assert!(transform(&mut f.m).is_ok());
            }
        }
    }
}
