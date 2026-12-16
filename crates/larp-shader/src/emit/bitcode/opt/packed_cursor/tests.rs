use super::super::Attr;
use super::*;

struct Fixture {
    m: Module,
    head: usize,
    latch: usize,
    pre: usize,
    exit: usize,
    index: V,
    clock: V,
    tick: V,
    next: V,
    watch: V,
    stop: V,
    root: V,
    record: V,
    count: V,
    byte: V,
    raw: V,
}

const FIELD: u32 = 36;
const LIMIT: u32 = 0x7fff_ffc0;

fn fixture() -> Fixture {
    let mut m = Module::default();
    let [pre, head, left, right, latch, exit] = std::array::from_fn(|_| m.new_block());
    let i = m.int(32);
    let i8t = m.int(8);
    let f = m.float();
    let void = m.void();
    let ty = m.named_struct("dx.types.Handle", vec![i]);
    let props = m.named_struct("dx.types.ResourceProperties", vec![i, i]);
    let binding = m.named_struct("dx.types.ResBind", vec![i, i, i, i8t]);
    let row = m.named_struct("dx.types.CBufRet.i32", vec![i; 4]);
    let ret = m.named_struct("dx.types.ResRet.f32", vec![f, f, f, f, i]);
    let zero = m.i32(0);
    let one = m.i32(1);
    let three = m.i32(3);
    let four = m.i32(4);
    let no = m.bool(false);
    let class = m.i8(2);
    let space = m.i32(USER_DATA_SPACE);
    let bind = m.aggregate(binding, &[zero, zero, space, class]);
    let cb = m.emit_dx_op(
        pre,
        "createHandleFromBinding",
        Attr::ReadNone,
        ty,
        217,
        &[bind, zero, no],
    );
    let kind = m.i32(13);
    let length = m.i32(16);
    let cbv = m.aggregate(props, &[kind, length]);
    let h = m.emit_dx_op(pre, "annotateHandle", Attr::ReadNone, ty, 216, &[cb, cbv]);
    let b0 = m.emit_dx_op(
        pre,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        row,
        59,
        &[h, zero],
    );
    let record = m.extract(pre, b0, 0);
    let count = m.extract(pre, b0, 1);
    let root = m.extract(pre, b0, 2);
    let slot = m.extract(pre, b0, 3);
    let src = m.emit_dx_op(
        pre,
        "createHandleFromHeap",
        Attr::ReadNone,
        ty,
        218,
        &[slot, no, no],
    );
    let raw_kind = m.i32(11);
    let desc = m.aggregate(props, &[raw_kind, zero]);
    let handle = m.emit_dx_op(pre, "annotateHandle", Attr::ReadNone, ty, 216, &[src, desc]);
    m.terminate(pre, Term::Br(head));
    let clock = m.phi(head, i);
    let index = m.phi(head, i);
    let aligned = m.i32(!3u32);
    let field = m.i32(FIELD);
    let shift = m.i32(24);
    let bias_mask = m.i32(12);
    let limit = m.i32(LIMIT);
    let coarse = m.bin(head, Bin::And, index, aligned);
    let start = m.bin(head, Bin::Add, coarse, field);
    let off = m.bin(head, Bin::Add, record, start);
    let unpack = m.bin(head, Bin::LShr, root, shift);
    let bias = m.bin(head, Bin::And, unpack, bias_mask);
    let cap = m.bin(head, Bin::Sub, limit, bias);
    let min = m.emit_dx_op(head, "binary.i32", Attr::ReadNone, i, 40, &[off, cap]);
    let addr = m.bin(head, Bin::Add, min, bias);
    let secondary = m.undef(i);
    let mask = m.i8(1);
    let raw = m.emit_dx_op(
        head,
        "rawBufferLoad.f32",
        Attr::ReadOnly,
        ret,
        139,
        &[handle, addr, secondary, mask, four],
    );
    let x = m.extract(head, raw, 0);
    let bits = m.cast(head, Cast::Bitcast, x, i);
    let high = m.i32(8 << 16);
    let low_mask = m.i32(31);
    let byte_mask = m.i32(255);
    let lane = m.bin(head, Bin::And, index, three);
    let bit = m.bin(head, Bin::Shl, lane, three);
    let encoded = m.bin(head, Bin::Or, bit, high);
    let n = m.bin(head, Bin::And, encoded, low_mask);
    let shifted = m.bin(head, Bin::LShr, bits, n);
    let byte = m.bin(head, Bin::And, shifted, byte_mask);
    let branch = m.cmp(head, pred::EQ, byte, zero);
    m.terminate(head, Term::CondBr(branch, left, right));
    m.terminate(left, Term::Br(latch));
    m.terminate(right, Term::Br(latch));
    let next = m.bin(latch, Bin::Add, index, one);
    let done = m.cmp(latch, pred::EQ, next, count);
    let tick = m.bin(latch, Bin::Add, clock, one);
    let cap = m.i32(256);
    let watch = m.cmp(latch, pred::IUGE, tick, cap);
    let stop = m.bin(latch, Bin::Or, done, watch);
    m.terminate(latch, Term::CondBr(stop, exit, head));
    m.set_phi(clock, vec![(tick, latch), (zero, pre)]);
    m.set_phi(index, vec![(zero, pre), (next, latch)]);
    m.emit_dx_op(
        exit,
        "setMeshOutputCounts",
        Attr::NoUnwind,
        void,
        168,
        &[one, one],
    );
    m.terminate(exit, Term::Ret);
    Fixture {
        m,
        head,
        latch,
        pre,
        exit,
        index,
        clock,
        tick,
        next,
        watch,
        stop,
        root,
        record,
        count,
        byte,
        raw,
    }
}

// Interpret the actual SSA uses, including the backedge values and every
// issued address. No floating-point conversion of raw NaN payloads.
fn execute(
    m: &Module,
    f: &Fixture,
    count: u32,
    record: u32,
    bias: u32,
    bytes: u32,
) -> (Vec<u32>, Vec<u32>) {
    let mut r = vec![0; m.insts.len()];
    r[id(f.count).unwrap() as usize] = count;
    r[id(f.record).unwrap() as usize] = record;
    r[id(f.root).unwrap() as usize] = (bias << 24) | 0x00ff_ffff;
    let mut reads = Vec::new();
    let mut results = Vec::new();
    let get = |r: &[u32], v| lit(m, v).unwrap_or_else(|| r[id(v).unwrap() as usize]);
    let (mut prev, mut b) = (f.pre, f.head);
    for _ in 0..1600 {
        if b == f.exit {
            return (reads, results);
        }
        let block = &m.blocks[b];
        let phis: Vec<_> = block
            .phis
            .iter()
            .map(|&i| {
                let Op::Phi(edges) = &m.insts[i as usize].op else {
                    panic!()
                };
                let v = edges.iter().find(|e| e.1 == prev).unwrap().0;
                (i, get(&r, v))
            })
            .collect();
        for (i, v) in phis {
            r[i as usize] = v;
        }
        for &i in &block.body {
            let value = |v| get(&r, v);
            let op = &m.insts[i as usize].op;
            let result = match *op {
                Op::Bin(Bin::Add, a, b) => value(a).wrapping_add(value(b)),
                Op::Bin(Bin::Sub, a, b) => value(a).wrapping_sub(value(b)),
                Op::Bin(Bin::And, a, b) => value(a) & value(b),
                Op::Bin(Bin::Or, a, b) => value(a) | value(b),
                Op::Bin(Bin::Shl, a, b) => value(a) << value(b),
                Op::Bin(Bin::LShr, a, b) => value(a) >> value(b),
                Op::Cmp(pred::EQ, a, b) => u32::from(value(a) == value(b)),
                Op::Cmp(pred::IUGE, a, b) => u32::from(value(a) >= value(b)),
                Op::Cast(Cast::Bitcast, x) | Op::Extract(x, 0) => value(x),
                Op::Call(_, _) if V::Inst(i) == f.raw => {
                    let (_, args, _) = m.raw_srv_load(i).unwrap();
                    let addr = value(args[2]);
                    reads.push(addr);
                    if addr + 4 <= bytes {
                        0xff80_0001 ^ (addr / 4).wrapping_mul(0x7f4a_7c15)
                    } else {
                        0
                    }
                }
                _ => {
                    let (x, y) = m.binary_i32_operands(op, 40).unwrap();
                    value(x).min(value(y))
                }
            };
            r[i as usize] = result;
            if V::Inst(i) == f.byte {
                results.push(result);
            }
        }
        prev = b;
        b = match block.term.unwrap() {
            Term::CondBr(c, yes, no) => {
                if get(&r, c) != 0 {
                    yes
                } else {
                    no
                }
            }
            Term::Br(to) => to,
            _ => panic!(),
        };
    }
    panic!("watchdog missed")
}

#[test]
fn all_trip_counts_include_only_the_first_demand_of_each_word() {
    let f = fixture();
    let mut m = f.m.clone();
    let (old, new) = transform(&mut m, 1).unwrap();
    assert!(new <= old);
    assert_eq!(m.blocks.len(), f.m.blocks.len() + 2);
    assert!(matches!(m.op_of(f.watch), Some(&Op::Cmp(pred::IUGE, n, k))
        if n == f.next && lit(&m, k) == Some(256)));
    assert!(transform(&mut m, 1).is_err());
    for count in (0..=257).chain([u32::MAX]) {
        let n = if count == 0 { 256 } else { count.min(256) } as usize;
        let (old, a) = execute(&f.m, &f, count, 4, 8, u32::MAX);
        let (new, b) = execute(&m, &f, count, 4, 8, u32::MAX);
        assert_eq!(a.len(), n);
        assert_eq!(b, a);
        assert_eq!(new.len(), n.div_ceil(4));
        assert_eq!(new, old.iter().step_by(4).copied().collect::<Vec<_>>());
    }
}

#[test]
fn bias_clamp_wrap_nulls_and_short_views_preserve_the_scalar_path() {
    let f = fixture();
    let mut m = f.m.clone();
    transform(&mut m, 1).unwrap();
    for bias in [0, 4, 8, 12] {
        for record in [0, 8, LIMIT - FIELD - 8, LIMIT, u32::MAX - FIELD - 3] {
            for bytes in [0, FIELD + bias, FIELD + bias + 4, LIMIT, u32::MAX] {
                let (old, a) = execute(&f.m, &f, 11, record, bias, bytes);
                let (new, b) = execute(&m, &f, 11, record, bias, bytes);
                assert_eq!(a, b);
                assert_eq!(new, [old[0], old[4], old[8]]);
                assert_eq!(
                    new,
                    [0u32, 4, 8]
                        .map(|off| record.wrapping_add(FIELD + off).min(LIMIT - bias) + bias)
                );
            }
        }
    }
}

fn edit(m: &mut Module, v: V) -> &mut Op {
    &mut m.insts[id(v).unwrap() as usize].op
}

fn refuse(mut f: Fixture) {
    let before = format!("{:?}{:?}", f.m.blocks, f.m.insts);
    assert!(transform(&mut f.m, 1).is_err());
    assert_eq!(format!("{:?}{:?}", f.m.blocks, f.m.insts), before);
}

#[test]
fn address_from_unshared_entry_scalar_requires_a_defined_channel() {
    for mask in [1, 2] {
        let mut f = fixture();
        let m = &mut f.m;
        let i = m.int(32);
        let ret = m.type_of(f.raw);
        let (_, args, _) = m.raw_srv_load(id(f.raw).unwrap()).unwrap();
        let &[_, handle, _, secondary, _, alignment] = args else {
            panic!()
        };
        let width = m.i8(mask);
        let raw = m.emit_dx_op(
            f.pre,
            "rawBufferLoad.f32",
            Attr::ReadOnly,
            ret,
            139,
            &[handle, f.record, secondary, width, alignment],
        );
        let scalar = m.extract(f.pre, raw, 0);
        let bits = m.cast(f.pre, Cast::Bitcast, scalar, i);
        let shift = m.i32(16);
        let tag = m.bin(f.pre, Bin::LShr, bits, shift);
        let stride = m.i32(912);
        let base = m.bin(f.pre, Bin::Mul, tag, stride);
        let addr = V::Inst(m.blocks[f.head].body[2]);
        let Op::Bin(Bin::Add, record, _) = edit(m, addr) else {
            panic!()
        };
        *record = base;
        if mask == 1 {
            transform(m, 1).unwrap();
        } else {
            refuse(f);
        }
    }
}

#[test]
fn rejects_changed_clock_exit_or_unproved_carry() {
    let mut f = fixture();
    let two = f.m.i32(2);
    *edit(&mut f.m, f.tick) = Op::Bin(Bin::Add, f.clock, two);
    refuse(f);
    let mut f = fixture();
    let one = f.m.i32(1);
    f.m.set_phi(f.index, vec![(one, f.pre), (f.next, f.latch)]);
    refuse(f);
    let mut f = fixture();
    f.m.terminate(f.latch, Term::CondBr(f.stop, f.head, f.exit));
    refuse(f);
    let mut f = fixture();
    let cap = f.m.i32(257);
    *edit(&mut f.m, f.watch) = Op::Cmp(pred::IUGE, f.tick, cap);
    refuse(f);
    let mut f = fixture();
    f.m.bin(f.exit, Bin::And, f.tick, f.next);
    refuse(f);
}

#[test]
fn rejects_changed_word_selection_extra_uses_and_handles() {
    let mut f = fixture();
    let first = f.m.blocks[f.head].body[0];
    let clear_one = f.m.i32(!1);
    *edit(&mut f.m, V::Inst(first)) = Op::Bin(Bin::And, f.index, clear_one);
    refuse(f);
    let mut f = fixture();
    let wrong = f.m.i8(3);
    let Op::Call(_, args) = edit(&mut f.m, f.raw) else {
        panic!()
    };
    args[4] = wrong;
    refuse(f);
    let mut f = fixture();
    let (_, _, handle) = f.m.raw_srv_load(id(f.raw).unwrap()).unwrap();
    let varying = f.m.bool(true);
    let Op::Call(_, args) = edit(&mut f.m, handle) else {
        panic!()
    };
    args[3] = varying;
    refuse(f);
    let mut f = fixture();
    f.m.extract(f.exit, f.raw, 4);
    refuse(f);
}

#[test]
fn refuses_barrier_alias_write_and_wave_effect() {
    let mut f = fixture();
    let void = f.m.void();
    let mode = f.m.i32(9);
    f.m.emit_dx_op(f.head, "barrier", Attr::NoDuplicate, void, 80, &[mode]);
    refuse(f);
    let mut f = fixture();
    let void = f.m.void();
    f.m.emit_dx_op(f.exit, "rawBufferStore.i32", Attr::NoUnwind, void, 140, &[]);
    refuse(f);
    let mut f = fixture();
    let i = f.m.int(32);
    f.m.emit_dx_op(
        f.head,
        "waveReadLaneFirst.i32",
        Attr::ReadOnly,
        i,
        118,
        &[f.byte],
    );
    refuse(f);
}
