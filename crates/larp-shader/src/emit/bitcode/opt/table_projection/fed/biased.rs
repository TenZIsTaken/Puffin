//! Project a promoted raw read onto a full, already biased byte address.
//! The host must prove the original placement and publish its aligned
//! page-relative byte address PLUS the actual packed bias in each suffix
//! word. Keep the old packed word intact for the other (e.g. table) users.
//!
//! Verify the complete address graph before editing it. Keep each literal
//! displacement at its original add, including the original operand order.
//! A zero displacement consumes the new field directly. Do not rewrite a
//! shared address outside the selected reads or move a single raw access.

use super::super::{MdDef, Tree};
use super::{
    Attr, Bin, FxHashMap, FxHashSet, Op, Plan, Request, Shader, V, field, literal, update_metadata,
    within,
};
use std::collections::BTreeMap;

const MAX_SITES: usize = 128;
const MAX_ROWS: usize = 32;

#[derive(PartialEq, Eq, Clone, Copy)]
enum Operand {
    Left,
    Right,
    Direct,
}

#[derive(PartialEq, Eq, Clone, Copy)]
struct Sink {
    word: usize,
    bias: u32,
    operand: Operand,
}

struct Job {
    before: usize,
    row: usize,
    lanes: u8,
}

struct Placement {
    order: Vec<usize>,
    jobs: Vec<Vec<Job>>,
    // Address-add or load instruction to substitute, plus its producer.
    edits: FxHashMap<u32, (Sink, usize)>,
    erase: FxHashSet<u32>,
}

fn id(v: V) -> Option<u32> {
    if let V::Inst(i) = v { Some(i) } else { None }
}

// Reconfirm each address and prove all old helpers to be erased private.
// The packed extract itself is never erased. Reject unknown sharing even
// if one of the extra users is metadata or the condition of a branch.
fn addresses(s: &Shader, r: &Request, p: &Plan) -> Option<(FxHashMap<u32, Sink>, FxHashSet<u32>)> {
    if p.sites.is_empty()
        || p.sites.len() > MAX_SITES
        || s.m.insts.len() > 131072
        || s.m.blocks.len() > 2048
        || r.regs.is_empty()
        || r.regs.len() > 16
        || r.suffix % 4 != 0
        || r.suffix > 64 - r.regs.len() as u32
        || field(s, p.cb, r.zero, None)? != p.zero
    {
        return None;
    }
    let m = &s.m;
    let packed = V::Inst(field(s, p.cb, r.shifts, Some(V::Inst(p.zero)))?);
    let mut uses = m.instruction_uses();
    for md in &m.mds {
        if let MdDef::Value(_, V::Inst(i)) = md {
            uses[*i as usize] += 1;
        }
    }
    let mut taken = FxHashMap::<u32, u32>::default();
    let mut erase = FxHashSet::default();
    let mut sinks = FxHashMap::<u32, Sink>::default();
    let mut ranks = 0u32;
    for (&site, &word) in &p.sites {
        let &(reg, size) = r.regs.get(word)?;
        ranks |= 1 << word;
        let &[_, handle, address, _, mask, _] =
            m.call_args(V::Inst(site), "dx.op.rawBufferLoad.f32")?
        else {
            return None;
        };
        if !p.remove.contains(&id(handle)?) {
            return None;
        }
        within(m, address, packed, reg, size, mask)?;
        let (at, bias, operand) = match m.op_of(address)? {
            &Op::Bin(Bin::Add, k, v) if literal(m, k).is_some() => {
                (id(address)?, id(v)?, Operand::Right)
            }
            &Op::Bin(Bin::Add, v, k) if literal(m, k).is_some() => {
                (id(address)?, id(v)?, Operand::Left)
            }
            &Op::Bin(Bin::Shl | Bin::And, _, _) => (site, id(address)?, Operand::Direct),
            _ => return None,
        };
        let sink = Sink {
            word,
            bias,
            operand,
        };
        // A shared literal add is legal only with identical interpretation
        // and if every one of its uses is a selected raw load.
        if operand != Operand::Direct {
            *taken.entry(at).or_default() += 1;
        }
        if let Some(old) = sinks.insert(at, sink) {
            if old != sink {
                return None;
            }
            continue;
        }
        *taken.entry(bias).or_default() += 1;
        if erase.insert(bias) {
            let &Op::Bin(_, a, _) = m.op_of(V::Inst(bias))? else {
                return None;
            };
            if a != packed {
                // within() already proved the exact shift and mask. The
                // only legal intermediate here is one binary op on packed.
                let helper = id(a)?;
                let &Op::Bin(Bin::LShr | Bin::And, v, _) = m.op_of(a)? else {
                    return None;
                };
                if v != packed {
                    return None;
                }
                erase.insert(helper);
                *taken.entry(helper).or_default() += 1;
            }
        }
    }
    if ranks != (1u32 << r.regs.len()) - 1
        || taken.iter().any(|(&v, &n)| uses[v as usize] != n)
        || sinks
            .keys()
            .any(|k| erase.contains(k) || p.remove.contains(k))
    {
        return None;
    }
    Some((sinks, erase))
}

// A single unconditional fetch of every offset can carry many scalar
// values through unrelated material loops. Group consumers by suffix
// field and runs of non-loop blocks in reverse postorder. Lift uses in a
// natural loop to its outer preheader. Place each group at its nearest
// common dominator. No instruction is inserted in a natural loop.
fn place(s: &Shader, r: &Request, p: &Plan) -> Option<Placement> {
    let (sinks, erase) = addresses(s, r, p)?;
    let tree = s.m.dominator_tree();
    let outside = tree.loop_preheaders();
    let mut region = vec![0; s.m.blocks.len()];
    let mut group = 0;
    let mut inside = false;
    for &b in &tree.order {
        if outside[b].is_some() != inside {
            group += 1;
            inside = !inside;
        }
        region[b] = group;
    }
    let mut sites = Vec::new();
    let mut common = BTreeMap::<(usize, usize), usize>::new();
    let mut known = 0;
    let mut active = false;
    for &b in &tree.order {
        let at = outside[b].unwrap_or(b);
        if outside[at].is_some() || tree.common(at, b) != at {
            return None;
        }
        for (pos, &i) in s.m.blocks[b].body.iter().enumerate() {
            if erase.contains(&i) {
                known += 1;
            }
            if i == p.zero {
                active = true;
            }
            let Some(&sink) = sinks.get(&i) else { continue };
            if !active {
                return None;
            }
            sites.push((i, b, pos, sink));
            common
                .entry((sink.word, region[at]))
                .and_modify(|v| *v = tree.common(*v, at))
                .or_insert(at);
        }
    }
    if sites.len() != sinks.len() || known != erase.len() || common.len() > MAX_SITES {
        return None;
    }
    schedule(s, tree, outside, sites, common, erase)
}

fn schedule(
    s: &Shader,
    tree: Tree,
    outside: Vec<Option<usize>>,
    sites: Vec<(u32, usize, usize, Sink)>,
    common: BTreeMap<(usize, usize), usize>,
    erase: FxHashSet<u32>,
) -> Option<Placement> {
    let mut edits = FxHashMap::default();
    let mut rows = BTreeMap::new();
    for (i, b, pos, sink) in sites {
        // Overlapping groups may be coalesced, but only the deepest
        // dominating fetch can supply this use.
        let owner = common
            .range((sink.word, 0)..=(sink.word, usize::MAX))
            .map(|(_, v)| *v)
            .filter(|&q| outside[q].is_none() && tree.common(q, b) == q)
            .max_by_key(|&q| tree.depth[q])?;
        let here = if b == owner {
            pos
        } else {
            s.m.blocks[owner].body.len()
        };
        let row = sink.word / 4;
        let job = rows.entry((owner, row)).or_insert(Job {
            before: here,
            row,
            lanes: 0,
        });
        job.before = job.before.min(here);
        job.lanes |= 1 << (sink.word % 4);
        if edits.insert(i, (sink, owner)).is_some() {
            return None;
        }
    }
    if rows.len() > MAX_ROWS {
        return None;
    }
    let mut jobs: Vec<Vec<Job>> = (0..s.m.blocks.len()).map(|_| Vec::new()).collect();
    for ((b, _), job) in rows {
        jobs[b].push(job);
    }
    for batch in &mut jobs {
        batch.sort_unstable_by_key(|j| (j.before, j.row));
    }
    Some(Placement {
        order: tree.order,
        jobs,
        edits,
        erase,
    })
}

fn emit_row(
    s: &mut Shader,
    b: usize,
    p: &Plan,
    suffix: u32,
    job: &Job,
    words: &mut FxHashMap<(usize, usize), V>,
) {
    let k = s.m.i32(suffix / 4 + job.row as u32);
    let at = s.m.bin(b, Bin::Add, k, V::Inst(p.zero));
    let row = s.op(
        b,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[V::Inst(p.cb), at],
    );
    for lane in 0..4 {
        if job.lanes & (1 << lane) != 0 {
            let field = s.m.extract(b, row, lane as u32);
            words.insert((b, job.row * 4 + lane), field);
        }
    }
}

pub(super) fn rewrite(s: &mut Shader, r: &Request, plan: Plan, keep_roots: bool) -> bool {
    let Some(place) = place(s, r, &plan) else {
        return false;
    };
    if keep_roots {
        super::extend_user_data(s, r, plan.cb);
    } else {
        update_metadata(s, r, plan.cb);
    }
    let mut fields = FxHashMap::default();
    let mut heap = None;
    // Process dominating blocks first, independent of numeric block IDs.
    for b in place.order {
        let old = std::mem::take(&mut s.m.blocks[b].body);
        let mut batch = place.jobs[b].iter().peekable();
        for (pos, i) in old.into_iter().enumerate() {
            while batch.peek().is_some_and(|j| j.before == pos) {
                emit_row(s, b, &plan, r.suffix, batch.next().unwrap(), &mut fields);
            }
            if (!keep_roots && plan.remove.contains(&i)) || place.erase.contains(&i) {
                continue;
            }
            let op = &mut s.m.insts[i as usize].op;
            if !keep_roots && plan.sites.contains_key(&i) {
                let Op::Call(_, args) = op else {
                    unreachable!()
                };
                args[1] = heap.expect("heap dominates raw loads");
            }
            if let Some(&(sink, owner)) = place.edits.get(&i) {
                let word = fields[&(owner, sink.word)];
                match (sink.operand, op) {
                    (Operand::Left, Op::Bin(Bin::Add, x, _)) => *x = word,
                    (Operand::Right, Op::Bin(Bin::Add, _, x)) => *x = word,
                    (Operand::Direct, Op::Call(_, args)) => args[2] = word,
                    _ => unreachable!(),
                }
            }
            s.m.blocks[b].body.push(i);
            if !keep_roots && i == plan.zero {
                let slot = s.m.i32(r.heap);
                heap = Some(s.heap_handle(b, slot, false, false, (11, 0)));
            }
        }
        for job in batch {
            emit_row(s, b, &plan, r.suffix, job, &mut fields);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::inspect;
    use super::*;
    use crate::emit::bitcode::{Term, opt::INT_RANGE};

    struct Case {
        s: Shader,
        r: Request,
        b: usize,
        raw: [V; 3],
        address: V,
        bias: V,
        packed: V,
        other: V,
    }

    fn sample(reversed: bool, looping: bool) -> Case {
        let mut s = Shader::new(true);
        let r = Request {
            regs: vec![(128, 16), (129, 16)],
            heap: 3,
            suffix: 8,
            zero: 5,
            shifts: 7,
            accepted: None,
        };
        s.user_data = 8;
        let user = s.user_data_handle();
        let vals = [s.m.i32(13), s.m.i32(32)];
        let props = s.m.aggregate(s.t.props, &vals);
        let Op::Call(_, args) = &mut s.m.insts[id(user).unwrap() as usize].op else {
            panic!()
        };
        args[2] = props;
        let [one, two, three, four, mask, shift] = [1, 2, 3, 4, 12, 28].map(|v| s.m.i32(v));
        let entry = s.entry;
        let row = s.op(
            entry,
            "cbufferLoadLegacy.i32",
            Attr::ReadOnly,
            s.t.cbuf_ret,
            59,
            &[user, one],
        );
        let z = s.m.extract(entry, row, 1);
        let at = s.m.bin(entry, Bin::Add, one, z);
        let row = s.op(
            entry,
            "cbufferLoadLegacy.i32",
            Attr::ReadOnly,
            s.t.cbuf_ret,
            59,
            &[user, at],
        );
        let packed = s.m.extract(entry, row, 3);
        let other = s.m.bin(entry, Bin::LShr, packed, shift);
        let first = s.root_srv_handle(128);
        let second = s.root_srv_handle(129);
        let b = s.m.new_block();
        s.m.terminate(entry, Term::Br(b));
        let k = s.m.bin(b, Bin::And, packed, three);
        let a = s.m.bin(b, Bin::Shl, k, two);
        let bias = s.m.bin(b, Bin::And, packed, mask);
        let address = if reversed {
            s.m.bin(b, Bin::Add, bias, four)
        } else {
            s.m.bin(b, Bin::Add, four, bias)
        };
        let undef = s.m.undef(s.t.i32);
        let lanes = s.m.i8(7);
        let raw = [(first, a), (second, address), (second, address)].map(|(h, v)| {
            s.op(
                b,
                "rawBufferLoad.f32",
                Attr::ReadOnly,
                s.t.res_ret,
                139,
                &[h, v, undef, lanes, four],
            )
        });
        if looping {
            let cond = s.m.bool(false);
            let exit = s.m.new_block();
            s.m.terminate(b, Term::CondBr(cond, b, exit));
            s.m.terminate(exit, Term::Ret);
        } else {
            s.m.terminate(b, Term::Ret);
        }
        // Shader::op applies the ordinary unsigned address clamp to each
        // raw read. A surviving clamp must veto this late projection. Use
        // the actual range proof on the bounded synthetic addresses, with
        // CSE and DCE disabled to keep the shared add and both read sites.
        let original = [a, address, address];
        for (result, at) in raw.into_iter().zip(original) {
            let clamp = s.m.call_args(result, "dx.op.rawBufferLoad.f32").unwrap()[2];
            let args = s.m.call_args(clamp, "dx.op.binary.i32").unwrap();
            assert_eq!(literal(&s.m, args[0]), Some(40));
            assert_eq!(args[1], at);
            assert_eq!(literal(&s.m, args[2]), Some(0x7fff_ffc0));
        }
        assert!(inspect(&s, &r).is_none());
        s.m.optimise(INT_RANGE);
        for (result, at) in raw.into_iter().zip(original) {
            assert_eq!(
                s.m.call_args(result, "dx.op.rawBufferLoad.f32").unwrap()[2],
                at
            );
        }
        Case {
            s,
            r,
            b,
            raw,
            address,
            bias,
            packed,
            other,
        }
    }

    #[test]
    fn pages_keep_both_root_handles_and_only_change_the_proven_offsets() {
        for looping in [false, true] {
            for reversed in [false, true] {
                let Case { mut s, r, raw, address, .. } = sample(reversed, looping);
                let original = s.root_srvs.clone();
                let flags = s.flags;
                let plan = inspect(&s, &r).unwrap();
                let retained = plan.remove.clone();
                let handles = raw.map(|v| s.m.call_args(v, "dx.op.rawBufferLoad.f32").unwrap()[1]);
                assert_ne!(handles[0], handles[1]);
                assert!(rewrite(&mut s, &r, plan, true));
                assert_eq!(s.root_srvs, original);
                assert_eq!(s.flags, flags);
                assert_eq!(s.user_data, 10);
                assert!(retained.iter().all(|i| s.m.blocks.iter().any(|b| b.body.contains(i))));
                let args = raw.map(|v| s.m.call_args(v, "dx.op.rawBufferLoad.f32").unwrap());
                assert_eq!(args.map(|a| a[1]), handles);
                assert_eq!(args[1][2], address);
                assert_eq!(args[2][2], address);
                let &Op::Bin(Bin::Add, x, y) = s.m.op_of(address).unwrap() else { panic!() };
                let (field, k) = if reversed { (x, y) } else { (y, x) };
                assert_eq!(literal(&s.m, k), Some(4));
                let Some(&Op::Extract(row, 0)) = s.m.op_of(args[0][2]) else { panic!() };
                assert!(matches!(s.m.op_of(field), Some(&Op::Extract(v, 1)) if v == row));
            }
        }
    }

    #[test]
    fn preserve_each_literal_and_dominance_while_sharing_rows() {
        for looping in [false, true] {
            for reversed in [false, true] {
                let Case {
                    mut s,
                    r,
                    b,
                    raw,
                    address,
                    packed,
                    other,
                    ..
                } = sample(reversed, looping);
                let plan = inspect(&s, &r).unwrap();
                let (cb, zero) = (plan.cb, plan.zero);
                assert!(rewrite(&mut s, &r, plan, false));
                assert!(s.root_srvs.is_empty());
                assert_eq!(s.user_data, 10);
                assert!(matches!(s.m.op_of(other),Some(&Op::Bin(Bin::LShr,x,_)) if x==packed));
                let [a, c, d] = raw.map(|v| s.m.call_args(v, "dx.op.rawBufferLoad.f32").unwrap());
                assert!(a[1] == c[1] && c[1] == d[1]);
                assert!(c[2] == address && d[2] == address);
                let &Op::Bin(Bin::Add, x, y) = s.m.op_of(address).unwrap() else {
                    panic!()
                };
                let (field, k) = if reversed { (x, y) } else { (y, x) };
                assert_eq!(literal(&s.m, k), Some(4));
                let &Op::Extract(left, 0) = s.m.op_of(a[2]).unwrap() else {
                    panic!()
                };
                let &Op::Extract(right, 1) = s.m.op_of(field).unwrap() else {
                    panic!()
                };
                assert_eq!(left, right);
                let args = s.m.call_args(left, "dx.op.cbufferLoadLegacy.i32").unwrap();
                assert_eq!(args[1], V::Inst(cb));
                let &Op::Bin(Bin::Add, k, z) = s.m.op_of(args[2]).unwrap() else {
                    panic!()
                };
                assert_eq!(z, V::Inst(zero));
                assert_eq!(literal(&s.m, k), Some(2));
                let owner = if looping { s.entry } else { b };
                assert!(s.m.blocks[owner].body.contains(&id(left).unwrap()));
                for v in raw {
                    assert!(s.m.blocks[b].body.contains(&id(v).unwrap()));
                }
            }
        }
    }

    #[test]
    fn sparse_selection_uses_original_bias_and_dense_suffix_rank() {
        let Case {
            mut s,
            mut r,
            raw,
            address,
            ..
        } = sample(true, false);
        r.regs.remove(0); // Only t129. Its packed bits are still 2..3.
        let first =
            s.m.call_args(raw[0], "dx.op.rawBufferLoad.f32")
                .unwrap()
                .to_vec();
        let plan = inspect(&s, &r).unwrap();
        assert!(rewrite(&mut s, &r, plan, false));
        assert_eq!(s.user_data, 9);
        assert_eq!(s.root_srvs.len(), 1);
        assert_eq!(s.root_srvs[0].0, 128);
        assert_eq!(
            s.m.call_args(raw[0], "dx.op.rawBufferLoad.f32").unwrap(),
            first.as_slice()
        );
        let &Op::Bin(Bin::Add, x, k) = s.m.op_of(address).unwrap() else {
            panic!()
        };
        assert_eq!(literal(&s.m, k), Some(4));
        let &Op::Extract(row, 0) = s.m.op_of(x).unwrap() else {
            panic!()
        };
        let args = s.m.call_args(row, "dx.op.cbufferLoadLegacy.i32").unwrap();
        let &Op::Bin(Bin::Add, k, _) = s.m.op_of(args[2]).unwrap() else {
            panic!()
        };
        assert_eq!(literal(&s.m, k), Some(2));
    }

    #[test]
    fn refuse_shared_or_unproved_sites_before_any_mutation() {
        for case in 0..4 {
            let Case {
                mut s,
                r,
                b,
                address,
                bias,
                ..
            } = sample(false, false);
            let mut p = inspect(&s, &r).unwrap();
            match case {
                0 => {
                    s.m.bin(b, Bin::Add, bias, bias);
                }
                1 => {
                    s.m.md_value(address);
                }
                2 => {
                    p.sites.clear();
                }
                _ => {
                    let k = s.m.i32(8);
                    let Op::Bin(_, a, _) = &mut s.m.insts[id(address).unwrap() as usize].op else {
                        panic!()
                    };
                    *a = k;
                }
            }
            let old = format!("{:?}", s.m.insts);
            assert!(!rewrite(&mut s, &r, p, false), "case {case}");
            assert_eq!(old, format!("{:?}", s.m.insts));
            assert_eq!(s.root_srvs.len(), 2);
            assert_eq!(s.user_data, 8);
        }
    }
}
