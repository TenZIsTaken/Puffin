use super::*;
use crate::emit::shader::{Mesh, SLOT_TABLES};

struct Case {
    s: Shader,
    flat: V,
    user: V,
    row: V,
    raw: V,
    mask3: V,
    values: Vec<V>,
    condition: V,
    lane: V,
    phi: V,
    wave: V,
    counts: V,
}

fn id(v: V) -> u32 {
    let V::Inst(i) = v else { unreachable!() };
    i
}

fn args(m: &mut Module, call: V) -> &mut [V] {
    let Op::Call(_, a) = &mut m.insts[id(call) as usize].op else {
        unreachable!()
    };
    a
}

fn example(pressure: u32) -> Case {
    let mut s = Shader::new(false);
    s.threads = Some([128, 1, 1]);
    s.mesh = Some(Mesh {
        max_vertices: 128,
        max_primitives: 128,
        topology: 2,
    });
    let m = &mut s.m;
    let other = m.new_block();
    let end = m.new_block();
    let (zero, two) = (m.i32(0), m.i32(2));
    let (no, mask, three, four) = (m.bool(false), m.i8(1), m.i8(7), m.i32(4));
    let unset = m.undef(s.t.i32);
    let int_ret = m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]);
    let flat = s.op(
        0,
        "flattenedThreadIdInGroup.i32",
        Attr::ReadNone,
        s.t.i32,
        96,
        &[],
    );
    let group = s.op(0, "groupId.i32", Attr::ReadNone, s.t.i32, 94, &[zero]);
    let user = s.user_data_handle();
    let row = s.op(
        0,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[user, zero],
    );
    let dynamic = s.m.extract(0, row, 1);
    let row = s.op(
        0,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[user, dynamic],
    );
    let base = s.m.extract(0, row, 0);
    let table = s.root_srv_handle(SLOT_TABLES);
    let mut values = vec![];
    let mut index = s.m.bin(0, Bin::Add, base, group);
    let mut reads = vec![];
    for n in 0..8 {
        let bias = s.m.i32(4 * n);
        let i = s.m.bin(0, Bin::Shl, index, two);
        let i = s.m.bin(0, Bin::Add, i, bias);
        let raw = s.op(
            0,
            "rawBufferLoad.i32",
            Attr::ReadOnly,
            int_ret,
            139,
            &[table, i, unset, mask, four],
        );
        reads.push(raw);
        let word = s.m.extract(0, raw, 0);
        index = s.m.bin(0, Bin::Xor, index, word);
        values.push(index);
    }
    let handle = s.op(
        0,
        "createHandleFromHeap",
        Attr::ReadNone,
        s.t.handle,
        218,
        &[index, no, no],
    );
    let handle = s.annotate(0, handle, 11, 0);
    let mask3 = s.op(
        0,
        "rawBufferLoad.f32",
        Attr::ReadOnly,
        s.t.res_ret,
        139,
        &[handle, zero, unset, three, four],
    );
    let f = s.m.extract(0, mask3, 2);
    let condition = s.m.cmp(0, pred::NE, index, zero);
    let lane = s.m.bin(0, Bin::Add, flat, index);
    s.m.terminate(0, Term::CondBr(condition, end, other));
    let wave = s.op(
        other,
        "waveReadLaneFirst.i32",
        Attr::NoUnwind,
        s.t.i32,
        118,
        &[lane],
    );
    s.m.terminate(other, Term::Br(end));
    let phi = s.m.phi(end, s.t.i32);
    s.m.set_phi(phi, vec![(index, 0), (wave, other)]);
    let count = s.m.i32(128);
    let counts = s.op(
        end,
        "setMeshOutputCounts",
        Attr::NoUnwind,
        s.t.void,
        168,
        &[count, zero],
    );
    let mut sum = s.m.cast(end, Cast::Bitcast, f, s.t.i32);
    let inputs = (0..pressure)
        .map(|k| {
            let k = s.m.i32(k);
            s.m.bin(end, Bin::Add, flat, k)
        })
        .collect::<Vec<_>>();
    for v in inputs {
        sum = s.m.bin(end, Bin::Xor, sum, v);
    }
    sum = s.m.bin(end, Bin::Add, sum, phi);
    let col = s.m.i8(0);
    s.op(
        end,
        "storeVertexOutput.i32",
        Attr::NoUnwind,
        s.t.void,
        171,
        &[zero, zero, col, sum, flat],
    );
    s.m.terminate(end, Term::Ret);
    Case {
        s,
        flat,
        user,
        row,
        raw: reads[0],
        mask3,
        values,
        condition,
        lane,
        phi,
        wave,
        counts,
    }
}

fn declined(c: &Case, reason: &str) {
    assert_eq!(plan(&c.s).err(), Some(reason));
    assert_eq!(c.s.m.blocks.len(), 3);
}

#[test]
fn publishes_exact_bits_before_the_original_branch_and_repairs_phi_edges() {
    let mut c = example(48);
    let p = plan(&c.s).unwrap();
    assert_eq!((p.loads, p.words.len()), (9, 3));
    assert_eq!(p.lane, vec![id(c.lane)]);
    assert!(p.before.contains(&id(c.user)) && p.before.contains(&id(c.row)));
    assert!(p.leader.contains(&id(c.mask3)) && p.leader.contains(&id(c.raw)));
    let leader_defs = p.leader.clone();
    let old_peak = p.peak;
    apply(&mut c.s, p);
    let m = &c.s.m;
    let Some(Term::CondBr(test, leader, join)) = m.term(0) else {
        panic!()
    };
    assert!(matches!(m.op_of(test), Some(&Op::Cmp(pred::EQ, x, zero))
        if x == c.flat && m.int_k(zero) == Some((32, 0))));
    assert!(matches!(m.term(leader), Some(Term::Br(b)) if b == join));
    let barrier = V::Inst(m.blocks[join].body[0]);
    let &[opcode, mode] = m.call_args(barrier, "dx.op.barrier").unwrap() else {
        panic!()
    };
    assert_eq!(m.int_k(opcode), Some((32, 80)));
    assert_eq!(m.int_k(mode), Some((32, 9)));
    assert_eq!(c.s.lds_dwords, 3);
    assert_eq!(m.globals.len(), 1);
    assert_eq!(m.globals[0].space, 3);
    let Some(Term::CondBr(branch, 2, 1)) = m.term(join) else {
        panic!()
    };
    assert_ne!(branch, c.condition);
    assert!(matches!(m.op_of(branch), Some(Op::Cast(Cast::Trunc, _))));
    assert_eq!(m.blocks[join].body.last(), Some(&id(c.lane)));
    let Some(&Op::Bin(Bin::Add, flat, published)) = m.op_of(c.lane) else {
        panic!()
    };
    assert_eq!(flat, c.flat);
    assert!(matches!(m.op_of(published), Some(Op::Load(_))));
    let Some(Op::Phi(edges)) = m.op_of(c.phi) else {
        panic!()
    };
    assert_eq!(edges, &vec![(published, join), (c.wave, 1)]);
    assert_eq!(m.blocks[1].body, vec![id(c.wave)]);
    assert_eq!(m.blocks[2].body[0], id(c.counts));
    assert_eq!(
        m.call_args(c.wave, "dx.op.waveReadLaneFirst.i32").unwrap()[1],
        c.lane
    );
    for (b, block) in m.blocks.iter().enumerate() {
        if b == leader {
            continue;
        }
        for &i in block.phis.iter().chain(&block.body) {
            for_each_operand(&m.insts[i as usize].op, |v| {
                assert!(!matches!(v, V::Inst(i) if leader_defs.contains(&i)));
            });
        }
    }
    let ops = |b: usize| m.blocks[b].body.iter().map(|&i| &m.insts[i as usize].op);
    assert_eq!(
        ops(leader).filter(|op| matches!(op, Op::Store(..))).count(),
        3
    );
    assert_eq!(ops(join).filter(|op| matches!(op, Op::Load(..))).count(), 3);
    assert!(ops(leader).any(|op| matches!(op, Op::Cast(Cast::ZExt, _))));
    for b in [leader, join] {
        assert!(ops(b).any(|op| matches!(op, Op::Cast(Cast::Bitcast, _))));
        let slots = ops(b)
            .filter_map(|op| match op {
                Op::Gep(_, V::Global(0), args) => m.int_k(args[1]),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(slots, [(32, 0), (32, 1), (32, 2)]);
    }
    assert!(m.peak_live_scalars() <= old_peak);
    assert!(m.write().starts_with(b"BC\xC0\xDE"));
    assert!(plan(&c.s).is_err());
}

#[test]
fn rejects_varying_reads_handles_and_unproved_uniformity() {
    let mut c = example(48);
    args(&mut c.s.m, c.raw)[2] = c.flat;
    declined(&c, "entry operation");

    let mut c = example(48);
    let handle = args(&mut c.s.m, c.mask3)[1];
    let create = args(&mut c.s.m, handle)[1];
    let yes = c.s.m.bool(true);
    args(&mut c.s.m, create)[3] = yes;
    declined(&c, "entry operation");

    let mut c = example(48);
    c.s.op(
        0,
        "waveReadLaneFirst.i32",
        Attr::NoUnwind,
        c.s.t.i32,
        118,
        &[c.flat],
    );
    declined(&c, "entry operation");

    let mut c = example(48);
    let undef = c.s.m.undef(c.s.t.i32);
    c.s.m.bin(0, Bin::Add, c.values[0], undef);
    declined(&c, "entry operation");
}

#[test]
fn rejects_status_missing_component_changed_load_shape_and_escaping_tuple() {
    for component in [3, 4] {
        let mut c = example(48);
        c.s.m.extract(0, c.mask3, component);
        declined(&c, "entry operation");
    }
    let mut c = example(48);
    let zero = c.s.m.i32(0);
    args(&mut c.s.m, c.raw)[3] = zero;
    declined(&c, "entry operation");

    let mut c = example(48);
    c.s.m.extract(1, c.raw, 0);
    declined(&c, "escaping tuple");
}

#[test]
fn rejects_barriers_uav_storage_other_stages_and_entry_backedges() {
    let mut c = example(48);
    let mode = c.s.m.i32(9);
    c.s.op(1, "barrier", Attr::NoDuplicate, c.s.t.void, 80, &[mode]);
    declined(&c, "effect");

    let mut c = example(48);
    c.s.annotate(1, c.user, 11 | 0x1000, 0);
    declined(&c, "UAV annotation");

    let mut c = example(48);
    c.s.lds_dwords = 1;
    c.s.lds();
    declined(&c, "stage or storage");

    let mut c = example(48);
    c.s.threads = Some([64, 1, 1]);
    declined(&c, "stage or storage");
    c.s.threads = Some([128, 1, 1]);
    c.s.mesh = None;
    declined(&c, "stage or storage");

    let mut c = example(48);
    c.s.m.terminate(1, Term::Br(0));
    declined(&c, "entry edge");

    let mut c = example(48);
    let zero = c.s.m.i32(0);
    c.s.op(
        1,
        "setMeshOutputCounts",
        Attr::NoUnwind,
        c.s.t.void,
        168,
        &[zero, zero],
    );
    declined(&c, "counts");
}

#[test]
fn rejects_expensive_transfers_and_higher_live_pressure() {
    let mut c = example(48);
    for &v in &c.values {
        c.s.m.bin(1, Bin::Add, v, c.flat);
    }
    declined(&c, "work or payload");
    declined(&example(0), "pressure");
}
