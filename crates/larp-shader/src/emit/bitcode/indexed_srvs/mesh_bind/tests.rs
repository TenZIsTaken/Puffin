use super::*;
use crate::emit::bitcode::Term;

const TABLES: [(u8, u8, u32, u8); 3] = [(0, 1, 2, 11), (1, 0, 27, 11), (2, 0, 16, 11)];

fn sample(n: u32, counts: [u32; 3], connected: bool) -> (Shader, Vec<UserData>) {
    let mut s = Shader::new(false);
    s.user_data = n;
    let body = s.m.new_block();
    let exit = s.m.new_block();
    s.m.terminate(s.entry, Term::Br(if connected { body } else { exit }));
    s.m.terminate(exit, Term::Ret);
    let condition = s.m.bool(false);
    s.m.terminate(body, Term::CondBr(condition, body, exit));
    let ret = s.m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]);
    let undef = s.m.undef(s.t.i32);
    let mask = s.m.i8(1);
    let align = s.m.i32(4);
    for reg in [2u8, 0, 1] {
        let view = s.table_srv_handle(reg, (11, 0));
        for i in 0..counts[reg as usize] {
            let at = s.m.i32(4 * i);
            s.op(body, "rawBufferLoad.i32", Attr::ReadOnly, ret, 139, &[view, at, undef, mask, align]);
        }
    }
    let words = (0..n).map(|index| UserData {
        index, slot: 1, root: if index == 0 { ZERO } else { RootType::Table }, dword: index,
    }).collect();
    (s, words)
}

#[test]
fn keep_a_hot_prefix_and_shift_the_remaining_words_without_renumbering_views() {
    for (counts, expected) in [([8, 4, 2], 2), ([13, 1, 7], 1), ([3, 60, 60], 0), ([7, 8, 9], 3)] {
        let (mut s, mut words) = sample(6, counts, true);
        let before = words.clone();
        let changed = s.index_partition(&mut words, &TABLES, 0, 12, true, true, true);
        assert_eq!(changed, expected != 3);
        assert_eq!(s.m.loop_raw_count as usize, expected);
        assert_eq!(s.user_data as usize, 6 + 3 - expected);
        assert_eq!(&words[..6], before);
        assert_eq!(s.table_srvs.len(), expected);
        for i in 0..3 {
            if i < expected {
                assert!(s.promoted_binding(i as u8, 11).is_some());
            } else {
                let w = words[6 + i - expected];
                assert_eq!(w.root, INDEX);
                assert_eq!(w.dword, i as u32 | ((expected as u32) << 9));
                assert_eq!(w.index as usize, 6 + i - expected);
                assert_eq!(w.slot, TABLES[i].1);
            }
        }
    }
}

#[test]
fn never_cherry_pick_a_bundled_member_or_an_unreachable_use() {
    for (bundle, connected, expected) in [(2, true, 1), (3, true, 0), (0, false, 0)] {
        let (mut s, mut words) = sample(6, [14, 14, 14], connected);
        assert!(s.index_partition(&mut words, &TABLES, bundle, 12, true, true, true));
        assert_eq!(s.m.loop_raw_count, expected);
        assert_eq!(s.table_srvs.len(), usize::from(expected));
    }
}

#[test]
fn regroup_only_after_admission_preserving_all_handles() {
    assert!(crate::SWITCHES.contains(&"LARP_MESH_BIND"));
    let (s, words) = sample(6, [6, 4, 2], true);
    let handles = s.table_srvs.clone();
    for (arm, count) in [(Layout::Singles, 0), (Layout::Bundle, 3)] {
        assert_eq!(s.select_loop_tables(arm, &words, &TABLES, 0, 12, true), Some(count));
        assert_eq!(s.table_srvs, handles);
        assert_eq!(s.user_data, 6);
        for (bundle, original, dynamic) in [(2, 12, true), (0, 12, false), (0, 8, true)] {
            assert_eq!(s.select_loop_tables(arm, &words, &TABLES, bundle, original, dynamic), None);
        }
        for wrong in [(2, 0, 16, 10), (3, 0, 16, 11), (2, 1, 2, 11)] {
            let mut tables = TABLES;
            tables[2] = wrong;
            assert_eq!(s.select_loop_tables(arm, &words, &tables, 0, 12, true), None);
        }
    }
}

#[test]
fn sparse_or_unreachable_reads_and_larger_roots_stay_adaptive() {
    for (width, uses, connected) in [
        (6, [6, 4, 1], true), (6, [3, 4, 4], true), (6, [8, 8, 8], false), (5, [8, 8, 8], true),
    ] {
        let (s, words) = sample(width, uses, connected);
        assert_eq!(s.select_loop_tables(Layout::Bundle, &words, &TABLES, 0, 12, true), None);
    }
}
