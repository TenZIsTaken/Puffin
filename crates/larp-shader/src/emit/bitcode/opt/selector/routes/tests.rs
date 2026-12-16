use super::*;

fn fixture(diamond: bool) -> (Module, Plan) {
    let mut m = Module::default();
    let ty = m.int(32);
    let entry = m.new_block();
    let first = m.new_block();
    let join = m.new_block();
    let input = m.global("input", ty, 3);
    let out = m.global("out", ty, 3);
    let key = m.load(entry, input);
    let word = m.load(entry, input);
    let V::Inst(phi) = word else { panic!() };
    m.terminate(entry, Term::Br(first));
    let mut head = first;
    let mut carrier = key;
    let mut edges = Vec::new();
    let zero = m.i32(0);
    for mask in [1, 2, 8, 16] {
        let bits = m.i32(mask);
        let check = m.bin(head, Bin::And, bits, word);
        let c = m.cmp(head, pred::EQ, bits, check);
        if diamond {
            let yes = m.new_block();
            let no = m.new_block();
            let merge = m.new_block();
            m.terminate(head, Term::CondBr(c, yes, no));
            m.terminate(yes, Term::Br(merge));
            m.terminate(no, Term::Br(merge));
            let next = m.phi(merge, ty);
            m.set_phi(next, vec![(zero, yes), (carrier, no)]);
            carrier = next;
            head = merge;
        } else {
            carrier = m.select(head, c, zero, carrier);
        }
        let hit = m.new_block();
        let miss = m.new_block();
        m.terminate(head, Term::CondBr(c, hit, miss));
        m.terminate(hit, Term::Br(join));
        edges.push((carrier, hit));
        head = miss;
    }
    m.store(head, out, carrier);
    m.terminate(head, Term::Br(join));
    edges.push((key, head));
    let p = m.phi(join, ty);
    m.set_phi(p, edges);
    m.store(join, out, p);
    m.terminate(join, Term::Ret);
    (
        m,
        Plan {
            head: entry,
            join: entry,
            phi,
            key,
            cases: 26,
            table: std::array::from_fn(|i| i as u32),
        },
    )
}

#[test]
fn zero_on_hits_and_preserve_the_external_value_on_misses() {
    for diamond in [false, true] {
        let (mut m, p) = fixture(diamond);
        let r = plan(&m, &p).unwrap();
        assert_eq!(r.output.len(), 1);
        assert_eq!(r.output[0].1, Expr::Integer(0));
        assert_eq!(r.fallback.len(), 1);
        assert_eq!(r.fallback[0].1, Expr::Value(p.key));
        for i in 0..32 {
            assert_eq!(r.include & (1u32 << i) != 0, i & 27 != 0);
        }
        let mut changes = Vec::new();
        let (head, miss, join) = (r.head, r.miss, r.join);
        r.apply(&mut m, p.key, V::Inst(p.phi), &mut changes);
        let mut replacements = vec![None; m.insts.len()];
        for (id, v) in changes {
            replacements[id as usize] = Some(v);
        }
        m.rewrite_values(&replacements);
        m.drop_dead();
        assert_eq!(m.reached().into_iter().filter(|b| *b).count(), 4);
        assert!(matches!(m.blocks[head].term,Some(Term::CondBr(_,a,b)) if a==join && b==miss));
        let Op::Store(_, v) = m.insts[m.blocks[miss].body[0] as usize].op else {
            panic!()
        };
        assert_eq!(v, p.key);
        let out = m.blocks[join].phis[0];
        assert_eq!(edge(&m, out, miss), Some(p.key));
        assert_eq!(literal(&m, edge(&m, out, head).unwrap()), Some(0));
    }
}

#[test]
fn no_mask_guess_or_effect_elision_on_partial_matches() {
    let (mut m, p) = fixture(true);
    let r = plan(&m, &p).unwrap();
    let id = r.output[0].0;
    let one = m.i32(1);
    let Op::Phi(edges) = &mut m.insts[id as usize].op else {
        panic!()
    };
    edges[0].0 = one;
    // This is expressible as word & 1.
    let expr = plan(&m, &p).unwrap().output[0].1;
    assert_eq!(expr, Expr::Mask(1));
    let three = m.i32(3);
    let Op::Phi(edges) = &mut m.insts[id as usize].op else {
        panic!()
    };
    edges[0].0 = three;
    assert!(plan(&m, &p).is_none());
    let (mut m, p) = fixture(false);
    let r = plan(&m, &p).unwrap();
    m.store(r.hits[1], V::Global(1), p.key);
    assert!(plan(&m, &p).is_none());
}

#[test]
fn reject_live_uses_after_paths_reconverge() {
    for diamond in [false, true] {
        let (mut m, p) = fixture(diamond);
        let r = plan(&m, &p).unwrap();
        let Some(Term::CondBr(cond, _, _)) = m.blocks[r.head].term else {
            panic!()
        };
        m.select(r.join, cond, p.key, p.key);
        assert!(plan(&m, &p).is_none());
    }
}
