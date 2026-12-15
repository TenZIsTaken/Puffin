use super::*;

#[path = "indexed_links_tests.rs"]
mod links;

#[cfg(all(windows, feature = "host"))]
#[path = "indexed_srvs_gpu_tests.rs"]
mod gpu;

#[test]
fn capacity_counts_a_whole_bundle_once() {
    assert!(fits(1, 4, 3, 3));
    assert!(!fits(2, 4, 3, 3));
    assert!(fits(4, 4, 4, 0));
    assert!(!fits(4, 4, 4, 2));
    assert!(fits(2, 20, 18, 18));
    assert!(!fits(0, 0, 4, 0));
    assert!(!fits(63, 64, 2, 0));
    assert!(crate::SWITCHES.contains(&"LARP_INDEXED_SRVS"));
}

fn input(index: u32, root: RootType) -> UserData {
    UserData {
        index,
        slot: 0,
        root,
        dword: 0,
    }
}

#[test]
fn a_sparse_bundle_keeps_its_registers_shapes_and_dynamic_row() {
    let mut s = Shader::new(true);
    let handles = [
        s.table_srv_handle(7, (2, 0x405)),
        s.table_srv_handle(2, (11, 0)),
        s.table_srv_handle(4, (10, 0x409)),
    ];
    let table = [(2, 3, 15, 11), (4, 3, 7, 10), (7, 8, 14, 0x82)];
    let mut words = vec![input(0, ZERO)];
    s.user_data = 1;
    assert!(s.index_table_srvs(&mut words, &table, 2, 4, true, false));
    assert!(s.table_srvs.is_empty());
    assert_eq!(s.flags & flags::RAW_BUFFERS, 0);
    assert_eq!(s.user_data, 4);
    assert_eq!(
        words[1..]
            .iter()
            .map(|u| (u.index, u.slot, u.dword))
            .collect::<Vec<_>>(),
        [(1, 3, 2), (2, 3, 4), (3, 8, 7)]
    );
    // Decode each live handle independently of the lookup order.
    let m = &s.m;
    let pos = |i| {
        m.blocks[s.entry]
            .body
            .iter()
            .position(|&id| id == i)
            .unwrap()
    };
    for (handle, expected) in handles.into_iter().zip([3, 1, 2]) {
        let V::Inst(h) = handle else { panic!() };
        let Op::Call(_, a) = &m.insts[h as usize].op else {
            panic!()
        };
        let V::Inst(raw) = a[1] else { panic!() };
        let Op::Call(f, b) = &m.insts[raw as usize].op else {
            panic!()
        };
        assert_eq!(m.funcs[*f as usize].name, "dx.op.createHandleFromHeap");
        assert_eq!(m.int_value(b[0]), Some(218));
        assert_eq!(m.int_value(b[2]), Some(0));
        assert_eq!(m.int_value(b[3]), Some(0));
        let V::Inst(word) = b[1] else { panic!() };
        let Op::Extract(V::Inst(load), lane) = m.insts[word as usize].op else {
            panic!()
        };
        assert_eq!(lane, expected);
        let Op::Call(_, args) = &m.insts[load as usize].op else {
            panic!()
        };
        let V::Inst(add) = args[2] else { panic!() };
        let Op::Bin(Bin::Add, row, V::Inst(z)) = m.insts[add as usize].op else {
            panic!()
        };
        assert_eq!(m.int_value(row), Some(0));
        assert!(matches!(m.insts[z as usize].op, Op::Extract(_, 0)));
        assert!(
            [z, add, load, word, raw, h]
                .map(pos)
                .windows(2)
                .all(|a| a[0] < a[1])
        );
    }
}

#[test]
fn keep_a_sparse_bundle_and_move_its_independent_prefix() {
    let mut s = Shader::new(false);
    let bound = s.table_srv_handle(2, (11, 0));
    let other = s.table_srv_handle(7, (2, 0x409));
    s.table_srv_handle(0, (11, 0));
    let tables = [(0, 4, 3, 11), (2, 1, 7, 11), (7, 1, 8, 2)];
    let mut words = vec![input(0, RootType::Constants), input(1, RootType::Constants)];
    s.user_data = 2;
    assert!(!s.index_table_srvs(&mut words, &tables, 2, 4, false, false));
    assert!(s.index_table_srvs(&mut words, &tables, 2, 4, false, true));
    assert_eq!(s.table_srvs.len(), 2);
    assert_eq!(s.table_srvs[0].3, bound);
    assert_eq!(s.table_srvs[1].3, other);
    assert_ne!(s.flags & flags::RAW_BUFFERS, 0);
    assert_eq!(words[2].dword, INDEXED_KEEP_BUNDLE);
    #[cfg(feature = "host")]
    {
        let mut host = crate::emit::HostShader {
            user_data: words,
            promoted_table_srvs: tables.to_vec(),
            promoted_bundle: 2,
            ..crate::emit::host::stub_ps()
        };
        assert_eq!(host.indexed_srv_inputs().unwrap().len(), 1);
        assert_eq!(host.bundle_range(), Some((2, 6)));
        assert!(host.table_srv_split().0.is_empty());
        assert_eq!(host.root_dwords(), 5);
        host.user_data[2].dword = 0;
        assert!(host.indexed_srv_inputs().is_none());
        host.user_data[2].dword = INDEXED_KEEP_BUNDLE;
        host.promoted_bundle = 0;
        assert!(host.indexed_srv_inputs().is_none());
    }
}

#[test]
fn keep_the_raw_flag_for_a_remaining_binding() {
    for binding in 0..3 {
        let mut s = Shader::new(false);
        s.table_srv_handle(3, (11, 0));
        match binding {
            0 => s.root_srv_handle(1),
            1 => s.root_uav_handle(2),
            _ => s.table_uav_handle(0, (11, 0)),
        };
        s.user_data = 1;
        let mut words = vec![input(0, RootType::Constants)];
        assert!(s.index_table_srvs(&mut words, &[(3, 4, 1, 11)], 0, 4, false, false));
        assert_ne!(s.flags & flags::RAW_BUFFERS, 0);
    }
}

#[test]
fn partial_layout_or_unknown_producer_never_mutates_the_stage() {
    for case in 0..6 {
        let mut s = Shader::new(false);
        s.table_srv_handle(0, (2, 0x409));
        s.table_srv_handle(1, (11, 0));
        let mut table = [(0, 3, 11, 2), (1, 4, 17, 11)];
        s.user_data = 1;
        let mut words = vec![input(0, RootType::Constants)];
        match case {
            0 => table[1].0 = 2,
            1 => table[1].0 = 0,
            2 => table[1].3 = 7,
            3 => words[0].root = ZERO,
            4 => s.table_srvs[1].3 = s.m.i32(1),
            _ => words[0].root = INDEX,
        }
        let before = (
            words.clone(),
            s.table_srvs.clone(),
            s.m.inst_count(),
            s.flags,
        );
        assert!(!s.index_table_srvs(&mut words, &table, 0, 4, false, false));
        assert_eq!((words, s.table_srvs, s.m.inst_count(), s.flags), before);
    }
}
