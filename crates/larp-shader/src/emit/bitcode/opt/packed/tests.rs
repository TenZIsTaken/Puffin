use super::*;
use crate::emit::bitcode::Attr;
use crate::emit::shader::Shader;

#[derive(Default, Clone, Copy)]
enum Change {
    #[default]
    None,
    TwoStep,
    WrongEdge,
    LateStart,
    NonzeroTick,
    TestCurrent,
    AndExit,
    OtherShift,
    TwoEntries,
}

struct Example {
    s: Shader,
    index: V,
    rem: V,
    width: V,
    control: V,
    user: V,
}

fn example(cap: u32, change: Change) -> Example {
    let mut s = Shader::new(false);
    let start = s.entry;
    let m = &mut s.m;
    let head = m.new_block();
    let work = m.new_block();
    let latch = m.new_block();
    let exit = m.new_block();
    let zero = m.i32(0);
    let one = m.i32(1);
    let two = m.i32(2);
    let limit = m.i32(cap);
    let ptr = m.global("length", s.t.i32, 3);
    let count = m.load(start, ptr);
    let skip = m.cmp(start, pred::EQ, count, zero);
    m.terminate(
        start,
        if matches!(change, Change::TwoEntries) {
            Term::CondBr(skip, head, latch)
        } else {
            Term::Br(head)
        },
    );
    let index = m.phi(head, s.t.i32);
    let clock = m.phi(head, s.t.i32);
    m.terminate(head, Term::CondBr(skip, exit, work));
    let sign_bit = m.i32(if matches!(change, Change::OtherShift) {
        6
    } else {
        31
    });
    let adjust = m.i32(30);
    let mask = m.i32(0x1fff_fffc);
    let scale = m.i32(3);
    let hi = m.i32(8 << 16);
    let sign = m.bin(work, Bin::AShr, index, sign_bit);
    let bias = m.bin(work, Bin::LShr, sign, adjust);
    let adjusted = m.bin(work, Bin::Add, bias, index);
    let multiple = m.bin(work, Bin::And, mask, adjusted);
    let rem = m.bin(work, Bin::Sub, index, multiple);
    let bits = m.bin(work, Bin::Shl, rem, scale);
    let control = m.bin(work, Bin::Or, bits, hi);
    let seven = m.i32(7);
    let sixteen = m.i32(16);
    let width = s.op(
        work,
        "tertiary.i32",
        Attr::ReadNone,
        s.t.i32,
        52,
        &[seven, sixteen, control],
    );
    let m = &mut s.m;
    let user = m.bin(work, Bin::Shl, one, width);
    m.terminate(work, Term::Br(latch));
    let step = if matches!(change, Change::TwoStep) {
        two
    } else {
        one
    };
    let initial = if matches!(change, Change::LateStart) {
        one
    } else {
        zero
    };
    let initial_tick = if matches!(change, Change::NonzeroTick) {
        one
    } else {
        zero
    };
    let next = m.bin(latch, Bin::Add, index, step);
    let tick = m.bin(latch, Bin::Add, one, clock);
    m.set_phi(index, vec![(initial, start), (next, latch)]);
    m.set_phi(clock, vec![(tick, latch), (initial_tick, start)]);
    let checked = if matches!(change, Change::TestCurrent) {
        clock
    } else {
        tick
    };
    let expired = m.cmp(latch, pred::IUGE, checked, limit);
    let done = m.cmp(latch, pred::EQ, next, count);
    let combine = if matches!(change, Change::AndExit) {
        Bin::And
    } else {
        Bin::Or
    };
    let stop = m.bin(latch, combine, expired, done);
    m.terminate(
        latch,
        if matches!(change, Change::WrongEdge) {
            Term::CondBr(stop, head, exit)
        } else {
            Term::CondBr(stop, exit, head)
        },
    );
    m.terminate(exit, Term::Ret);
    Example {
        s,
        index,
        rem,
        width,
        control,
        user,
    }
}

#[test]
fn guarded_inductions_prove_exact_remainders_and_widths() {
    for cap in [1, 2, 3, 4, 5, 255, 256, 257, 511, 65535] {
        let Example {
            mut s,
            index,
            rem,
            width,
            user,
            ..
        } = example(cap, Change::None);
        let m = &mut s.m;
        assert_eq!(m.packed_bounds()[&index], cap - 1);
        assert_eq!(m.packed_width(width), None);
        assert!(m.simplify_packed_indices());
        let &Op::Bin(Bin::And, x, k) = m.op_of(rem).unwrap() else {
            panic!()
        };
        assert_eq!(x, index);
        let (_, mask) = m.int_k(k).unwrap();
        for i in 0..cap {
            assert_eq!(i & mask as u32, i % 4);
        }
        let &Op::Bin(Bin::Shl, _, w) = m.op_of(user).unwrap() else {
            panic!()
        };
        assert_eq!(m.int_k(w), Some((32, 8)));
        assert!(!m.simplify_packed_indices());
    }
}

#[test]
fn rejects_unproved_phis_entry_paths_corrections_and_latch_direction() {
    use Change::*;
    for change in [
        TwoStep,
        WrongEdge,
        LateStart,
        NonzeroTick,
        TestCurrent,
        AndExit,
        OtherShift,
        TwoEntries,
    ] {
        let Example { mut s, rem, .. } = example(256, change);
        assert!(!s.m.simplify_packed_indices());
        assert!(matches!(s.m.op_of(rem), Some(Op::Bin(Bin::Sub, ..))));
    }
    for cap in [0, 0x8000_0001, u32::MAX] {
        assert!(!example(cap, None).s.m.simplify_packed_indices());
    }
}

#[test]
fn truncating_a_high_bit_never_implies_a_byte_range() {
    let Example {
        mut s,
        index,
        rem,
        width,
        user,
        control,
    } = example(0x8000_0000, Change::None);
    let m = &mut s.m;
    assert!(m.simplify_packed_indices());
    let &Op::Bin(Bin::And, x, k) = m.op_of(rem).unwrap() else {
        panic!()
    };
    assert_eq!(x, index);
    assert_eq!(m.int_k(k), Some((32, 0x6000_0003)));
    assert_eq!(m.packed_width(width), None);
    assert!(matches!(m.op_of(user),Some(Op::Bin(Bin::Shl,_,w)) if *w==width));
    assert!(matches!(m.op_of(control), Some(Op::Bin(Bin::Or, ..))));
}
