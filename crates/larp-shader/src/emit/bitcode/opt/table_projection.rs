//! Late, optional projection of repeated immutable t252 DWORDs into b0.
//!
//! A caller explicitly requests a sibling of an ordinary mesh program and
//! supplies that program's exact dense+indexed layout and stage cost. A
//! result appends words at words.len() + ordinal. It does *not* change
//! any existing table, indexed view or shifted address. Keep the ordinary
//! program selectable until all projected values have been resolved.
//!
//! Given a final CPU mirror at aligned byte p, placed in the bound t252
//! scratch view, b0 holds p*8. For p*8 < 2^28 and a present entry k < 16384,
//! ((p*8 >> 5) << 2) + 4*k is exactly p + 4*k. Supply that entire final
//! word, including nulls, packed shifts, inline addresses and twin choices.
//! The caller must reject absent/short/mixed placements and stale mirrors.

use super::{
    Attr, Bin, Const, FxHashMap, FxHashSet, Inst, MdDef, Module, Op, ROOT_CBV_SPACE, SLOT_TABLES,
    Term, Tree, USER_DATA_SPACE, V, for_each_operand, successors,
};
use crate::emit::{
    UserData,
    shader::{INDEXED_KEEP_BUNDLE, Shader, USER_INDEXED_SRV, USER_ZERO},
    stage_root_cap,
};
use crate::{HwStage, RootType};

#[cfg(test)]
mod tests;
pub(in crate::emit) mod fed;

const MAX_READS: usize = 128;
const MAX_WORDS: usize = 6;
const MIN_SITES: usize = 8;
const MIN_REPEATS: usize = 3;
const LIST_MOST: u32 = 16384;

type Key = (u8, u32);

fn literal(m: &Module, v: V) -> Option<u32> {
    let (32, n) = m.int_k(v)? else { return None };
    u32::try_from(n).ok()
}

fn inst(v: V) -> Option<u32> {
    let V::Inst(i) = v else { return None };
    Some(i)
}

// The existing HostShader::indexed_srv_inputs check is still required on
// the unmodified sibling. Do not include appended words in that suffix.
fn layout(words: &[UserData]) -> Option<u32> {
    let mut zero = None;
    let mut slots = FxHashSet::default();
    let mut indexed = None;
    for (i, w) in words.iter().enumerate() {
        if w.index != i as u32 {
            return None;
        }
        if w.root == RootType::Other(USER_INDEXED_SRV) {
            let kept = w.dword & INDEXED_KEEP_BUNDLE;
            let reg = u8::try_from(w.dword ^ kept).ok()?;
            if indexed.is_some_and(|(k, last)| kept != k || reg <= last) {
                return None;
            }
            indexed = Some((kept, reg));
        } else if indexed.is_some() {
            return None;
        } else if w.root == RootType::Other(USER_ZERO) {
            if w.slot != 0 || w.dword != 0 || zero.replace(w.index).is_some() {
                return None;
            }
        } else if w.root == RootType::Table && (w.dword != 0 || !slots.insert(w.slot)) {
            return None;
        }
    }
    indexed?;
    zero
}

struct Uses {
    counts: Vec<usize>,
    parts: FxHashMap<u32, Vec<u32>>,
}

impl Uses {
    fn gather(m: &Module, tree: &Tree) -> Option<Self> {
        let mut counts = vec![0; m.insts.len()];
        let mut parts: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        let mut note = |v| {
            if let V::Inst(i) = v {
                counts[i as usize] += 1;
            }
        };
        for &b in &tree.order {
            let block = &m.blocks[b];
            for &id in block.phis.iter().chain(&block.body) {
                let op = &m.insts[id as usize].op;
                if let Op::Extract(V::Inst(i), _) = *op {
                    let fields = parts.entry(i).or_default();
                    if fields.len() >= 16 {
                        return None;
                    }
                    fields.push(id);
                }
                for_each_operand(op, &mut note);
            }
            if let Term::CondBr(c, _, _) = block.term? {
                note(c);
            }
        }
        for md in &m.mds {
            if let MdDef::Value(_, v) = md {
                note(*v);
            }
        }
        Some(Self { counts, parts })
    }

    fn fields(&self, id: u32) -> Option<&[u32]> {
        let fields = self.parts.get(&id)?;
        (fields.len() == self.counts[id as usize]).then_some(fields)
    }
}

// Only singleton, directly bound and uniformly addressed resources. A
// second binding, a wider range covering the register, or an unaccounted
// handle use rules out the entire stage.
fn binding(
    s: &Shader,
    tree: &Tree,
    uses: &Uses,
    target: (u32, u32, u32),
    props: (u32, u32),
) -> Option<u32> {
    binding_in(s, tree, uses, target, props, Some(s.entry))
}

// Some pixel SRVs are created lazily, wholly inside a material branch.
// Demand the same definition block for both the raw and annotated handle.
fn binding_in(
    s: &Shader,
    tree: &Tree,
    uses: &Uses,
    target: (u32, u32, u32),
    props: (u32, u32),
    mut block: Option<usize>,
) -> Option<u32> {
    let m = &s.m;
    let (reg, space, class) = target;
    let mut bound = None;
    let mut handle = None;
    for &b in &tree.order {
        for &id in &m.blocks[b].body {
            let value = V::Inst(id);
            if let Some(args) = m.call_args(value, "dx.op.createHandleFromBinding") {
                let &[code, V::Const(c), index, uniform] = args else {
                    return None;
                };
                let Const::Aggregate(fields) = &m.consts[c as usize].1 else {
                    return None;
                };
                let &[lo, hi, sp, kind] = fields.as_slice() else {
                    return None;
                };
                if literal(m, V::Const(sp))? != space
                    || m.int_k(V::Const(kind))? != (8, u64::from(class))
                {
                    continue;
                }
                let (lo, hi) = (literal(m, V::Const(lo))?, literal(m, V::Const(hi))?);
                if lo > reg || hi < reg {
                    continue;
                }
                if block.replace(b).is_some_and(|old| old != b)
                    || lo != reg
                    || hi != reg
                    || literal(m, code)? != 217
                    || literal(m, index)? != reg
                    || m.int_k(uniform)? != (1, 0)
                    || uses.counts[id as usize] != 1
                    || bound.replace(value).is_some()
                {
                    return None;
                }
            }
            if let Some(&[code, source, V::Const(c)]) = m.call_args(value, "dx.op.annotateHandle")
                && Some(source) == bound
            {
                let Const::Aggregate(fields) = &m.consts[c as usize].1 else {
                    return None;
                };
                let &[a, z] = fields.as_slice() else {
                    return None;
                };
                if block != Some(b)
                    || literal(m, code)? != 216
                    || (literal(m, V::Const(a))?, literal(m, V::Const(z))?) != props
                    || m.consts[c as usize].0 != s.t.props
                    || handle.replace(id).is_some()
                {
                    return None;
                }
            }
        }
    }
    handle
}

struct Inputs {
    cb: u32,
    zero: V,
    opcode: V,
    func: u32,
    sources: FxHashMap<u32, u8>,
}

// Only the single direct USER_ZERO load and the canonical dynamic rows.
// Check even non-table consumers before changing the physical b0 width.
fn inputs(s: &Shader, uses: &Uses, cb: u32, words: &[UserData], zero_index: u32) -> Option<Inputs> {
    let m = &s.m;
    let mut sources = FxHashMap::default();
    let mut zero = None;
    let mut count = 0;
    let mut call = None;
    for &id in &m.blocks[s.entry].body {
        let Op::Call(f, args) = &m.insts[id as usize].op else {
            continue;
        };
        let &[code, h, row] = args.as_slice() else {
            continue;
        };
        if h != V::Inst(cb) {
            continue;
        }
        let func = &m.funcs[*f as usize];
        if func.name != "dx.op.cbufferLoadLegacy.i32"
            || func.attr != Some(Attr::ReadOnly)
            || literal(m, code)? != 59
            || m.insts[id as usize].ty != s.t.cbuf_ret
            || call
                .replace((*f, code))
                .is_some_and(|old| old != (*f, code))
        {
            return None;
        }
        count += 1;
        let direct = literal(m, row);
        let r = if let Some(r) = direct {
            r
        } else if row == zero? {
            0
        } else {
            let &Op::Bin(Bin::Add, k, z) = m.op_of(row)? else {
                return None;
            };
            if z != zero? {
                return None;
            }
            literal(m, k)?
        };
        for &ex in uses.fields(id)? {
            let Op::Extract(_, lane @ 0..=3) = m.insts[ex as usize].op else {
                return None;
            };
            let index = r.checked_mul(4)?.checked_add(lane)?;
            let word = words.get(index as usize)?;
            if m.insts[ex as usize].ty != s.t.i32 {
                return None;
            }
            if direct.is_some() {
                if index != zero_index || zero.replace(V::Inst(ex)).is_some() {
                    return None;
                }
            } else if word.root == RootType::Table {
                sources.insert(ex, word.slot);
            }
        }
    }
    if count != uses.counts[cb as usize] {
        return None;
    }
    let (func, opcode) = call?;
    Some(Inputs {
        cb,
        zero: zero?,
        opcode,
        func,
        sources,
    })
}

struct Site {
    raw: u32,
    scalar: u32,
    // From the load towards the base. A shared suffix remains in place.
    helpers: Vec<u32>,
    key: Key,
}

fn address(m: &Module, inputs: &Inputs, mut at: V) -> Option<(Key, Vec<u32>)> {
    let mut helpers = Vec::with_capacity(3);
    let mut delta = 0;
    if let Some(&Op::Bin(Bin::Add, base, k)) = m.op_of(at) {
        delta = literal(m, k)?;
        if delta == 0 || delta % 4 != 0 || delta >= LIST_MOST * 4 {
            return None;
        }
        helpers.push(inst(at)?);
        at = base;
    }
    let &Op::Bin(Bin::Shl, shr, two) = m.op_of(at)? else {
        return None;
    };
    let &Op::Bin(Bin::LShr, src, five) = m.op_of(shr)? else {
        return None;
    };
    if literal(m, two)? != 2 || literal(m, five)? != 5 {
        return None;
    }
    helpers.extend([inst(at)?, inst(shr)?]);
    let slot = *inputs.sources.get(&inst(src)?)?;
    Some(((slot, delta / 4), helpers))
}

fn sites(s: &Shader, tree: &Tree, uses: &Uses, inputs: &Inputs, table: u32) -> Option<Vec<Site>> {
    let m = &s.m;
    let mut sites = Vec::new();
    let mut total = 0;
    let mut counts = 0;
    for &b in &tree.order {
        let body = &m.blocks[b].body;
        for (pos, &raw) in body.iter().enumerate() {
            if m.call_args(V::Inst(raw), "dx.op.setMeshOutputCounts")
                .is_some()
            {
                counts += 1;
            }
            let Some((f, args, _)) = m.raw_srv_load(raw) else {
                continue;
            };
            let &[code, h, at, unused, mask, align] = args else {
                return None;
            };
            if h != V::Inst(table) {
                continue;
            }
            total += 1;
            let func = &m.funcs[f as usize];
            if total > MAX_READS
                || !m.is_host_table_read(raw)
                || func.attr != Some(Attr::ReadOnly)
                || func.name != "dx.op.rawBufferLoad.i32"
                || literal(m, code)? != 139
                || !m.undef_value(unused)
                || m.type_of(unused) != s.t.i32
                || literal(m, align)? != 4
            {
                return None;
            }
            // Also prove wide addresses. Do not mix fixed and computed
            // addressing, do not replace a vector or a status consumer.
            let (key, helpers) = address(m, inputs, at)?;
            let (8, mask @ (1 | 3 | 7 | 15)) = m.int_k(mask)? else {
                return None;
            };
            let fields = uses.fields(raw)?;
            if key.1 + mask.count_ones() > LIST_MOST || fields.iter().any(|&id| {
                !matches!(m.insts[id as usize].op, Op::Extract(_, n) if n < mask.count_ones())
            }) {
                return None;
            }
            if mask == 1 {
                let &[scalar] = fields else { return None };
                if body.get(pos + 1) != Some(&scalar)
                    || m.insts[scalar as usize].ty != s.t.i32
                    || uses.counts[scalar as usize] == 0
                {
                    return None;
                }
                sites.push(Site {
                    raw,
                    scalar,
                    helpers,
                    key,
                });
            }
        }
    }
    (counts == 1 && total == uses.counts[table as usize]).then_some(sites)
}

#[derive(Default)]
struct Changes {
    dead: FxHashSet<u32>,
    // Load -> (single consumer, physical projected index).
    rewritten: FxHashMap<u32, (u32, u32)>,
}

fn changes(sites: &[Site], keys: &[Key], first: u32, uses: &Uses) -> Option<Changes> {
    let mut edit = Changes::default();
    let mut counts = uses.counts.clone();
    for site in sites {
        let Some(i) = keys.iter().position(|&key| key == site.key) else {
            continue;
        };
        edit.rewritten
            .insert(site.raw, (site.scalar, first + i as u32));
        for &id in &site.helpers {
            counts[id as usize] -= 1;
            if counts[id as usize] != 0 {
                break;
            }
            edit.dead.insert(id);
        }
    }
    // Each site gains one dynamic USER_ZERO offset and loses one raw
    // access in exchange for a b0 load. Demand a net instruction saving.
    (edit.rewritten.len() >= MIN_SITES && edit.dead.len() > edit.rewritten.len()).then_some(edit)
}

struct Pressure {
    peak: usize,
    tails: Vec<usize>,
}

// Include each used tuple component, omit handles, and take phi operands
// on incoming edges. Unlike the scalar-only rematerializer, account for
// the addresses of tuple-returning reads and the new local offset. No IR
// edits or constant interning until the entire trial has passed.
fn pressure(s: &Shader, tree: &Tree, uses: &Uses, zero: V, edit: &Changes) -> Option<Pressure> {
    let m = &s.m;
    let mut incoming = vec![Vec::new(); m.blocks.len()];
    let mut tails = Vec::new();
    for &b in &tree.order {
        for &id in &m.blocks[b].phis {
            let Op::Phi(args) = &m.insts[id as usize].op else {
                return None;
            };
            for &(v, from) in args {
                incoming[from].push(v);
            }
        }
        if successors(m.blocks[b].term)
            .iter()
            .any(|&t| Module::dominates(&tree.idom, t, b))
        {
            tails.push(b);
        }
    }
    let add = |live: &mut FxHashSet<u32>, v| {
        if let V::Inst(id) = v {
            if let Some(parts) = uses.parts.get(&id) {
                live.extend(parts.iter().copied());
            } else if m.insts[id as usize].ty != s.t.handle {
                live.insert(id);
            }
        }
    };
    let mut before = vec![FxHashSet::default(); m.blocks.len()];
    let mut after = vec![0; m.blocks.len()];
    let mut live = FxHashSet::default();
    for _ in 0..16 {
        let mut peak = 0;
        let mut changed = false;
        for &b in tree.order.iter().rev() {
            let block = &m.blocks[b];
            live.clear();
            for &to in successors(block.term).iter() {
                live.extend(before[to].iter().copied());
            }
            for &v in &incoming[b] {
                add(&mut live, v);
            }
            after[b] = live.len();
            peak = peak.max(live.len());
            if let Term::CondBr(c, _, _) = block.term? {
                add(&mut live, c);
            }
            for &id in block.body.iter().rev().chain(block.phis.iter().rev()) {
                if edit.dead.contains(&id) {
                    continue;
                }
                peak = peak.max(live.len());
                live.remove(&id);
                if let Some(parts) = uses.parts.get(&id) {
                    for part in parts {
                        live.remove(part);
                    }
                }
                if edit.rewritten.contains_key(&id) {
                    peak = peak.max(live.len() + 1);
                    add(&mut live, zero);
                } else {
                    let op = &m.insts[id as usize].op;
                    if !matches!(op, Op::Phi(_)) {
                        for_each_operand(op, |v| add(&mut live, v));
                    }
                }
            }
            if peak > 512 {
                return None;
            }
            if live != before[b] {
                std::mem::swap(&mut before[b], &mut live);
                changed = true;
            }
        }
        if !changed && before[0].is_empty() {
            return Some(Pressure {
                peak,
                tails: tails.iter().map(|&b| after[b]).collect(),
            });
        }
    }
    None
}

fn apply(s: &mut Shader, tree: &Tree, inputs: &Inputs, count: u32, edit: Changes) {
    let m = &mut s.m;
    s.user_data += count;
    let fields = [m.i32(13), m.i32(s.user_data.next_multiple_of(4) * 4)];
    let props = m.aggregate(s.t.props, &fields);
    // Never replace an interned (kind, size) globally. A root CBV could
    // have the same size as the original b0.
    let Op::Call(_, args) = &mut m.insts[inputs.cb as usize].op else {
        unreachable!()
    };
    args[2] = props;
    for &b in &tree.order {
        if !m.blocks[b]
            .body
            .iter()
            .any(|id| edit.dead.contains(id) || edit.rewritten.contains_key(id))
        {
            continue;
        }
        let body = std::mem::take(&mut m.blocks[b].body);
        m.blocks[b].body.reserve(body.len());
        for id in body {
            if edit.dead.contains(&id) {
                continue;
            }
            if let Some(&(scalar, index)) = edit.rewritten.get(&id) {
                let row = m.i32(index / 4);
                let at = m.bin(b, Bin::Add, row, inputs.zero);
                m.insts[id as usize] = Inst {
                    ty: s.t.cbuf_ret,
                    op: Op::Call(inputs.func, vec![inputs.opcode, V::Inst(inputs.cb), at]),
                };
                m.insts[scalar as usize].op = Op::Extract(V::Inst(id), index % 4);
            }
            m.blocks[b].body.push(id);
        }
    }
}

/// Call after mesh_shared_prefix and before resource metadata. On success,
/// recompute ud_size from s.user_data. The returned keys are in physical
/// order, not the order in which loads happen to execute. No TLS or cache
/// decision is made here. Failure leaves even the constant pool unchanged.
pub(in crate::emit) fn project(
    s: &mut Shader,
    words: &[UserData],
    root_dwords: u32,
) -> Option<Vec<Key>> {
    let m = &s.m;
    let cap = stage_root_cap(HwStage::Ms);
    let width = s.user_data.checked_next_multiple_of(4)?;
    if s.mesh.is_none()
        || s.pixel
        || s.geometry.is_some()
        || s.entry != 0
        || s.user_data as usize != words.len()
        || width >= root_dwords
        || root_dwords > cap
        || s.root_srvs.iter().filter(|r| r.0 == SLOT_TABLES).count() != 1
        || m.blocks.is_empty()
        || m.blocks.len() > 768
        || m.insts.len() > 131_072
        || m.blocks
            .iter()
            .map(|b| b.phis.len() + b.body.len())
            .sum::<usize>()
            > 32_768
    {
        return None;
    }
    let zero = layout(words)?;
    let tree = m.dominator_tree();
    let uses = Uses::gather(m, &tree)?;
    let cb = binding(s, &tree, &uses, (0, USER_DATA_SPACE, 2), (13, width * 4))?;
    let table = binding(
        s,
        &tree,
        &uses,
        (u32::from(SLOT_TABLES), ROOT_CBV_SPACE, 0),
        (11, 0),
    )?;
    let inputs = inputs(s, &uses, cb, words, zero)?;
    let sites = sites(s, &tree, &uses, &inputs, table)?;
    let mut freq = FxHashMap::<Key, usize>::default();
    for site in &sites {
        *freq.entry(site.key).or_default() += 1;
    }
    let mut keys: Vec<Key> = freq
        .keys()
        .filter(|&k| freq[k] >= MIN_REPEATS)
        .copied()
        .collect();
    keys.sort_unstable_by_key(|&k| (std::cmp::Reverse(freq[&k]), k));
    keys.truncate(MAX_WORDS);
    if keys.is_empty() {
        return None;
    }
    let baseline = pressure(s, &tree, &uses, inputs.zero, &Changes::default())?;
    while !keys.is_empty() {
        let count = keys.len() as u32;
        let cost = root_dwords - width + (s.user_data + count).next_multiple_of(4);
        if cost <= cap
            && let Some(edit) = changes(&sites, &keys, s.user_data, &uses)
        {
            let trial = pressure(s, &tree, &uses, inputs.zero, &edit)?;
            if trial.peak <= baseline.peak
                && trial
                    .tails
                    .iter()
                    .zip(&baseline.tails)
                    .all(|(n, old)| n <= old)
            {
                apply(s, &tree, &inputs, count, edit);
                return Some(keys);
            }
        }
        keys.pop();
    }
    None
}
