use super::*;

fn usage(stage: HwStage, size: u32, zero: u32, dynamic: u64) -> InlineUsage {
    InlineUsage {
        stage,
        image: Image {
            size,
            zero,
            dynamic,
        },
        source: [1; 32],
        selected: [2; 32],
    }
}

fn sample() -> [InlineUsage; 2] {
    [
        usage(HwStage::Ms, 6, 4, 0x2f),
        usage(HwStage::Ps, 5, 2, 0x1a),
    ]
}

#[test]
fn exact_moves_copy_both_bootstraps_and_omit_dead_words() {
    let [m, p] = sample();
    let plan = pack_inline(&m, &p).unwrap();
    assert_eq!(plan.width(), 12);
    assert_eq!(plan.widths(), [8, 8]);
    assert_eq!(
        plan.moves(0),
        &[(0, 0), (1, 1), (2, 2), (3, 3), (4, 7), (5, 6)]
    );
    assert_eq!(plan.moves(1), &[(1, 4), (2, 9), (3, 5), (4, 8)]);
    let p = usage(HwStage::Ps, 9, 2, 0x1fa);
    for m in [m, usage(HwStage::Ms, 8, 5, 0xdf)] {
        let plan = pack_inline(&m, &p).unwrap();
        assert_eq!(plan.widths(), [8, 12]);
        assert_eq!(plan.width(), 16);
    }
}

#[test]
fn masks_stay_disjoint_and_dynamic_rows_never_split() {
    let mut state = 0x612c92a4c10451e7u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for n in 1..=15 {
        for _ in 0..128 {
            let mut gen_stage = |stage, limit: u32| {
                let size = limit - (next() % 3) as u32;
                let zero = (next() % u64::from(size)) as u32;
                let mask = ((1u64 << size) - 1) ^ (1u64 << zero);
                let active = next() & mask;
                usage(stage, size, zero, if active == 0 { mask } else { active })
            };
            let ms = gen_stage(HwStage::Ms, n * 4);
            let ps = gen_stage(HwStage::Ps, (16 - n) * 4);
            let plan = pack_inline(&ms, &ps).unwrap();
            assert_eq!(Some(&plan), pack_inline(&ms, &ps).as_ref());
            assert_eq!(plan.widths().into_iter().sum::<u32>(), 64);
            assert!(plan.width() <= 64 && plan.width().is_multiple_of(4));
            let mut written = 0u64;
            for (stage, image) in [ms.image, ps.image].into_iter().enumerate() {
                let mut srcs = 0u64;
                let mut rows = [None; 16];
                for &(src, dst) in plan.moves(stage) {
                    assert!(u32::from(dst) < plan.width());
                    assert_eq!(written & (1u64 << dst), 0);
                    assert_eq!(srcs & (1u64 << src), 0);
                    written |= 1u64 << dst;
                    srcs |= 1u64 << src;
                    if u32::from(src) != image.zero {
                        let row = &mut rows[usize::from(src / 4)];
                        if let Some(prev) = row.replace(dst) {
                            assert_eq!(prev / 4, dst / 4);
                            assert_eq!(prev + 1, dst);
                        }
                    }
                }
                assert_eq!(srcs, image.dynamic | (1u64 << image.zero));
            }
            assert_eq!(
                plan.width(),
                (64 - written.leading_zeros()).next_multiple_of(4)
            );
        }
    }
}

#[test]
fn reject_ambiguous_stages_layouts_metadata_and_bounds() {
    let [m, p] = sample();
    assert!(pack_inline(&p, &m).is_none());
    assert!(pack_inline(&m, &m).is_none());
    assert!(pack_inline(&m, &p).is_some());
    for (size, zero, dynamic) in [
        (0, 0, 1),
        (65, 0, 2),
        (7, 7, 1),
        (7, 0, 1),
        (7, 0, 0),
        (7, 0, 0x80),
        (57, 0, 2),
    ] {
        assert!(pack_inline(&usage(HwStage::Ms, size, zero, dynamic), &p).is_none());
    }
    let good = (0..5)
        .map(|index| UserData {
            index,
            slot: 0,
            root: match index {
                0 => RootType::Table,
                1 => RootType::Constants,
                2 => RootType::Other(USER_ZERO),
                3 => RootType::Other(USER_PROMOTED_SRV_SHIFTS),
                _ => RootType::Other(USER_INDEXED_SRV),
            },
            dword: 0,
        })
        .collect::<Vec<_>>();
    assert!(p.image.covers(&good));
    for case in 0..7 {
        let mut bad = good.clone();
        match case {
            0 => {
                bad.remove(0);
            }
            1 => bad[0].index = 1,
            2 => bad[0].root = RootType::Other(USER_ZERO),
            3 => bad[2].slot = 1,
            4 => bad[2].dword = 1,
            5 => bad[2].root = RootType::Constants,
            _ => bad[3].root = RootType::Other(emit::USER_QUAD_MASK),
        }
        assert!(!p.image.covers(&bad));
    }
}

fn load(s: &mut Shader, cb: V, row: V) -> V {
    s.op(
        s.entry,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[cb, row],
    )
}

// A direct zero address, another with a folded-in row literal, a hole in
// the live fields of row 0 and an extract sunk into a later block.
fn fixture() -> (Shader, [V; 5]) {
    let mut s = Shader::new(true);
    s.user_data = 5;
    let h = s.user_data_handle();
    let old = [s.m.i32(13), s.m.i32(u32::MAX)];
    let old = s.m.aggregate(s.t.props, &old);
    let new = [s.m.i32(13), s.m.i32(32)];
    let new = s.m.aggregate(s.t.props, &new);
    s.m.replace_const(old, new);
    let k = s.m.i32(0);
    let boot = load(&mut s, h, k);
    let zero = s.m.extract(s.entry, boot, 2);
    let a = load(&mut s, h, zero);
    s.m.extract(s.entry, a, 1);
    let one = s.m.i32(1);
    let add = s.m.bin(s.entry, Bin::Add, one, zero);
    let b = load(&mut s, h, add);
    s.m.extract(s.entry, b, 0);
    let tail = s.m.new_block();
    s.m.extract(tail, a, 3);
    (s, [h, zero, a, add, b])
}

fn batch_fixture(axis: u32) -> Shader {
    let (mut s, _) = fixture();
    s.pixel = false;
    s.threads = Some([128, 1, 1]);
    s.mesh = Some(crate::emit::shader::Mesh { max_vertices: 3, max_primitives: 1, topology: 2 });
    let (k, i, count) = (s.m.i32(0), s.m.i32(axis), s.m.i32(1));
    s.op(0, "groupId.i32", Attr::ReadNone, s.t.i32, 94, &[i]);
    s.op(0, "setMeshOutputCounts", Attr::NoUnwind, s.t.void, 168, &[count, count]);
    s.op(0, "emitIndices", Attr::NoUnwind, s.t.void, 169, &[k, k, k, k]);
    s
}

#[test]
fn mesh_batch_moves_every_read_including_bootstrap_without_losing_order() {
    let mut s = batch_fixture(0);
    let proof = trace(&s, HwStage::Ms).unwrap();
    let body = s.m.blocks[0].body.clone();
    let load_at = |s: &Shader, read: &Read| {
        let Op::Call(_, args) = &s.m.insts[read.id as usize].op else { panic!() };
        args[2]
    };
    let saved: Vec<_> = proof.reads.iter().map(|r| load_at(&s, r)).collect();
    let first = s.m.insts.len() as u32;
    assert_eq!(mesh_batch::expand(&mut s, &proof, 4), Some(32));
    assert_eq!(s.user_data, 32);
    assert!(s.m.blocks[0].body.iter().filter(|&&id| id < first).eq(body.iter()));
    let Op::Call(_, args) = &s.m.insts[first as usize].op else { panic!() };
    assert_eq!(literal(&s.m, args[1]), Some(1));
    let Op::Bin(Bin::Mul, V::Inst(y), stride) = s.m.insts[first as usize+1].op else { panic!() };
    assert_eq!(y, first);
    assert_eq!(literal(&s.m, stride), Some(2));
    for (old, r) in saved.iter().zip(&proof.reads) {
        let V::Inst(id) = load_at(&s, r) else { panic!() };
        let Op::Bin(Bin::Add, unchanged, V::Inst(base)) = s.m.insts[id as usize].op else { panic!() };
        assert!(unchanged == *old && base == first + 1);
        assert!(s.m.blocks[0].body.windows(2).any(|pair| pair == [id, r.id]));
        for draw in 0..4 {
            assert!((draw*2 + r.row)*4 < s.user_data);
        }
    }
    assert!(mesh_batch::expand(&mut s, &proof, 4).is_none());
}

#[test]
fn mesh_batch_uses_only_complete_rows_and_rejects_invalid_capacity_before_editing() {
    for k in [0, 1, 2, 3, 4, 5, u32::MAX] {
        let mut s = batch_fixture(0);
        let proof = trace(&s, HwStage::Ms).unwrap();
        let before = s.m.insts.len();
        let width = mesh_batch::expand(&mut s, &proof, k);
        if (2..=4).contains(&k) {
            assert_eq!(width, Some(8 * k));
            assert_eq!(s.user_data, 8 * k);
        } else {
            assert!(width.is_none());
            assert_eq!(s.m.insts.len(), before);
        }
    }
}

#[test]
fn mesh_batch_rejects_consumed_axes_and_unknown_operations_before_editing() {
    for axis in [1, 2, 0] {
        let mut s = batch_fixture(axis);
        if axis == 0 {
            let zero = s.m.i32(0);
            s.op(0, "threadId.i32", Attr::ReadNone, s.t.i32, 93, &[zero]);
        }
        let proof = trace(&s, HwStage::Ms).unwrap();
        let before = s.m.insts.len();
        assert!(mesh_batch::expand(&mut s, &proof, 4).is_none());
        assert_eq!(before, s.m.insts.len());
    }
}

fn target() -> Target {
    let [m, p] = sample();
    let plan = pack_inline(&m, &p).unwrap();
    Target {
        image: p.image,
        moves: plan.moves(1).to_vec(),
        width: plan.width(),
        relative: None,
    }
}

#[test]
fn dynamic_addresses_retain_their_original_zero_and_each_extracted_value() {
    let (mut s, [_, zero, a, _, b]) = fixture();
    let p = trace(&s, HwStage::Ps).unwrap();
    let old = s.m.blocks[s.entry].body.clone();
    let target = target();
    rewrite(&mut s, HwStage::Ps, &p, &target).unwrap();
    let after = trace(&s, HwStage::Ps).unwrap();
    assert_eq!(
        after.image,
        Image {
            size: 12,
            zero: 9,
            dynamic: 0x130
        }
    );
    assert_eq!(after.reads.len(), 3);
    let body = &s.m.blocks[s.entry].body;
    assert_eq!(old.len() + 1, body.len());
    assert!(body.iter().filter(|id| old.contains(id)).eq(old.iter()));
    let mut values = [0u32; 64];
    for frame in 0..32u32 {
        let local = [
            !frame,
            frame + 1,
            0,
            frame << 16,
            frame.wrapping_mul(0x8282ffe3),
        ];
        for &(src, dst) in &target.moves {
            values[dst as usize] = local[src as usize];
        }
        for (before, read) in p.reads.iter().zip(&after.reads) {
            assert_eq!(read.id, before.id);
            if [a, b].contains(&V::Inst(read.id)) {
                let Address::Add(add) = read.address else {
                    panic!()
                };
                let Op::Bin(Bin::Add, base, z) = s.m.insts[add as usize].op else {
                    panic!()
                };
                assert_eq!(z, zero);
                assert_eq!(literal(&s.m, base), Some(read.row));
            } else {
                assert!(matches!(read.address, Address::Fixed));
            }
            assert_eq!(before.fields.len(), read.fields.len());
            for (&(id, src), &(ex, dst)) in before.fields.iter().zip(&read.fields) {
                assert_eq!(id, ex);
                assert_eq!(local[src as usize], values[dst as usize]);
            }
        }
    }
}

#[test]
fn reject_unsupported_consumers_or_private_address_escapes() {
    for case in 0..12 {
        let (mut s, [h, z, a, add, b]) = fixture();
        match case {
            0 => {
                s.m.extract(s.entry, a, 2);
            }
            1 => {
                s.m.extract(s.entry, b, 1);
            }
            2 => {
                let V::Inst(id) = s.m.extract(s.entry, a, 0) else {
                    panic!()
                };
                s.m.insts[id as usize].op = Op::Extract(a, 4);
            }
            3 => {
                s.m.md_value(z);
            }
            4 => {
                s.m.md_value(a);
            }
            5 => {
                s.m.md_value(add);
            }
            6 => {
                s.m.md_value(h);
            }
            7 => {
                s.user_data_handle();
            }
            8 => {
                let row = s.m.i32(1);
                load(&mut s, h, row);
            }
            9 => s.quad_mask = true,
            10 => s.user_data = 9,
            _ => {
                s.m.bin(s.entry, Bin::Add, z, add);
            }
        }
        assert!(trace(&s, HwStage::Ps).is_none(), "case {case}");
    }
}

#[test]
fn bad_mapping_never_emits_a_sibling() {
    for case in 0..7 {
        let (mut s, _) = fixture();
        let p = trace(&s, HwStage::Ps).unwrap();
        let mut t = target();
        match case {
            0 => {
                let _ = t.moves.pop();
            }
            1 => t.moves[1].0 = 1,
            2 => t.moves[1].1 = 4,
            3 => t.moves[0].1 = 12,
            4 => t.moves[0].1 = 3, // same input tuple split across two rows
            5 => t.width = 14,
            _ => t.image.dynamic ^= 1,
        }
        assert!(
            rewrite(&mut s, HwStage::Ps, &p, &t).is_none(),
            "case {case}"
        );
    }
}

#[test]
fn relative_moves_complete_rows_and_preserves_ordinary_plan() {
    let [m, _] = sample();
    let p = usage(HwStage::Ps, 9, 2, 0x1fa);
    let ordinary = pack_inline(&m, &p).unwrap();
    let shifted = pack_inline_relative(&m, &p).unwrap();
    assert_eq!(ordinary.width(), shifted.width());
    assert_eq!(ordinary.bias(0), None);
    assert_eq!(ordinary.bias(1), None);
    assert_eq!(shifted.bias(0), None);
    assert_eq!(shifted.bias(1), Some((13, 1)));
    assert_eq!(
        shifted.moves(1),
        &[
            (1, 4),
            (2, 13),
            (3, 5),
            (4, 8),
            (5, 9),
            (6, 10),
            (7, 11),
            (8, 12),
        ]
    );
    for stage in 0..2 {
        for (&(src, old), &(same, new)) in ordinary.moves(stage).iter().zip(shifted.moves(stage)) {
            assert_eq!(src, same);
            assert_eq!(old % 4, new % 4);
            assert_eq!(new / 4, [0, 2, 1, 3][usize::from(old / 4)]);
        }
    }
    assert_eq!(pack_inline(&m, &p).unwrap(), ordinary);
    assert_eq!(pack_inline_relative(&m, &p).unwrap(), shifted);
}

#[test]
fn relative_shared_absent_reversed_and_cyclic_anchors() {
    let m = usage(HwStage::Ms, 2, 1, 1);
    let p = usage(HwStage::Ps, 2, 1, 1);
    let shared = pack_inline_relative(&m, &p).unwrap();
    assert_eq!(shared.width(), 4);
    assert_eq!(shared.relative, Some([0, 0]));

    let m = usage(HwStage::Ms, 5, 1, 0x10);
    let missing = pack_inline_relative(&m, &p).unwrap();
    assert_eq!(missing.relative, Some([0, 0]));
    assert!(
        missing
            .moves(0)
            .iter()
            .all(|&(src, _)| src == 1 || src == 4)
    );

    // MS row 0 and PS row 1 fill one row. The other row contains the
    // PS anchor and both bootstraps. Only PS-first is legal.
    let m = usage(HwStage::Ms, 3, 2, 3);
    let p = usage(HwStage::Ps, 6, 1, 0x31);
    let reversed = pack_inline_relative(&m, &p).unwrap();
    assert_eq!(reversed.bias(0), Some((0, 1)));
    assert_eq!(reversed.bias(1), None);
    assert_eq!(reversed.moves(0), &[(0, 4), (1, 5), (2, 0)]);

    // Each anchor shares its row with the other stage's non-anchor
    // dynamic data. Neither permutation permits nonnegative literals.
    let m = usage(HwStage::Ms, 5, 2, 0x13);
    let p = usage(HwStage::Ps, 6, 3, 0x37);
    assert!(pack_inline(&m, &p).is_some());
    assert!(pack_inline_relative(&m, &p).is_none());
}

#[test]
fn relative_preserves_every_load_and_add_including_zero_delta() {
    let [m, p] = sample();
    for m in [m, usage(HwStage::Ms, 5, 4, 0xf)] {
        let plan = pack_inline_relative(&m, &p).unwrap();
        let (slot, bias) = plan.bias(1).unwrap();
        assert_eq!(bias, 1);
        let t = Target {
            image: p.image,
            moves: plan.moves(1).to_vec(),
            width: plan.width(),
            relative: Some(bias),
        };
        let (mut s, [_, z, a, add, b]) = fixture();
        let proof = trace(&s, HwStage::Ps).unwrap();
        let old =
            s.m.blocks
                .iter()
                .map(|block| block.body.clone())
                .collect::<Vec<_>>();
        let insts = s.m.insts.len();
        rewrite(&mut s, HwStage::Ps, &proof, &t).unwrap();
        assert_eq!(insts, s.m.insts.len());
        assert!(s.m.blocks.iter().map(|block| &block.body).eq(&old));
        let check = trace_at(&s, HwStage::Ps, u32::from(bias)).unwrap();
        assert_eq!(check.image.zero, u32::from(slot));
        let V::Inst(add) = add else { panic!() };
        let Op::Bin(Bin::Add, literal_row, source) = s.m.insts[add as usize].op else {
            panic!()
        };
        assert_eq!(source, z);
        let delta = literal(&s.m, literal_row).unwrap();
        assert_eq!(delta, if m.image.size == 5 { 0 } else { 1 });
        for frame in 0..24u32 {
            let local = [
                !frame,
                frame + 10,
                0,
                frame << 24,
                frame.wrapping_mul(0xdeadbeef),
            ];
            let mut packed = [0xfedcba98u32; 64];
            for &(src, dst) in plan.moves(1) {
                packed[dst as usize] = local[src as usize];
            }
            assert_eq!(packed[slot as usize], 0);
            packed[slot as usize] = u32::from(bias);
            let bootstrap = packed[check.image.zero as usize];
            for (read, original) in check.reads.iter().zip(&proof.reads) {
                if matches!(read.address, Address::Fixed) {
                    continue;
                }
                let row = if V::Inst(read.id) == a {
                    bootstrap
                } else {
                    assert_eq!(V::Inst(read.id), b);
                    bootstrap + delta
                };
                assert_eq!(read.row, row);
                for (&(_, dst), &(_, src)) in read.fields.iter().zip(&original.fields) {
                    assert_eq!(packed[(4 * row + dst % 4) as usize], local[src as usize]);
                }
            }
        }
    }
}

#[test]
fn relative_rejects_wrong_bias_and_underflow() {
    for case in 0..4 {
        let (mut s, _) = fixture();
        let proof = trace(&s, HwStage::Ps).unwrap();
        let mut t = target();
        t.relative = Some([0, 2, 255, 1][case]);
        if case == 3 {
            t.moves[3].1 = 3; // row 0 would require -1 relative to row 1
        }
        assert!(rewrite(&mut s, HwStage::Ps, &proof, &t).is_none());
    }
}
