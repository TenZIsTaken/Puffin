use super::*;
use crate::emit::shader::Mesh;

#[cfg(all(windows, feature = "host"))]
#[path = "device_tests.rs"]
mod device;

struct Fixture {
    s: Shader,
    words: Vec<UserData>,
    cb: u32,
    zero: V,
    source: V,
    raw: Vec<u32>,
    other: u32,
    body: usize,
    ptr: V,
}

fn body_args(s: &mut Shader, id: u32) -> &mut [V] {
    let Op::Call(_, args) = &mut s.m.insts[id as usize].op else {
        unreachable!()
    };
    args
}

fn cb_word(s: &mut Shader, h: V, row: V, column: u32) -> V {
    let read = s.op(
        s.entry,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[h, row],
    );
    s.m.extract(s.entry, read, column)
}

fn fixture(keys: &[u32], padded: bool, repeat: bool) -> Fixture {
    let mut s = Shader::new(false);
    s.mesh = Some(Mesh {
        max_vertices: 3,
        max_primitives: 1,
        topology: 2,
    });
    let mut words = vec![
        UserData {
            index: 0,
            slot: 4,
            root: RootType::Table,
            dword: 0,
        },
        UserData {
            index: 1,
            slot: 0,
            root: RootType::Other(USER_ZERO),
            dword: 0,
        },
    ];
    if !padded {
        words.push(UserData {
            index: 2,
            slot: 3,
            root: RootType::Constants,
            dword: 0,
        });
    }
    words.push(UserData {
        index: words.len() as u32,
        slot: 4,
        root: RootType::Other(USER_INDEXED_SRV),
        dword: 0,
    });
    s.user_data = words.len() as u32;
    let (n, one) = (s.m.i32(0), s.m.i32(1));
    let (two, five) = (s.m.i32(2), s.m.i32(5));
    let entry = s.entry;
    let body = s.m.new_block();
    let exit = s.m.new_block();
    let table = s.root_srv_handle(SLOT_TABLES);
    let user = s.user_data_handle();
    let cb = inst(user).unwrap();
    // Simulate finish's initial annotation. Keep a different CBV with this
    // exact same interned property constant.
    let fields = [s.m.i32(13), s.m.i32(16)];
    let props = s.m.aggregate(s.t.props, &fields);
    body_args(&mut s, cb)[2] = props;
    let other = inst(s.root_cbv_handle(7)).unwrap();
    body_args(&mut s, other)[2] = props;
    let zero = cb_word(&mut s, user, n, 1);
    let source = cb_word(&mut s, user, zero, 0);
    s.op(
        entry,
        "setMeshOutputCounts",
        Attr::NoUnwind,
        s.t.void,
        168,
        &[one, one],
    );
    let ptr = s.m.global("out", s.t.i32, 3);
    s.m.terminate(entry, Term::Br(body));
    let mask = s.m.i8(1);
    let align = s.m.i32(4);
    let undef = s.m.undef(s.t.i32);
    let ty = s.m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]);
    let mut raw = Vec::new();
    for &k in keys {
        let shr = s.m.bin(body, Bin::LShr, source, five);
        let base = s.m.bin(body, Bin::Shl, shr, two);
        let offset = s.m.i32(k * 4);
        let at = if k == 0 {
            base
        } else {
            s.m.bin(body, Bin::Add, base, offset)
        };
        let v = s.op(
            body,
            "rawBufferLoad.i32",
            Attr::ReadOnly,
            ty,
            139,
            &[table, at, undef, mask, align],
        );
        // Construct the post-opt fixture, matching the actual fixed addresses.
        // Shader::op inserts a umin at lowering time. Its survival must veto
        // projection, so also exercise it explicitly in the rejection tests.
        let raw_id = inst(v).unwrap();
        let clamp = body_args(&mut s, raw_id)[2];
        let args = s.m.call_args(clamp, "dx.op.binary.i32").unwrap();
        assert_eq!(literal(&s.m, args[0]), Some(40));
        assert_eq!(args[1], at);
        assert_eq!(literal(&s.m, args[2]), Some(0x7fff_ffc0));
        body_args(&mut s, raw_id)[2] = at;
        s.m.blocks[body].body.retain(|&id| V::Inst(id) != clamp);
        raw.push(raw_id);
        let word = s.m.extract(body, v, 0);
        s.m.store(body, ptr, word);
    }
    if repeat {
        let cond = s.m.cmp(body, super::super::pred::NE, source, n);
        s.m.terminate(body, Term::CondBr(cond, body, exit));
        s.m.store(exit, ptr, source);
    } else {
        s.m.terminate(body, Term::Br(exit));
    }
    s.m.terminate(exit, Term::Ret);
    Fixture {
        s,
        words,
        cb,
        zero,
        source,
        raw,
        other,
        body,
        ptr,
    }
}

fn decline(mut f: Fixture, cost: u32) {
    let snapshot = |s: &Shader| {
        format!(
            "{:?} {:?} {:?} {}",
            s.m.insts, s.m.blocks, s.m.consts, s.user_data
        )
    };
    let before = snapshot(&f.s);
    assert_eq!(project(&mut f.s, &f.words, cost), None);
    assert_eq!(before, snapshot(&f.s));
}

#[test]
fn replaces_only_the_matched_read_preserving_dynamic_row_and_effects() {
    let mut f = fixture(&[11, 0, 11, 0, 11, 0, 11, 0, 11], false, false);
    let stores = |s: &Shader| {
        s.m.blocks[f.body]
            .body
            .iter()
            .filter_map(|&id| {
                let Op::Store(p, v) = s.m.insts[id as usize].op else {
                    return None;
                };
                Some((id, p, v))
            })
            .collect::<Vec<_>>()
    };
    let before = stores(&f.s);
    let props = body_args(&mut f.s, f.other)[2];
    assert_eq!(project(&mut f.s, &f.words, 9), Some(vec![(4, 11), (4, 0)]));
    assert_eq!(f.s.user_data, 6);
    assert_eq!(stores(&f.s), before);
    assert_eq!(body_args(&mut f.s, f.other)[2], props);
    let fields = [f.s.m.i32(13), f.s.m.i32(32)];
    let new = f.s.m.aggregate(f.s.t.props, &fields);
    assert_eq!(body_args(&mut f.s, f.cb)[2], new);
    for (i, &id) in f.raw.iter().enumerate() {
        let m = &f.s.m;
        let raw = V::Inst(id);
        let args = m.call_args(raw, "dx.op.cbufferLoadLegacy.i32").unwrap();
        assert_eq!(args[1], V::Inst(f.cb));
        let &Op::Bin(Bin::Add, row, z) = m.op_of(args[2]).unwrap() else {
            panic!()
        };
        assert_eq!(literal(m, row), Some(1));
        assert_eq!(z, f.zero);
        let (_, ptr, word) = before[i];
        assert_eq!(ptr, f.ptr);
        assert!(
            matches!(*m.op_of(word).unwrap(), Op::Extract(v, lane) if v == raw && lane == i as u32 % 2)
        );
    }
    decline(f, 9);
}

#[test]
fn uses_unpadded_end_and_rounded_cost() {
    let mut f = fixture(&[9; 8], true, false);
    assert_eq!(project(&mut f.s, &f.words, 28), Some(vec![(4, 9)]));
    assert_eq!(f.s.user_data, 4);
    decline(fixture(&[9; 8], false, false), 25);
    decline(fixture(&[9; 8], false, false), 4);
    decline(fixture(&[9; 7], false, false), 9);
    decline(fixture(&[9; MAX_READS + 1], false, false), 9);
}

#[test]
fn declines_status_aliases_bad_metadata_and_nonmesh() {
    for mutation in 0..8 {
        let mut f = fixture(&[9; 9], false, false);
        match mutation {
            0 => {
                f.s.m.extract(f.body, V::Inst(f.raw[0]), 4);
            }
            1 => {
                f.s.m.extract(f.body, V::Inst(f.raw[0]), 0);
            }
            2 => f.words[1].root = RootType::Constants,
            3 => f.words[2].index = 3,
            4 => f.words[0].dword = 1,
            5 => f.words[2].root = RootType::Other(USER_ZERO),
            6 => f.words[3].root = RootType::Constants,
            _ => f.s.mesh = None,
        }
        decline(f, 9);
    }
}

#[test]
fn rejects_mixed_addressing_wrong_shifts_misalignment_and_bounds() {
    for mutation in 0..9 {
        let mut f = fixture(&[9; 9], false, false);
        let id = f.raw[0];
        let old = body_args(&mut f.s, id)[2];
        let &Op::Bin(_, shifted, _) = f.s.m.op_of(old).unwrap() else {
            panic!()
        };
        let bad = f.s.m.i32(3);
        match mutation {
            0 => body_args(&mut f.s, id)[2] = f.source,
            1 => body_args(&mut f.s, id)[3] = bad,
            2 => body_args(&mut f.s, id)[5] = bad,
            3 => f.s.m.insts[inst(old).unwrap() as usize].op = Op::Bin(Bin::Add, shifted, f.source),
            4 => f.s.m.insts[inst(old).unwrap() as usize].op = Op::Bin(Bin::Add, shifted, bad),
            5 => f.s.m.insts[inst(shifted).unwrap() as usize].op = Op::Bin(Bin::Shl, f.source, bad),
            6 => {
                let past = f.s.m.i32(LIST_MOST * 4);
                f.s.m.insts[inst(old).unwrap() as usize].op = Op::Bin(Bin::Add, shifted, past);
            }
            7 => {
                let clamp = id - 1;
                assert!(
                    f.s.m
                        .call_args(V::Inst(clamp), "dx.op.binary.i32")
                        .is_some()
                );
                let body = &mut f.s.m.blocks[f.body].body;
                let pos = body.iter().position(|&v| v == id).unwrap();
                body.insert(pos, clamp);
                body_args(&mut f.s, id)[2] = V::Inst(clamp);
            }
            _ => {
                let &Op::Extract(cb, _) = f.s.m.op_of(f.source).unwrap() else {
                    panic!()
                };
                body_args(&mut f.s, inst(cb).unwrap())[2] = bad;
            }
        }
        decline(f, 9);
    }
}

#[test]
fn preserves_a_shared_helper_and_declines_extra_backedge_pressure() {
    let mut f = fixture(&[5; 8], false, false);
    let used = body_args(&mut f.s, f.raw[0])[2];
    f.s.m.store(f.body, f.ptr, used);
    // Check deletion separately from the pressure guard.
    let tree = f.s.m.dominator_tree();
    let uses = Uses::gather(&f.s.m, &tree).unwrap();
    let table = inst(f.s.root_srvs[0].1).unwrap();
    let input = inputs(&f.s, &uses, f.cb, &f.words, 1).unwrap();
    let reads = sites(&f.s, &tree, &uses, &input, table).unwrap();
    let trial = changes(&reads, &[(4, 5)], 4, &uses).unwrap();
    assert_eq!(trial.dead.len(), 21);
    assert!(!trial.dead.contains(&inst(used).unwrap()));
    let f = fixture(&[9; 8], false, true);
    let tree = f.s.m.dominator_tree();
    let uses = Uses::gather(&f.s.m, &tree).unwrap();
    let input = inputs(&f.s, &uses, f.cb, &f.words, 1).unwrap();
    let table = inst(f.s.root_srvs[0].1).unwrap();
    let reads = sites(&f.s, &tree, &uses, &input, table).unwrap();
    let trial = changes(&reads, &[(4, 9)], 4, &uses).unwrap();
    let before = pressure(&f.s, &tree, &uses, input.zero, &Changes::default()).unwrap();
    let after = pressure(&f.s, &tree, &uses, input.zero, &trial).unwrap();
    assert_eq!(after.tails, vec![before.tails[0] + 1]);
    decline(f, 9);
}
