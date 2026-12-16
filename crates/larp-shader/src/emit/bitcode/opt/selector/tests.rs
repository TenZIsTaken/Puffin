use super::*;

fn chain(mask: u32, n: usize) -> Module {
    let mut m = Module::default();
    let word = m.int(32);
    let mut head = m.new_block();
    let join = m.new_block();
    let input = m.global("input", word, 3);
    let result = m.global("result", word, 3);
    let raw = m.load(head, input);
    let mask = m.i32(mask);
    let key = m.bin(head, Bin::And, raw, mask);
    let mut edges = Vec::new();
    for i in 0..n {
        let leaf = m.new_block();
        let next = m.new_block();
        let label = m.i32(i as u32);
        let c = m.cmp(head, pred::NE, label, key);
        m.terminate(head, Term::CondBr(c, next, leaf));
        let v = m.i32(0x8000_2000 ^ (i as u32 * 13));
        edges.push((v, leaf));
        m.terminate(leaf, Term::Br(join));
        head = next;
    }
    let (k1, k2) = (m.i32(29), m.i32(30));
    let a = m.cmp(head, pred::NE, k1, key);
    let b = m.cmp(head, pred::NE, k2, key);
    let either = m.bin(head, Bin::And, a, b);
    let k = m.i32(u32::MAX);
    let tail = m.select(head, either, k, k1);
    edges.push((tail, head));
    edges.reverse();
    m.terminate(head, Term::Br(join));
    let p = m.phi(join, word);
    m.set_phi(p, edges);
    m.store(join, result, p);
    m.terminate(join, Term::Ret);
    m
}

#[test]
fn exact_for_all_masked_keys_even_with_negative_words_and_reordered_phi() {
    for n in 16..=31 {
        let mut m = chain(31, n);
        let p = plan(&m).unwrap();
        for i in 0..32 {
            let expected = if i < n {
                0x8000_2000 ^ (i as u32 * 13)
            } else if matches!(i, 29 | 30) {
                29
            } else {
                u32::MAX
            };
            assert_eq!(p.table[i], expected);
        }
        let key = p.key;
        p.apply(&mut m, false);
        assert!(plan(&m).is_none());
        assert_eq!(m.reached().into_iter().filter(|b| *b).count(), 2);
        assert!(m.blocks[1].phis.is_empty());
        let &[store] = m.blocks[1].body.as_slice() else {
            panic!()
        };
        let Op::Store(_, load) = m.insts[store as usize].op else {
            panic!()
        };
        let Some(Op::Load(ptr)) = m.op_of(load) else {
            panic!()
        };
        let Some(Op::Gep(_, V::Global(id), indices)) = m.op_of(*ptr) else {
            panic!()
        };
        assert_eq!(m.globals[*id as usize].name, NAME);
        assert!(m.globals[*id as usize].init.is_some());
        assert_eq!(indices[1], key);
    }
}

#[test]
fn foreign_paths_and_unbounded_keys_rejected() {
    for (mask, count) in [(30, 26), (63, 26), (31, 15), (31, 32)] {
        assert!(plan(&chain(mask, count)).is_none());
    }
    let mut m = chain(31, 26);
    m.blocks[3].term = m.blocks[0].term;
    assert!(plan(&m).is_none());
    let mut m = chain(31, 26);
    m.blocks[4].term = Some(Term::Br(7));
    assert!(plan(&m).is_none());
    let mut m = chain(31, 26);
    let _ = m.phi(1, m.type_of(V::Global(0)));
    assert!(plan(&m).is_none());
}

#[test]
fn any_extra_effect_or_shared_selector_value_refuses_the_entire_transform() {
    for b in [2, 3, 53] {
        let mut m = chain(31, 26);
        let n = m.i32(13);
        m.store(b, V::Global(1), n);
        assert!(plan(&m).is_none());
    }
    let mut m = chain(31, 26);
    let id = m.blocks[0].body.last().copied().unwrap();
    let t = m.i32(4);
    let f = m.i32(8);
    m.select(1, V::Inst(id), t, f);
    assert!(plan(&m).is_none());
    let mut m = chain(31, 26);
    let phi = m.blocks[1].phis[0];
    let Op::Phi(edges) = &mut m.insts[phi as usize].op else {
        panic!()
    };
    edges[0].1 = edges[1].1;
    assert!(plan(&m).is_none());
}
