//! Reuse a previous complete raw SRV result through write-free loops and joins.
//! Rematerialized integer address trees get comparison numbers only. They
//! never supply an SSA operand. The source is always a dominating read
//! with the original handle, mask, alignment and element type. The reduce
//! arm instead passes a derived scalar to each of two consuming branches.
use super::{Bin, Effect, FxHashMap, Key, Module, Op, Tree, V};
use std::sync::OnceLock;

#[cfg(all(test, windows, feature = "host"))]
#[path = "record_reuse_gpu_tests.rs"]
mod gpu;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Loop,
    All,
    Reduce,
}

pub(super) fn run(m: &mut Module) {
    static MODE: OnceLock<Option<Mode>> = OnceLock::new();
    let Some(mode) = *MODE.get_or_init(|| match std::env::var("LARP_RECORD_REUSE").as_deref() {
        Ok("loop") => Some(Mode::Loop),
        Ok("all") => Some(Mode::All),
        Ok("reduce") => Some(Mode::Reduce),
        _ => None,
    }) else {
        return;
    };
    // Bound the register-pressure experiment to the audited compute program.
    // All graph checks below apply independently of this rollout restriction.
    if cfg!(windows)
        && !larp_core::host::on_wine()
        && crate::emit::lower::host_nvidia()
        && crate::emit::lower::host_max_wave() == 32
        && crate::emit::lower::host_uses_wave32()
        && crate::emit::by_hash::current_hash() == 0x5cf0_0dc3_9042_edaf
    {
        optimize(m, mode);
    }
}

#[derive(Clone, Copy)]
struct Read {
    block: usize,
    pos: usize,
    id: u32,
}

#[derive(Default)]
struct Writes {
    first: Option<usize>,
    last: Option<usize>,
}

const MAX_REGION: usize = 256;

// The latest *dynamic* instance of src supplies the tuple. Stop walking at
// that block on every incoming path. On an edge back to dst, scan the whole
// block, including any effects AFTER dst in the preceding iteration.
fn clear(tree: &Tree, writes: &[Writes], src: Read, dst: Read) -> bool {
    if src.block == dst.block
        || !Module::dominates(&tree.idom, src.block, dst.block)
        || writes[src.block].last.is_some_and(|i| i > src.pos)
        || writes[dst.block].first.is_some_and(|i| i < dst.pos)
    {
        return false;
    }
    let mut stack = vec![dst.block];
    let mut seen = super::FxHashSet::default();
    while let Some(b) = stack.pop() {
        if tree.preds[b].is_empty() {
            return false;
        }
        for &pred in &tree.preds[b] {
            if pred != src.block && seen.insert(pred) {
                if seen.len() > MAX_REGION || writes[pred].first.is_some() {
                    return false;
                }
                stack.push(pred);
            }
        }
    }
    true
}

// No folding over clamps, reassociation, fast FP, loads from changing
// storage, or equating two wave-dependent results. Unknown leaves keep
// their original identity, including the phis of the enclosing loop.
fn address_key(m: &Module, id: u32, canonical: &[V]) -> Option<Key> {
    let inst = &m.insts[id as usize];
    let resolve = |v| match v {
        V::Inst(i) => canonical[i as usize],
        _ => v,
    };
    match &inst.op {
        Op::Bin(
            op @ (Bin::Add
            | Bin::Sub
            | Bin::Mul
            | Bin::Shl
            | Bin::LShr
            | Bin::And
            | Bin::Or
            | Bin::Xor),
            a,
            b,
        ) if m.int_bits(inst.ty) == Some(32) => Some(Key::Bin(*op as u8, resolve(*a), resolve(*b))),
        Op::Extract(v, n) if m.int_bits(inst.ty) == Some(32) => Some(Key::Extract(resolve(*v), *n)),
        Op::Call(f, args)
            if matches!(
                m.funcs[*f as usize].name.as_str(),
                "dx.op.cbufferLoadLegacy.i32" | "dx.op.binary.i32" | "dx.op.unaryBits.i32"
            ) =>
        {
            Some(Key::Call(*f, args.iter().copied().map(resolve).collect()))
        }
        _ => None,
    }
}

fn optimize(m: &mut Module, mode: Mode) -> usize {
    let tree = m.dominator_tree();
    let depth = m.loop_depths(&tree);
    let effects = m.effects();
    let mut writes: Vec<_> = m.blocks.iter().map(|_| Writes::default()).collect();
    let mut canonical: Vec<_> = (0..m.insts.len() as u32).map(V::Inst).collect();
    let mut numbers = FxHashMap::default();
    let mut reads = Vec::new();
    for &b in &tree.order {
        for (pos, &id) in m.blocks[b].body.iter().enumerate() {
            match m.class(&effects, id) {
                Effect::Writes => {
                    writes[b].first.get_or_insert(pos);
                    writes[b].last = Some(pos);
                }
                Effect::Pure => {
                    if let Some(k) = address_key(m, id, &canonical) {
                        let key = (m.insts[id as usize].ty, k);
                        canonical[id as usize] = *numbers.entry(key).or_insert(V::Inst(id));
                    }
                }
                Effect::Reads if depth[b] > 0 => {
                    if let Some((f, args, _)) = m.raw_read_args(V::Inst(id))
                        && m.raw_srv_load(id).is_some()
                        && m.int_k(args[0]) == Some((32, 139))
                        && m.int_k(args[5]) == Some((32, 4))
                    {
                        let mut args = args.to_vec();
                        if let V::Inst(i) = args[2] {
                            args[2] = canonical[i as usize];
                        }
                        reads.push((Key::Call(f, args), Read { block: b, pos, id }));
                    }
                }
                _ => {}
            }
        }
    }
    let mut previous: FxHashMap<Key, Vec<Read>> = FxHashMap::default();
    let mut repl = vec![None; m.insts.len()];
    let mut count = 0;
    for (key, dst) in reads {
        let chain = previous.entry(key).or_default();
        if let Some(src) = chain.iter().rev().take(32).find(|src| {
            (mode != Mode::Loop || depth[src.block] < depth[dst.block])
                && clear(&tree, &writes, **src, dst)
        }) {
            repl[dst.id as usize] = Some(V::Inst(src.id));
            count += 1;
        } else {
            chain.push(dst);
        }
    }
    if mode == Mode::Reduce {
        return reduce(m, &tree, &depth, &repl);
    }
    if count != 0 {
        m.rewrite_values(&repl);
        m.drop_dead();
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::bitcode::{Attr, Term, pred};
    use crate::emit::shader::Shader;

    fn raw(s: &mut Shader, b: usize, h: V, index: V, delta: u32, mask: u8) -> V {
        let offset = s.m.i32(delta);
        let address = s.m.bin(b, Bin::Add, index, offset);
        let mask = s.m.i8(mask);
        let align = s.m.i32(4);
        let unused = s.m.undef(s.t.i32);
        s.op(
            b,
            "rawBufferLoad.f32",
            Attr::ReadOnly,
            s.t.res_ret,
            139,
            &[h, address, unused, mask, align],
        )
    }

    fn graph(mode: Mode, mutation: &str) -> usize {
        let mut s = Shader::new(false);
        let entry = s.entry;
        let outer = s.m.new_block();
        let a = s.m.new_block();
        let b = s.m.new_block();
        let inner = s.m.new_block();
        let tail = s.m.new_block();
        let exit = s.m.new_block();
        let one = s.m.i32(1);
        let handle = if mutation == "uav" {
            s.heap_handle(entry, one, false, false, (0x100b, 0))
        } else {
            s.heap_handle(entry, one, false, false, (11, 0))
        };
        let other = if mutation == "handle" {
            s.root_srv_handle(4)
        } else {
            handle
        };
        let source = s.m.global("index", s.t.i32, 3);
        let out = s.m.global("out", s.t.f32, 3);
        let index = s.m.load(outer, source);
        let c = s.m.cmp(outer, pred::IULT, index, one);
        let src = if mutation == "sibling" { a } else { outer };
        let first = raw(&mut s, src, handle, index, 16, 1);
        for (name, block) in [
            ("after_source", outer),
            ("left", a),
            ("right", b),
            ("before_use", inner),
        ] {
            if mutation == name {
                s.op(block, "barrier", Attr::NoDuplicate, s.t.void, 80, &[one]);
            }
        }
        let value = raw(
            &mut s,
            inner,
            other,
            index,
            if mutation == "address" { 20 } else { 16 },
            if mutation == "mask" { 3 } else { 1 },
        );
        let scalar = s.m.extract(inner, value, 0);
        if mutation == "after_use" {
            s.m.store(inner, out, scalar);
        }
        s.m.store(tail, out, scalar);
        s.m.terminate(entry, Term::Br(outer));
        s.m.terminate(outer, Term::CondBr(c, a, b));
        s.m.terminate(a, Term::Br(inner));
        s.m.terminate(b, Term::Br(inner));
        s.m.terminate(
            inner,
            if mutation == "flat" {
                Term::Br(tail)
            } else {
                Term::CondBr(c, inner, tail)
            },
        );
        s.m.terminate(tail, Term::CondBr(c, outer, exit));
        s.m.terminate(exit, Term::Ret);
        let removed = optimize(&mut s.m, mode);
        let V::Inst(id) = scalar else { unreachable!() };
        let Op::Extract(from, 0) = s.m.insts[id as usize].op else {
            panic!("unexpected extract")
        };
        assert_eq!(from, if removed == 1 { first } else { value });
        removed
    }

    #[test]
    fn compare_address_trees_across_a_write_free_nested_loop() {
        assert_eq!(graph(Mode::Loop, "none"), 1);
        assert_eq!(graph(Mode::All, "none"), 1);
        assert_eq!(graph(Mode::Loop, "flat"), 0);
        assert_eq!(graph(Mode::All, "flat"), 1);
        assert_eq!(graph(Mode::Reduce, "none"), 0);
    }

    #[test]
    fn reject_writes_on_either_arm_and_on_the_previous_iteration() {
        for mutation in ["after_source", "left", "right", "before_use", "after_use"] {
            assert_eq!(graph(Mode::All, mutation), 0, "{mutation}");
        }
    }

    #[test]
    fn retain_original_range_handle_dominance_and_access_kind() {
        for mutation in ["sibling", "mask", "handle", "address", "uav"] {
            assert_eq!(graph(Mode::All, mutation), 0, "{mutation}");
        }
        assert!(crate::SWITCHES.contains(&"LARP_RECORD_REUSE"));
    }

    #[test]
    fn reduce_only_the_exact_ordered_arithmetic_pair() {
        for mutation in ["ok", "alternate", "reverse", "barrier", "different_lane"] {
            let mut s = Shader::new(false);
            let entry = s.entry;
            let header = s.m.new_block();
            let a = s.m.new_block();
            let b = s.m.new_block();
            let exit = s.m.new_block();
            let tail = s.m.new_block();
            let one = s.m.i32(1);
            let handle = s.heap_handle(entry, one, false, false, (11, 0));
            let address = s.m.global("address", s.t.i32, 3);
            let index = s.m.load(header, address);
            let c = s.m.cmp(header, pred::IULT, index, one);
            let input = s.m.global("scalar", s.t.f32, 3);
            let scalar = s.m.load(header, input);
            let out = s.m.global("out", s.t.f32, 3);
            raw(&mut s, header, handle, index, 0, 7);
            for arm in [a, b] {
                if arm == b && mutation == "barrier" {
                    s.op(arm, "barrier", Attr::NoDuplicate, s.t.void, 80, &[one]);
                }
                let read = raw(&mut s, arm, handle, index, 0, 7);
                let x = s.m.extract(arm, read, 0);
                let y = s.m.extract(arm, read, 1);
                let z = s.m.extract(
                    arm,
                    read,
                    if arm == b && mutation == "different_lane" {
                        1
                    } else {
                        2
                    },
                );
                let op = if arm == b && mutation == "alternate" {
                    Bin::ExactMul
                } else {
                    Bin::Mul
                };
                let mul = if arm == b && mutation == "reverse" {
                    s.m.bin(arm, op, scalar, x)
                } else {
                    s.m.bin(arm, op, x, scalar)
                };
                let first = s.op(
                    arm,
                    "tertiary.f32",
                    Attr::ReadNone,
                    s.t.f32,
                    46,
                    &[y, scalar, mul],
                );
                let last = s.op(
                    arm,
                    "tertiary.f32",
                    Attr::ReadNone,
                    s.t.f32,
                    46,
                    &[z, scalar, first],
                );
                s.m.store(arm, out, last);
                s.m.terminate(arm, Term::Br(tail));
            }
            s.m.terminate(entry, Term::Br(header));
            s.m.terminate(header, Term::CondBr(c, a, b));
            s.m.terminate(tail, Term::CondBr(c, header, exit));
            s.m.terminate(exit, Term::Ret);
            assert_eq!(
                optimize(&mut s.m, Mode::Reduce),
                usize::from(mutation == "ok"),
                "{mutation}"
            );
        }
    }
}

// Compare reductions without commuting even the scalar multiplication.
// The source lane always names a complete earlier load with the exact
// memory proof above. The second factor keeps its original SSA identity.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Factor {
    load: u32,
    lane: u32,
    scalar: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Dot {
    factors: [Factor; 3],
    fmad: u32,
    opcode: V,
}

fn dot(m: &Module, root: u32, aliases: &[Option<V>]) -> Option<Dot> {
    let factor =
        |a, b| {
            let Op::Extract(V::Inst(source), lane) = *m.op_of(a)? else {
                return None;
            };
            let V::Inst(load) = aliases[source as usize]? else {
                return None;
            };
            let (f, _, width) = m.raw_read_args(V::Inst(load))?;
            let V::Inst(scalar) = b else { return None };
            (lane < width && m.funcs[f as usize].name == "dx.op.rawBufferLoad.f32")
                .then_some(Factor { load, lane, scalar })
        };
    let mad = |v| {
        let Op::Call(f, args) = m.op_of(v)? else {
            return None;
        };
        let [opcode, a, b, sum] = args[..] else {
            return None;
        };
        if m.int_k(opcode) != Some((32, 46))
            || m.funcs[*f as usize].name != "dx.op.tertiary.f32"
            || super::effect(&m.funcs[*f as usize]) != Effect::Pure
        {
            return None;
        }
        Some((*f, opcode, factor(a, b)?, sum))
    };
    let (fmad, opcode, z, inner) = mad(V::Inst(root))?;
    let (f, op, x, mul) = mad(inner)?;
    let Op::Bin(Bin::Mul, a, b) = *m.op_of(mul)? else {
        return None;
    };
    (f == fmad && op == opcode).then_some(Dot {
        factors: [factor(a, b)?, x, z],
        fmad,
        opcode,
    })
}

// Compute up to three repeated dot products at the end of the block
// providing the last input. Each must feed two distinct branches. This
// can add arithmetic to paths taking neither branch. It never adds a
// memory operation, an intrinsic accessing other lanes or a new predicate.
fn reduce(m: &mut Module, tree: &Tree, depth: &[u32], aliases: &[Option<V>]) -> usize {
    let mut owners = vec![usize::MAX; m.insts.len()];
    let mut groups: Vec<(Dot, Vec<u32>)> = Vec::new();
    let mut indices = FxHashMap::default();
    for &b in &tree.order {
        let blk = &m.blocks[b];
        for &id in blk.phis.iter().chain(&blk.body) {
            owners[id as usize] = b;
            if let Some(key) = dot(m, id, aliases) {
                let ix = *indices.entry(key).or_insert_with(|| {
                    groups.push((key, Vec::new()));
                    groups.len() - 1
                });
                groups[ix].1.push(id);
            }
        }
    }
    let mut repl = vec![None; m.insts.len()];
    let mut count = 0;
    for (key, uses) in groups {
        let &[a, b] = uses.as_slice() else { continue };
        let (left, right) = (owners[a as usize], owners[b as usize]);
        if Module::dominates(&tree.idom, left, right) || Module::dominates(&tree.idom, right, left)
        {
            continue;
        }
        let sources = key
            .factors
            .map(|f| [owners[f.load as usize], owners[f.scalar as usize]]);
        if sources.iter().flatten().any(|&b| b == usize::MAX) {
            continue;
        }
        let inputs = sources.iter().flatten().copied();
        let at = inputs.clone().max_by_key(|&b| tree.depth[b]).unwrap();
        if !inputs.clone().all(|b| Module::dominates(&tree.idom, b, at))
            || ![left, right]
                .into_iter()
                .all(|b| b != at && depth[at] <= depth[b] && Module::dominates(&tree.idom, at, b))
        {
            continue;
        }
        let mut sum = None;
        for f in key.factors {
            let value = m.extract(at, V::Inst(f.load), f.lane);
            let scalar = V::Inst(f.scalar);
            sum = Some(match sum {
                None => m.bin(at, Bin::Mul, value, scalar),
                Some(part) => m.push(
                    at,
                    m.type_of(value),
                    Op::Call(key.fmad, vec![key.opcode, value, scalar, part]),
                ),
            });
        }
        repl[a as usize] = sum;
        repl[b as usize] = sum;
        count += 1;
        if count == 3 {
            break;
        }
    }
    if count > 0 {
        repl.resize(m.insts.len(), None);
        m.rewrite_values(&repl);
        m.drop_dead();
    }
    count
}
