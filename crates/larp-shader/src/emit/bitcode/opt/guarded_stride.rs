//! Late, guarded pixel record loads. Original addresses are
//! min((base + field) mod 2^32, LIMIT - bias) + bias, with bias in
//! {0,4,8,12}. Keep the entire scalar sequence on the slow edge.
//!
//! For a RawBuffer heap SRV (never a root descriptor), GetDimensions
//! supplies bytes in the *same view*. Let C = min(bytes, LIMIT + 4)
//! and D = last_field + 12 + 4. For unsigned base,
//!
//! `base < max(C, D-1) - (D-1)` iff `base + D <= C` (in u64).
//!
//! This guarantees no wrapping, clamp saturation, partial OOB vector,
//! extra field, or over-aligned access. The base multiplication itself
//! may wrap. Only the threshold is computed once in the preheader.
//! Helpers take their own edge. A wave vote can ignore helper lanes.
//! Both edges reconverge immediately before the old suffix, including
//! all wave, derivative, implicit-LOD and discard operations.

use super::{
    Attr, Bin, Cast, Const, Effect, FxHashSet, MdDef, Module, Op, Term, Tree, TypeDef,
    USER_DATA_SPACE, V, for_each_operand, pred, successors,
};
use crate::emit::lower;
use std::sync::OnceLock;

const LIMIT: u32 = 0x7fff_ffc0;
const MAX_SHIFT: u32 = 12;
const MIN_FIELDS: usize = 12;
const MAX_FIELDS: usize = 32;

#[cfg(all(test, windows))]
mod fixture_tests;

#[cfg(test)]
thread_local! {
    pub(in crate::emit) static TEST_DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn run(m: &mut Module) {
    static MODE: OnceLock<Option<bool>> = OnceLock::new();
    let Some(report) =
        *MODE.get_or_init(|| match std::env::var("LARP_GUARDED_STRIDE").as_deref() {
            Ok("1") => Some(false),
            Ok("report") => Some(true),
            _ => None,
        })
    else {
        return;
    };
    #[cfg(test)]
    if TEST_DISABLED.get() {
        return;
    }
    // In particular, do not share the uniform load handle with a size
    // query on AMD (see lower::size_view_handle).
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
                "guarded stride hash={hash:016x} slow_reads={} fast_reads={} peak={} candidate={}",
                t.fields,
                t.fields.div_ceil(4),
                t.before,
                t.after
            ),
            Err(reason) => eprintln!("guarded stride hash={hash:016x} declined {reason}"),
        }
    }
}

#[derive(Debug)]
struct Trial {
    fields: usize,
    before: usize,
    after: usize,
}

fn id(v: V) -> Option<u32> {
    if let V::Inst(i) = v { Some(i) } else { None }
}

fn literal(m: &Module, v: V) -> Option<u32> {
    let (32, n) = m.int_k(v)? else { return None };
    u32::try_from(n).ok()
}

fn i32_value(m: &Module, v: V) -> bool {
    matches!(v, V::Inst(_) | V::Const(_)) && m.int_bits(m.type_of(v)) == Some(32)
}

fn root(m: &Module, v: V) -> Option<()> {
    let &Op::Extract(row, 0..=3) = m.op_of(v)? else {
        return None;
    };
    let &[op, h, index] = m.call_args(row, "dx.op.cbufferLoadLegacy.i32")? else {
        return None;
    };
    if literal(m, op) != Some(59)
        || !i32_value(m, v)
        || !i32_value(m, index)
        || m.singleton_binding(h) != Some((0, u64::from(USER_DATA_SPACE), 2))
    {
        return None;
    }
    if literal(m, index).is_some() {
        return Some(());
    }
    // Allow the USER_ZERO term, but require a constant row of the
    // very same b0, never a per-lane or indirectly addressed index.
    // Only uniformity matters here. We do not assume its value is zero.
    let dynamic = match m.op_of(index)? {
        &Op::Bin(Bin::Add, a, b) if literal(m, a).is_some() => b,
        &Op::Bin(Bin::Add, a, b) if literal(m, b).is_some() => a,
        Op::Extract(..) => index,
        _ => return None,
    };
    let &Op::Extract(source, 0..=3) = m.op_of(dynamic)? else {
        return None;
    };
    let &[code, cbv, n] = m.call_args(source, "dx.op.cbufferLoadLegacy.i32")? else {
        return None;
    };
    (literal(m, code) == Some(59) && cbv == h && literal(m, n).is_some()).then_some(())
}

fn heap_view(m: &Module, handle: V) -> Option<()> {
    let &[annotate, source, V::Const(props)] = m.call_args(handle, "dx.op.annotateHandle")? else {
        return None;
    };
    let &[create, index, sampler, non_uniform] =
        m.call_args(source, "dx.op.createHandleFromHeap")?
    else {
        return None;
    };
    let Const::Aggregate(words) = &m.consts[props as usize].1 else {
        return None;
    };
    let &[kind, flags] = words.as_slice() else {
        return None;
    };
    root(m, index)?;
    (literal(m, annotate) == Some(216)
        && literal(m, create) == Some(218)
        && m.int_k(sampler) == Some((1, 0))
        && m.int_k(non_uniform) == Some((1, 0))
        && literal(m, V::Const(kind)) == Some(11)
        && literal(m, V::Const(flags)) == Some(0))
    .then_some(())
}

// A guard may not share a different choice of undef with an address.
// Limit the entire dependency cone to integer address arithmetic,
// bit-preserving casts of raw dwords, b0 loads and descriptor operations.
fn defined(m: &Module, base: V, bias: V, handle: V) -> bool {
    let mut todo = vec![base, bias, handle];
    let mut seen = FxHashSet::default();
    while let Some(v) = todo.pop() {
        if m.undef_value(v) {
            return false;
        }
        let V::Inst(i) = v else { continue };
        if !seen.insert(i) {
            continue;
        }
        if seen.len() > 256 {
            return false;
        }
        let op = &m.insts[i as usize].op;
        match op {
            Op::Bin(Bin::Add | Bin::Sub | Bin::And | Bin::Mul | Bin::Or | Bin::Xor, ..)
                if i32_value(m, v) =>
            {
                ()
            }
            Op::Bin(Bin::Shl | Bin::LShr, _, n)
                if i32_value(m, v) && literal(m, *n).is_some_and(|n| n < 32) =>
            {
                ()
            }
            Op::Phi(args) if i32_value(m, v) && args.len() == 2 => (),
            Op::Cast(Cast::Bitcast, _) if i32_value(m, v) => (),
            Op::Extract(raw, lane) => {
                if *lane >= 4 {
                    return false;
                }
                if let Some((_, args, _)) = id(*raw).and_then(|i| m.raw_srv_load(i)) {
                    if !args
                        .get(4)
                        .and_then(|mask| m.int_k(*mask))
                        .is_some_and(|(bits, n)| bits == 8 && n & (1u64 << *lane) != 0)
                    {
                        return false;
                    }
                } else if root(m, v).is_none() {
                    return false;
                }
            }
            Op::Call(f, args) => {
                let name = m.funcs[*f as usize].name.as_str();
                let code = args.first().and_then(|&v| literal(m, v));
                match (name, code) {
                    ("dx.op.rawBufferLoad.f32" | "dx.op.rawBufferLoad.i32", Some(139))
                        if args.len() == 6
                            && m.raw_srv_load(i).is_some()
                            && m.undef_value(args[3]) =>
                    {
                        todo.extend([args[1], args[2], args[4], args[5]]);
                        continue;
                    }
                    ("dx.op.createHandleFromHeap", Some(218))
                    | ("dx.op.createHandleFromBinding", Some(217))
                    | ("dx.op.annotateHandle", Some(216))
                    | ("dx.op.binary.i32", Some(40))
                    | ("dx.op.cbufferLoadLegacy.i32", Some(59)) => (),
                    _ => return false,
                }
            }
            _ => return false,
        }
        for_each_operand(op, |x| todo.push(x));
    }
    true
}

// All loads use a single existing immutable-view handle. Never widen
// across a potentially aliasing write, including a write via another UAV.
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
            let code = args.first().and_then(|&v| literal(m, v));
            if !matches!(
                (name, code),
                ("dx.op.storeOutput.f32" | "dx.op.storeOutput.i32", Some(5))
                    | ("dx.op.discard", Some(82))
            ) {
                return false;
            }
        }
    }
    true
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct View {
    function: u32,
    handle: V,
    base: V,
    bias: V,
    bound: V,
}

type Field = [u32; 5]; // offset add, UMin, bias add, raw call, extract

fn field(m: &Module, extract: u32, uses: &[u32]) -> Option<(View, u32, Field)> {
    let &Op::Extract(raw, 0) = m.op_of(V::Inst(extract))? else {
        return None;
    };
    let (function, args, _) = m.raw_srv_load(id(raw)?)?;
    let &[op, handle, at, secondary, mask, alignment] = args else {
        return None;
    };
    let fun = &m.funcs[function as usize];
    if fun.name != "dx.op.rawBufferLoad.f32"
        || fun.attr != Some(Attr::ReadOnly)
        || literal(m, op) != Some(139)
        || !i32_value(m, secondary)
        || !m.undef_value(secondary)
        || m.int_k(mask) != Some((8, 1))
        || literal(m, alignment) != Some(4)
    {
        return None;
    }
    let &Op::Bin(Bin::Add, clamped, bias) = m.op_of(at)? else {
        return None;
    };
    let call = m.op_of(clamped)?;
    let (addr, bound) = m.binary_i32_operands(call, 40)?;
    let Op::Call(f, _) = call else { return None };
    let &Op::Bin(Bin::Add, base, delta) = m.op_of(addr)? else {
        return None;
    };
    let chain = [id(addr)?, id(clamped)?, id(at)?, id(raw)?, extract];
    let TypeDef::Struct(_, members) = &m.types[m.type_of(raw).0 as usize] else {
        return None;
    };
    if m.funcs[*f as usize].attr != Some(Attr::ReadNone)
        || ![addr, bound, base, bias, clamped, at]
            .into_iter()
            .all(|v| i32_value(m, v))
        || members.len() != 5
        || members[..4]
            .iter()
            .any(|t| m.types[t.0 as usize] != TypeDef::Float)
        || chain[..4].iter().any(|&i| uses[i as usize] != 1)
        || uses[extract as usize] == 0
    {
        return None;
    }
    Some((
        View {
            function,
            handle,
            base,
            bias,
            bound,
        },
        literal(m, delta)?,
        chain,
    ))
}

// Require a single external entry and one unconditional trip to the
// header. Keep the original latch and its bounded watchdog untouched.
fn preheader(m: &Module, tree: &Tree, depth: &[u32], head: usize) -> Option<usize> {
    let &[a, b] = tree.preds[head].as_slice() else {
        return None;
    };
    let (pre, latch) = if Module::dominates(&tree.idom, head, a) {
        (b, a)
    } else {
        (a, b)
    };
    if head == latch
        || depth[head] != 1
        || depth[pre] != 0
        || depth[latch] != 1
        || !Module::dominates(&tree.idom, head, latch)
        || !matches!(m.blocks[pre].term,Some(Term::Br(h)) if h==head)
        || successors(m.blocks[head].term).contains(&head)
    {
        return None;
    }
    let Some(Term::CondBr(stop, exit, h)) = m.blocks[latch].term else {
        return None;
    };
    if h != head || depth[exit] != 0 {
        return None;
    }
    let &Op::Bin(Bin::Or, _, cmp) = m.op_of(stop)? else {
        return None;
    };
    let &Op::Cmp(pred::IUGE, next, cap) = m.op_of(cmp)? else {
        return None;
    };
    let &Op::Bin(Bin::Add, counter, one) = m.op_of(next)? else {
        return None;
    };
    let Op::Phi(values) = m.op_of(counter)? else {
        return None;
    };
    (m.blocks[head].phis.contains(&id(counter)?)
        && values.len() == 2
        && values.contains(&(next, latch))
        && values
            .iter()
            .any(|&(x, b)| b == pre && literal(m, x) == Some(0))
        && literal(m, one) == Some(1)
        && (1..=128).contains(&literal(m, cap)?))
    .then_some(pre)
}

struct Plan {
    pre: usize,
    head: usize,
    first: usize,
    end: usize,
    view: View,
    fields: Vec<Field>,
    casts: Vec<u32>,
}

// Scope the trial to full runs through the interior of a record.
// Absolutely no intervening operations apart from an immediate bitcast
// of the previous scalar. These casts can follow the merged values.
fn plan(m: &Module, pre: usize, head: usize, uses: &[u32], first: usize) -> Option<Plan> {
    let body = &m.blocks[head].body;
    let (view, 4, chain) = field(m, *body.get(first + 3)?, uses)? else {
        return None;
    };
    let &Op::Bin(Bin::Mul, index, step) = m.op_of(view.base)? else {
        return None;
    };
    let &Op::Cast(Cast::Bitcast, x) = m.op_of(index)? else {
        return None;
    };
    let &Op::Extract(raw, 0) = m.op_of(x)? else {
        return None;
    };
    m.raw_srv_load(id(raw)?)?;
    let stride = literal(m, step)? as usize;
    if stride % 4 != 0 || !(MIN_FIELDS + 2..=MAX_FIELDS + 2).contains(&(stride / 4)) {
        return None;
    }
    let &Op::Bin(Bin::Sub, limit, shift) = m.op_of(view.bound)? else {
        return None;
    };
    let scaled = m.and_mask(view.bias, MAX_SHIFT)?;
    let &Op::Bin(Bin::LShr, word, n) = m.op_of(scaled)? else {
        return None;
    };
    if literal(m, limit) != Some(LIMIT)
        || shift != view.bias
        || literal(m, n)? >= 32
        || body.get(first..first + 4)? != &chain[1..]
    {
        return None;
    }
    root(m, word)?;
    heap_view(m, view.handle)?;
    let mut end = first + 4;
    let mut fields = vec![chain];
    let mut casts = Vec::new();
    let count = stride / 4 - 2;
    while fields.len() < count {
        let i = *body.get(end)?;
        if matches!(m.insts[i as usize].op,Op::Cast(Cast::Bitcast,V::Inst(e)) if e==fields.last()?[4])
        {
            casts.push(i);
            end += 1;
        }
        let (source, delta, path) = field(m, *body.get(end + 4)?, uses)?;
        if source != view || delta != 4 * (fields.len() as u32 + 1) || body[end..end + 5] != path {
            return None;
        }
        fields.push(path);
        end += 5;
    }
    Some(Plan {
        pre,
        head,
        first,
        end,
        view,
        fields,
        casts,
    })
}

// Check phis by incoming edge, ordinary uses by position. Include the
// terminator and ensure no new GetDimensions moved above its handle.
fn valid(m: &Module, tree: &Tree) -> bool {
    let mut sites = vec![None; m.insts.len()];
    for &b in &tree.order {
        let block = &m.blocks[b];
        for (pos, &i) in block.phis.iter().chain(&block.body).enumerate() {
            if sites[i as usize].replace((b, pos)).is_some() {
                return false;
            }
        }
    }
    let available = |v, b, n| {
        let V::Inst(i) = v else { return true };
        sites[i as usize].is_some_and(|(site, pos)| {
            if b == site {
                pos < n
            } else {
                Module::dominates(&tree.idom, site, b)
            }
        })
    };
    for &b in &tree.order {
        let block = &m.blocks[b];
        for &i in &block.phis {
            let Op::Phi(values) = &m.insts[i as usize].op else {
                return false;
            };
            if values.len() != tree.preds[b].len()
                || values.iter().enumerate().any(|(n, &(v, from))| {
                    !tree.preds[b].contains(&from)
                        || values[..n].iter().any(|&(_, p)| p == from)
                        || !available(v, from, usize::MAX)
                })
            {
                return false;
            }
        }
        for (pos, &i) in block.body.iter().enumerate() {
            let mut ok = true;
            for_each_operand(&m.insts[i as usize].op, |v| {
                ok &= available(v, b, block.phis.len() + pos)
            });
            if !ok {
                return false;
            }
        }
        match block.term {
            None => return false,
            Some(Term::CondBr(v, ..)) if !available(v, b, usize::MAX) => return false,
            _ => (),
        }
    }
    true
}

// Only append new instructions and declarations. Old operations edited
// in place are the extracts (become join phis) and successor phis.
fn rewrite(m: &mut Module, p: &Plan, saved: &mut Vec<(u32, Op)>) -> usize {
    let View {
        handle,
        base,
        bias,
        function,
        ..
    } = p.view;
    let t = m.int(32);
    let dims = m.named_struct("dx.types.Dimensions", vec![t; 4]);
    let undef = m.undef(t);
    let size = m.emit_dx_op(
        p.pre,
        "getDimensions",
        Attr::ReadOnly,
        dims,
        72,
        &[handle, undef],
    );
    let width = m.extract(p.pre, size, 0);
    let cap = m.i32(LIMIT + 4);
    let cut = m.i32(4 * p.fields.len() as u32 + MAX_SHIFT + 3);
    let bounded = m.emit_dx_op(p.pre, "binary.i32", Attr::ReadNone, t, 40, &[width, cap]);
    let floor = m.emit_dx_op(p.pre, "binary.i32", Attr::ReadNone, t, 39, &[bounded, cut]);
    let threshold = m.bin(p.pre, Bin::Sub, floor, cut);

    let fast = m.new_block();
    let slow = m.new_block();
    let join = m.new_block();
    let suffix = m.blocks[p.head].body.split_off(p.end);
    m.blocks[p.head].body.truncate(p.first);
    m.blocks[join].body.extend_from_slice(&p.casts);
    m.blocks[join].body.extend(suffix);
    let term = m.blocks[p.head].term;
    m.blocks[join].term = term;
    for &target in &*successors(term) {
        for &i in &m.blocks[target].phis {
            let op = &mut m.insts[i as usize].op;
            saved.push((i, op.clone()));
            let Op::Phi(incoming) = op else {
                unreachable!()
            };
            for (_, from) in incoming {
                if *from == p.head {
                    *from = join;
                }
            }
        }
    }
    let ok = m.cmp(p.head, pred::IULT, base, threshold);
    m.terminate(p.head, Term::CondBr(ok, fast, slow));

    let biased = m.bin(fast, Bin::Add, base, bias);
    for (chunk, group) in p.fields.chunks(4).enumerate() {
        let offset = m.i32(4 + 16 * chunk as u32);
        let at = m.bin(fast, Bin::Add, biased, offset);
        let mask = m.i8((1u8 << group.len()) - 1);
        let mut args = m.raw_srv_load(group[0][3]).unwrap().1.to_vec();
        args[2] = at;
        args[4] = mask;
        let vector = m.call(fast, V::Func(function), args);
        for (lane, &[off, clamp, shift, load, extract]) in group.iter().enumerate() {
            // The first offset was computed before the original clamp.
            if chunk != 0 || lane != 0 {
                m.blocks[slow].body.push(off);
            }
            m.blocks[slow].body.extend([clamp, shift, load]);
            let scalar = m.extract(slow, V::Inst(load), 0);
            let wide = m.extract(fast, vector, lane as u32);
            let phi = Op::Phi(vec![(wide, fast), (scalar, slow)]);
            saved.push((
                extract,
                std::mem::replace(&mut m.insts[extract as usize].op, phi),
            ));
            m.blocks[join].phis.push(extract);
        }
    }
    m.terminate(fast, Term::Br(join));
    m.terminate(slow, Term::Br(join));
    join
}

fn edit(m: &mut Module, p: &Plan, before: usize, allowed: usize) -> Result<Trial, &'static str> {
    let original = m.blocks[p.head].clone();
    let pre_len = m.blocks[p.pre].body.len();
    let ni = m.insts.len();
    let nb = m.blocks.len();
    let nc = m.consts.len();
    let nt = m.types.len();
    let nf = m.funcs.len();
    let strict = m.fast_fp.then(|| m.strict_fp_insts());
    let mut saved = Vec::new();
    let join = rewrite(m, p, &mut saved);
    let tree = m.dominator_tree();
    let changed = strict.is_some_and(|flags| {
        let after = m.strict_fp_insts();
        (0..ni).any(|i| {
            let inst = &m.insts[i];
            matches!(inst.op, Op::Bin(..))
                && m.types[inst.ty.0 as usize] == TypeDef::Float
                && after[i] != flags[i]
        })
    });
    if !changed && valid(m, &tree) {
        let after = m.compute_liveness_info(&tree).5;
        if after <= allowed {
            if m.whole_quad.contains(&p.head) {
                m.whole_quad.insert(join);
            }
            return Ok(Trial {
                fields: p.fields.len(),
                before,
                after,
            });
        }
    }

    m.blocks.truncate(nb);
    m.blocks[p.pre].body.truncate(pre_len);
    m.blocks[p.head] = original;
    m.insts.truncate(ni);
    for (i, op) in saved {
        m.insts[i as usize].op = op;
    }
    while m.funcs.len() > nf {
        let f = m.funcs.pop().unwrap();
        m.func_ids.remove(&f.name);
    }
    while m.consts.len() > nc {
        let k = m.consts.pop().unwrap();
        m.const_ids.remove(&k);
    }
    // All primitive types used above already exist in the matched code.
    while m.types.len() > nt {
        let ty = m.types.pop().unwrap();
        m.type_ids.remove(&ty);
    }
    Err("precision, dominance or pressure")
}

fn find(m: &Module, tree: &Tree) -> Result<Plan, &'static str> {
    let depth = m.loop_depths(tree);
    let uses = m.instruction_uses();
    let mut selected = None;
    for &head in &tree.order {
        let body = &m.blocks[head].body;
        if body.len() < 5 * MIN_FIELDS {
            continue;
        }
        let Some(pre) = preheader(m, tree, &depth, head) else {
            continue;
        };
        for first in 0..body.len().saturating_sub(5 * MIN_FIELDS - 2) {
            if let Some(p) = plan(m, pre, head, &uses, first) {
                if selected.is_some() {
                    return Err("multiple regions");
                }
                selected = Some(p);
            }
        }
    }
    let p = selected.ok_or("shape")?;
    let View {
        base, bias, handle, ..
    } = p.view;
    if !tree.order.iter().any(|&b| {
        Module::dominates(&tree.idom, b, p.pre)
            && matches!(handle,V::Inst(i) if m.blocks[b].body.contains(&i))
    }) || !defined(m, base, bias, handle)
    {
        return Err("handle availability or address provenance");
    }
    Ok(p)
}

fn transform(m: &mut Module) -> Result<Trial, &'static str> {
    if !m.pixel_stage
        || m.blocks.is_empty()
        || m.blocks.len() > 512
        || m.insts.len() > 131072
        || !m
            .blocks
            .iter()
            .any(|b| !b.phis.is_empty() && b.body.len() >= 5 * MIN_FIELDS)
        || m.mds
            .iter()
            .any(|md| matches!(md, MdDef::Value(_, V::Inst(_))))
    {
        return Err("module");
    }
    let tree = m.dominator_tree();
    let p = find(m, &tree)?;
    if !read_only(m, &tree) || !valid(m, &tree) {
        return Err("writes or dominance");
    }
    // The liveness solver runs at most 16 reverse passes. Bound the
    // number of backward edges and reject irreducible control flow.
    let mut positions = vec![usize::MAX; m.blocks.len()];
    let mut back = 0;
    for (pos, &b) in tree.order.iter().enumerate() {
        positions[b] = pos;
        for &succ in &*successors(m.blocks[b].term) {
            if positions[succ] <= pos {
                back += 1;
                if back > 12 || !Module::dominates(&tree.idom, succ, b) {
                    return Err("loop budget");
                }
            }
        }
    }
    let before = m.compute_liveness_info(&tree).5;
    // Allow the one additional threshold carried across the loop.
    edit(m, &p, before, before + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        m: Module,
        pre: usize,
        head: usize,
        latch: usize,
        exit: usize,
        handle: V,
        index: V,
        word: V,
        compare: V,
        bits: V,
        forwarded: V,
        paths: Vec<Field>,
    }

    fn fixture(n: usize) -> Fixture {
        let mut m = Module::default();
        m.pixel_stage = true;
        m.fast_fp = true;
        let [pre, head, latch, exit] = std::array::from_fn(|_| m.new_block());
        m.whole_quad.insert(head);
        let t = m.int(32);
        let f = m.float();
        let byte = m.int(8);
        let ty = m.named_struct("dx.types.Handle", vec![t]);
        let props = m.named_struct("dx.types.ResourceProperties", vec![t, t]);
        let binding = m.named_struct("dx.types.ResBind", vec![t, t, t, byte]);
        let row = m.named_struct("dx.types.CBufRet.i32", vec![t; 4]);
        let ret = m.named_struct("dx.types.ResRet.f32", vec![f, f, f, f, t]);
        let z = m.i32(0);
        let one = m.i32(1);
        let four = m.i32(4);
        let mask = m.i8(1);
        let secondary = m.undef(t);
        let class = m.i8(2);
        let space = m.i32(USER_DATA_SPACE);
        let bind = m.aggregate(binding, &[z, z, space, class]);
        let uniform = m.bool(false);
        let a = m.emit_dx_op(
            pre,
            "createHandleFromBinding",
            Attr::ReadNone,
            ty,
            217,
            &[bind, z, uniform],
        );
        let kind = m.i32(13);
        let length = m.i32(32);
        let cbv = m.aggregate(props, &[kind, length]);
        let h = m.emit_dx_op(pre, "annotateHandle", Attr::ReadNone, ty, 216, &[a, cbv]);
        let b0 = m.emit_dx_op(
            pre,
            "cbufferLoadLegacy.i32",
            Attr::ReadOnly,
            row,
            59,
            &[h, z],
        );
        let dynamic = m.extract(pre, b0, 3);
        let shifted_row = m.bin(pre, Bin::Add, one, dynamic);
        let second = m.emit_dx_op(
            pre,
            "cbufferLoadLegacy.i32",
            Attr::ReadOnly,
            row,
            59,
            &[h, shifted_row],
        );
        let slot = m.extract(pre, second, 1);
        let word = m.extract(pre, b0, 2);
        let heap = m.emit_dx_op(
            pre,
            "createHandleFromHeap",
            Attr::ReadNone,
            ty,
            218,
            &[slot, uniform, uniform],
        );
        let kind = m.i32(11);
        let desc = m.aggregate(props, &[kind, z]);
        let handle = m.emit_dx_op(
            pre,
            "annotateHandle",
            Attr::ReadNone,
            ty,
            216,
            &[heap, desc],
        );
        m.terminate(pre, Term::Br(head));
        let counter = m.phi(head, t);
        let from = m.bin(head, Bin::Mul, counter, four);
        let raw = m.emit_dx_op(
            head,
            "rawBufferLoad.f32",
            Attr::ReadOnly,
            ret,
            139,
            &[handle, from, secondary, mask, four],
        );
        let x = m.extract(head, raw, 0);
        let index = m.cast(head, Cast::Bitcast, x, t);
        let stride = m.i32((n as u32 + 2) * 4);
        let base = m.bin(head, Bin::Mul, index, stride);
        let initial = m.bin(head, Bin::Add, base, four);
        let shift = m.i32(14);
        let shifted = m.bin(head, Bin::LShr, word, shift);
        let mask_bias = m.i32(MAX_SHIFT);
        let bias = m.bin(head, Bin::And, shifted, mask_bias);
        let limit = m.i32(LIMIT);
        let cap = m.bin(head, Bin::Sub, limit, bias);
        let mut paths = Vec::new();
        let mut bits = None;
        for i in 0..n {
            let off = m.i32((i as u32 + 1) * 4);
            let addr = if i == 0 {
                initial
            } else {
                m.bin(head, Bin::Add, base, off)
            };
            let clamped = m.emit_dx_op(head, "binary.i32", Attr::ReadNone, t, 40, &[addr, cap]);
            let at = m.bin(head, Bin::Add, clamped, bias);
            let load = m.emit_dx_op(
                head,
                "rawBufferLoad.f32",
                Attr::ReadOnly,
                ret,
                139,
                &[handle, at, secondary, mask, four],
            );
            let val = m.extract(head, load, 0);
            paths.push([addr, clamped, at, load, val].map(|v| id(v).unwrap()));
            if i == 6 {
                bits = Some(m.cast(head, Cast::Bitcast, val, t));
            }
        }
        let bits = bits.unwrap();
        let mut total = bits;
        for &[_, _, _, _, e] in &paths {
            let y = m.cast(head, Cast::Bitcast, V::Inst(e), t);
            total = m.bin(head, Bin::Xor, total, y);
        }
        m.terminate(head, Term::Br(latch));
        let forwarded = m.phi(latch, t);
        m.set_phi(forwarded, vec![(total, head)]);
        let other = m.cmp(latch, pred::IUGE, forwarded, limit);
        let next = m.bin(latch, Bin::Add, counter, one);
        let watchdog = m.i32(128);
        let compare = m.cmp(latch, pred::IUGE, next, watchdog);
        let stop = m.bin(latch, Bin::Or, other, compare);
        m.terminate(latch, Term::CondBr(stop, exit, head));
        m.set_phi(counter, vec![(z, pre), (next, latch)]);
        m.terminate(exit, Term::Ret);
        Fixture {
            m,
            pre,
            head,
            latch,
            exit,
            handle,
            index,
            word,
            compare,
            bits,
            forwarded,
            paths,
        }
    }

    #[test]
    fn complete_chunks_exact_tail_and_original_scalar_fallback() {
        for n in [MIN_FIELDS, 17, 18, 19, MAX_FIELDS] {
            let Fixture {
                mut m,
                pre,
                head,
                latch,
                handle,
                bits,
                forwarded,
                paths,
                ..
            } = fixture(n);
            let trial = transform(&mut m).unwrap();
            assert_eq!(trial.fields, n);
            assert!(trial.after <= trial.before + 1);
            let Some(Term::CondBr(_, fast, slow)) = m.term(head) else {
                panic!()
            };
            let Some(Term::Br(join)) = m.term(fast) else {
                panic!()
            };
            assert!(matches!(m.term(slow),Some(Term::Br(b)) if b==join));
            assert!(matches!(m.term(join),Some(Term::Br(b)) if b==latch));
            assert!(m.whole_quad.contains(&join) && !m.whole_quad.contains(&fast));
            assert_eq!(m.blocks[join].body[0], id(bits).unwrap());
            assert!(matches!(m.op_of(forwarded),Some(Op::Phi(v)) if v[0].1==join));
            assert_eq!(m.blocks[pre].body.iter().filter(|&&i|matches!(m.call_args(V::Inst(i),"dx.op.getDimensions"),Some([_,h,_]) if *h==handle)).count(),1);
            let loads = |b: usize| {
                m.blocks[b]
                    .body
                    .iter()
                    .copied()
                    .filter(|&i| m.raw_srv_load(i).is_some())
                    .collect::<Vec<_>>()
            };
            let vectors = loads(fast);
            assert_eq!(vectors.len(), n.div_ceil(4));
            assert_eq!(loads(slow), paths.iter().map(|p| p[3]).collect::<Vec<_>>());
            for (lane, path) in paths.iter().enumerate() {
                let v = vectors[lane / 4];
                let (_, args, _) = m.raw_srv_load(v).unwrap();
                let width = 4.min(n - lane / 4 * 4);
                assert_eq!(args[1], handle);
                assert_eq!(m.int_k(args[4]), Some((8, (1u64 << width) - 1)));
                assert_eq!(literal(&m, args[5]), Some(4));
                let Some(Op::Phi(edges)) = m.op_of(V::Inst(path[4])) else {
                    panic!()
                };
                assert_eq!((edges[0].1, edges[1].1), (fast, slow));
                assert!(
                    matches!(m.op_of(edges[0].0),Some(&Op::Extract(V::Inst(x),k)) if x==v && k==lane as u32%4)
                );
                assert!(
                    matches!(m.op_of(edges[1].0),Some(&Op::Extract(V::Inst(x),0)) if x==path[3])
                );
            }
        }
    }

    // Interpret the emitted predicate and actual scalar/vector byte
    // addresses. The oracle computes admissibility in unbounded-width
    // arithmetic, then checks each lane against its original scalar.
    #[test]
    fn per_lane_wrap_short_view_clamp_and_shift_boundaries() {
        let Fixture {
            mut m,
            head,
            index,
            word,
            paths,
            ..
        } = fixture(19);
        transform(&mut m).unwrap();
        let Some(Term::CondBr(ok, fast, _)) = m.term(head) else {
            panic!()
        };
        let loads: Vec<_> = m.blocks[fast]
            .body
            .iter()
            .filter_map(|&i| m.raw_srv_load(i).map(|(_, a, _)| a[2]))
            .collect();
        fn eval(m: &Module, v: V, idx: (V, u32), root: (V, u32), size: u32) -> u32 {
            if v == idx.0 {
                return idx.1;
            }
            if v == root.0 {
                return root.1;
            }
            if let Some(k) = literal(m, v) {
                return k;
            }
            let run = |x| eval(m, x, idx, root, size);
            match m.op_of(v).unwrap() {
                Op::Extract(call, 0) if m.call_args(*call, "dx.op.getDimensions").is_some() => size,
                &Op::Cmp(pred::IULT, a, b) => u32::from(run(a) < run(b)),
                &Op::Bin(op, a, b) => match op {
                    Bin::Add => run(a).wrapping_add(run(b)),
                    Bin::Sub => run(a).wrapping_sub(run(b)),
                    Bin::Mul => run(a).wrapping_mul(run(b)),
                    Bin::LShr => run(a) >> run(b),
                    Bin::And => run(a) & run(b),
                    _ => panic!(),
                },
                Op::Call(_, args) => match literal(m, args[0]).unwrap() {
                    39 => run(args[1]).max(run(args[2])),
                    40 => run(args[1]).min(run(args[2])),
                    _ => panic!(),
                },
                _ => panic!(),
            }
        }
        // 21 is odd. Its inverse modulo 2^32 generates an index for
        // any four-byte-aligned result, including wrapped products.
        let inverse = (0..5).fold(1u32, |v, _| {
            v.wrapping_mul(2u32.wrapping_sub(21u32.wrapping_mul(v)))
        });
        for base in [
            0u32,
            4,
            84,
            LIMIT - 92,
            LIMIT - 88,
            LIMIT - 84,
            LIMIT,
            u32::MAX - 3,
        ] {
            let idx = (base / 4).wrapping_mul(inverse);
            assert_eq!(idx.wrapping_mul(84), base);
            for size in [
                0,
                4,
                80,
                88,
                91,
                92,
                96,
                175,
                176,
                LIMIT,
                LIMIT + 4,
                u32::MAX,
            ] {
                for bias in [0, 4, 8, 12] {
                    let run = |v| eval(&m, v, (index, idx), (word, bias << 14), size);
                    let wide = run(ok) != 0;
                    assert_eq!(wide, u64::from(base) + 92 <= u64::from(size.min(LIMIT + 4)));
                    for (i, path) in paths.iter().enumerate() {
                        let offset = 4 * (i as u32 + 1);
                        let old = base.wrapping_add(offset).min(LIMIT - bias) + bias;
                        assert_eq!(run(V::Inst(path[2])), old);
                        if wide {
                            let at = run(loads[i / 4]) + 4 * (i as u32 % 4);
                            assert_eq!(at, old);
                            assert!(at + 4 <= size && at <= LIMIT && at % 4 == 0);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn reject_interleaved_wave_discard_and_remote_write() {
        for mode in 0..3 {
            let Fixture {
                mut m,
                head,
                exit,
                paths,
                ..
            } = fixture(19);
            let t = m.int(32);
            let v = m.void();
            let z = m.i32(0);
            let no = m.bool(false);
            if mode == 2 {
                m.emit_dx_op(exit, "rawBufferStore.i32", Attr::NoUnwind, v, 140, &[z]);
            } else {
                if mode == 0 {
                    m.emit_dx_op(head, "waveGetLaneIndex", Attr::ReadOnly, t, 111, &[]);
                } else {
                    m.emit_dx_op(head, "discard", Attr::NoUnwind, v, 82, &[no]);
                }
                let body = &mut m.blocks[head].body;
                let i = body.pop().unwrap();
                let pos = body.iter().position(|&x| x == paths[8][0]).unwrap();
                body.insert(pos, i);
            }
            let old = m.blocks[head].body.clone();
            assert!(transform(&mut m).is_err());
            assert_eq!(m.blocks[head].body, old);
        }
    }

    #[test]
    fn reject_bad_watchdog_conditional_preheader_and_loop_internal_handle() {
        for mode in 0..4 {
            let Fixture {
                mut m,
                head,
                pre,
                latch,
                exit,
                handle,
                compare,
                ..
            } = fixture(19);
            match mode {
                0 => {
                    let too_many = m.i32(129);
                    let Op::Cmp(_, _, n) = &mut m.insts[id(compare).unwrap() as usize].op else {
                        panic!()
                    };
                    *n = too_many;
                }
                1 => {
                    let c = m.bool(true);
                    m.terminate(pre, Term::CondBr(c, head, exit));
                }
                2 => {
                    let h = id(handle).unwrap();
                    m.blocks[pre].body.retain(|&x| x != h);
                    m.blocks[head].body.insert(0, h);
                }
                _ => m.terminate(latch, Term::CondBr(compare, head, exit)),
            }
            assert!(transform(&mut m).is_err());
        }
    }

    #[test]
    fn reject_nonuniform_descriptor_status_partial_chain_or_undef_source() {
        for mode in 0..6 {
            let Fixture {
                mut m,
                handle,
                paths,
                head,
                index,
                ..
            } = fixture(19);
            let p = paths[9];
            match mode {
                0 => {
                    let source = m.call_args(handle, "dx.op.annotateHandle").unwrap()[1];
                    let yes = m.bool(true);
                    let Op::Call(_, args) = &mut m.insts[id(source).unwrap() as usize].op else {
                        panic!()
                    };
                    args[3] = yes;
                }
                1 => {
                    m.extract(head, V::Inst(p[3]), 4);
                }
                2 => {
                    let bad = m.i32(52);
                    let Op::Bin(_, _, delta) = &mut m.insts[p[0] as usize].op else {
                        panic!()
                    };
                    *delta = bad;
                }
                3 => {
                    let f = m.float();
                    let undef = m.undef(f);
                    m.insts[id(index).unwrap() as usize].op = Op::Cast(Cast::Bitcast, undef);
                }
                4 | 5 => {
                    let bad = if mode == 4 { m.i8(3) } else { m.i32(0) };
                    let Op::Call(_, args) = &mut m.insts[p[3] as usize].op else {
                        panic!()
                    };
                    args[if mode == 4 { 4 } else { 3 }] = bad;
                }
                _ => unreachable!(),
            }
            assert!(transform(&mut m).is_err());
        }
    }

    #[test]
    fn pressure_refusal_restores_cfg_ssa_and_declaration_tables() {
        let mut m = fixture(19).m;
        let tree = m.dominator_tree();
        let plan = find(&m, &tree).unwrap();
        let snapshot = |m: &Module| {
            (
                format!("{:?}{:?}{:?}{:?}", m.blocks, m.insts, m.types, m.consts),
                m.funcs.len(),
                m.type_ids.clone(),
                m.const_ids.clone(),
                m.func_ids.clone(),
            )
        };
        let old = snapshot(&m);
        let before = m.compute_liveness_info(&tree).5;
        assert!(edit(&mut m, &plan, before, 0).is_err());
        assert_eq!(snapshot(&m), old);
        transform(&mut m).unwrap();
    }
}
