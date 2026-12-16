use super::*;
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read};

fn word(index: u32) -> UserData {
    UserData {
        index,
        slot: 0,
        dword: 0,
        root: if index == 1 {
            RootType::Other(USER_ZERO)
        } else {
            RootType::Constants
        },
    }
}

fn load(s: &mut Shader, h: V, row: V, lane: u32) -> V {
    let r = s.op(
        s.entry,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[h, row],
    );
    s.m.extract(s.entry, r, lane)
}

// Construct the typed shape after constant folding and commoning. The
// first MS address has already folded add(0,zero) into zero.
fn sample(offset: u32) -> (Shader, [V; 5]) {
    let mut s = Shader::new(offset != 0);
    if offset == 0 {
        s.mesh = Some(emit::shader::Mesh {
            max_vertices: 3,
            max_primitives: 1,
            topology: 2,
        });
        s.threads = Some([32, 1, 1]);
    }
    s.user_data = offset + 5;
    let h = s.user_data_handle();
    let old = [s.m.i32(13), s.m.i32(u32::MAX)];
    let old = s.m.aggregate(s.t.props, &old);
    let new = [s.m.i32(13), s.m.i32((offset + 8) * 4)];
    let new = s.m.aggregate(s.t.props, &new);
    s.m.replace_const(old, new);
    let k = s.m.i32(offset / 4);
    let z = load(&mut s, h, k, 1);
    let x = if offset == 0 {
        z
    } else {
        s.m.bin(s.entry, Bin::Add, k, z)
    };
    let a = load(&mut s, h, x, 0);
    let k = s.m.i32(offset / 4 + 1);
    let y = s.m.bin(s.entry, Bin::Add, k, z);
    let b = load(&mut s, h, y, 0);
    (s, [h, z, a, y, b])
}

fn row(s: &Shader, scalar: V) -> V {
    let V::Inst(id) = scalar else { panic!() };
    let Op::Extract(V::Inst(id), _) = s.m.insts[id as usize].op else {
        panic!()
    };
    let Op::Call(_, args) = &s.m.insts[id as usize].op else {
        panic!()
    };
    args[2]
}

#[test]
fn fixed_rows_keep_shifted_offsets_and_unrelated_resources() {
    for offset in (0..=56).step_by(4) {
        let (mut s, [_, z, a, _, b]) = sample(offset);
        let cb = s.root_cbv_handle(0);
        let literal_row = s.m.i32(15);
        let other = load(&mut s, cb, literal_row, 2);
        let old = s.m.blocks[s.entry].body.clone();
        let stage = if offset == 0 {
            HwStage::Ms
        } else {
            HwStage::Ps
        };
        let p = simplify(&mut s, stage, offset).unwrap();
        assert!(p.covers(&[0, 1, 4].map(word), offset));
        assert_eq!(p.zero, offset + 1);
        assert_eq!(p.size, offset + 5);
        assert_eq!(p.read, 0x11u64 << offset);
        assert_eq!(s.user_data, offset + 5);
        assert_eq!(row(&s, other), literal_row);
        assert_eq!(literal(&s.m, row(&s, a)), Some(offset / 4));
        assert_eq!(literal(&s.m, row(&s, b)), Some(offset / 4 + 1));
        let V::Inst(z) = z else { panic!() };
        let now = &s.m.blocks[s.entry].body;
        assert!(!now.contains(&z));
        assert_eq!(old.len() - now.len(), if offset == 0 { 3 } else { 4 });
        assert!(old.iter().filter(|i| now.contains(i)).eq(now.iter()));
        assert_eq!(s.m.instruction_uses()[z as usize], 0);
    }
}

#[test]
fn invalid_or_data_uses_never_mutate_the_input() {
    for case in 0..13 {
        let (mut s, [h, z, a, y, b]) = sample(12);
        match case {
            0 => {
                s.m.bin(s.entry, Bin::Add, z, a);
            }
            1 => {
                s.m.bin(s.entry, Bin::Add, y, b);
            }
            2 => {
                s.m.md_value(z);
            }
            3 => {
                load(&mut s, h, z, 0);
            }
            4 => {
                let k = s.m.i32(3);
                load(&mut s, h, k, 1);
            }
            5 => {
                let k = s.m.i32(2);
                let v = s.m.bin(s.entry, Bin::Add, k, z);
                load(&mut s, h, v, 0);
            }
            6 => {
                let k = s.m.i32(u32::MAX);
                let v = s.m.bin(s.entry, Bin::Add, k, z);
                load(&mut s, h, v, 0);
            }
            7 => {
                let k = s.m.i32(3);
                let v = s.m.bin(s.entry, Bin::Add, k, z);
                load(&mut s, h, v, 1);
            }
            8 => {
                let k = s.m.i32(4);
                let v = s.m.bin(s.entry, Bin::Add, k, z);
                load(&mut s, h, v, 1);
            }
            9 => s.quad_mask = true,
            10 => {
                let _ = s.user_data_handle();
            }
            11 => {
                let V::Inst(i) = b else { panic!() };
                s.m.md_value(V::Inst(i - 1));
            }
            _ => s.user_data = 21, // does not match the annotation
        }
        let old = format!("{:?}", s.m.insts);
        let body = s.m.blocks[s.entry].body.clone();
        assert!(simplify(&mut s, HwStage::Ps, 12).is_none(), "case {case}");
        assert_eq!(old, format!("{:?}", s.m.insts));
        assert_eq!(body, s.m.blocks[s.entry].body);
    }
}

#[test]
fn proof_rejects_holes_aliases_and_wrong_zero_metadata() {
    let (mut s, _) = sample(12);
    let p = simplify(&mut s, HwStage::Ps, 12).unwrap();
    let good = [0, 1, 4].map(word);
    assert!(p.covers(&good, 12));
    assert!(!p.covers(&good, 8));
    assert!(!p.covers(&good[1..], 12));
    assert!(!p.covers(&[0, 0, 1, 4].map(word), 12));
    for i in 0..4 {
        let mut words = good;
        match i {
            0 => words[1].index = 2,
            1 => words[1].dword = 1,
            2 => words[1].slot = 1,
            _ => words[0].root = RootType::Other(USER_ZERO),
        }
        assert!(!p.covers(&words, 12));
    }
}

#[test]
fn inactive_and_rejected_requests_cannot_publish() {
    let (mut s, _) = sample(0);
    let original = s.m.blocks[s.entry].body.clone();
    assert!(REQUEST.get().is_none());
    apply(&mut s);
    assert_eq!(original, s.m.blocks[s.entry].body);
    let req = Request {
        stage: HwStage::Ms,
        offset: 0,
        proof: None,
        rejected: false,
    };
    crate::with_translation_setting(&REQUEST, Some(req), || {
        let (mut unsupported, _) = sample(12);
        apply(&mut unsupported);
        assert!(REQUEST.get().unwrap().rejected);
        apply(&mut s);
        assert!(REQUEST.get().unwrap().proof.is_none());
    });
    assert!(REQUEST.get().is_none());
    assert_eq!(original, s.m.blocks[s.entry].body);
}

fn recorded(keys: &HashSet<&str>) -> HashMap<String, Vec<u8>> {
    let mut stream = BufReader::new(
        std::fs::File::open(std::env::var_os("LARP_TEST_SHADER_RECORDS").unwrap()).unwrap(),
    );
    let mut tag = [0; 8];
    stream.read_exact(&mut tag).unwrap();
    assert_eq!(&tag, b"VICPSHD1");
    let mut data = HashMap::new();
    let mut bytes = Vec::new();
    let mut size = [0; 4];
    while stream.read(&mut size[..1]).unwrap() != 0 {
        stream.read_exact(&mut size[1..]).unwrap();
        let n = u32::from_le_bytes(size) as usize;
        assert!((1..=16 << 20).contains(&n));
        bytes.resize(n, 0);
        stream.read_exact(&mut bytes).unwrap();
        let hash = blake3::hash(&bytes).to_hex();
        let key = &hash[..16];
        if keys.contains(key)
            && let Some(old) = data.insert(key.to_owned(), bytes.clone())
        {
            assert!(old == bytes, "ambiguous truncated key");
        }
    }
    assert_eq!(data.len(), keys.len());
    data
}

#[test]
#[ignore = "isolated SDK validation, archived original binaries and fresh private directory"]
fn archived_fixed_packets() {
    let sdk = emit::validator::Validator::default_path().unwrap();
    let mut check = emit::validator::Validator::load(Some(&sdk)).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    let list = std::env::var("LARP_TEST_GRAPHICS_PAIRS").unwrap();
    let pairs = list
        .split(',')
        .map(|s| s.split_once('+').unwrap())
        .collect::<Vec<_>>();
    let keys = pairs
        .iter()
        .flat_map(|&(a, b)| [a, b])
        .collect::<HashSet<_>>();
    assert!(
        keys.iter()
            .all(|k| k.len() == 16 && k.bytes().all(|b| b.is_ascii_hexdigit()))
    );
    let data = recorded(&keys);
    let output = std::env::var_os("LARP_TEST_STATIC_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &output {
        assert!(dir.is_absolute());
        std::fs::create_dir(dir).unwrap();
    }
    let mut checked = 0;
    let mut accepted = 0;
    let mut linked = 0;
    let mut vertex = 0;
    for (first, pixel) in pairs {
        let src = &data[first];
        let ps = &data[pixel];
        let ms = emit::translate(src).unwrap();
        if ms.stage == HwStage::Vs {
            vertex += 1;
            continue;
        }
        let base = emit::translate(ps).unwrap();
        assert_eq!(ms.stage, HwStage::Ms);
        assert_eq!(base.stage, HwStage::Ps);
        if emit::link_mesh(src, &ms.dxil, &base.dxil, false)
            .unwrap()
            .is_some()
        {
            linked += 1;
            continue;
        }
        let m = ms.user_data_dwords();
        let p = base.user_data_dwords();
        let left = emit::verified_packet_prefix(src, &ms).unwrap();
        let right = emit::relocate_pixel(ps, &base, m).unwrap();
        assert!(left == ms.dxil && right != base.dxil);
        assert!(m > 0 && p > 0 && m + p <= 64);
        check.validate(&mut left.clone()).unwrap();
        check.validate(&mut right.clone()).unwrap();
        let a = fixed_packet_stage(src, &ms, 0);
        let b = fixed_packet_stage(ps, &base, m);
        checked += 1;
        eprintln!(
            "fixed eligibility {first}+{pixel} ms={} ps={}",
            a.is_some(),
            b.is_some()
        );
        if let (Some(a), Some(b)) = (a, b) {
            for (tag, layout, dynamic, fixed) in [("ms", &ms, left, a), ("ps", &base, right, b)] {
                assert!(fixed != dynamic);
                check.validate(&mut fixed.clone()).unwrap();
                let mask = layout
                    .user_data
                    .iter()
                    .fold(0u64, |a, w| a | (1u64 << w.index));
                let zero = layout
                    .user_data
                    .iter()
                    .find(|w| w.root == RootType::Other(USER_ZERO))
                    .unwrap()
                    .index;
                eprintln!("segment {first}+{pixel} {tag} mask={mask:016x} zero={zero}");
                if let Some(dir) = &output {
                    let stem = format!("{first}.{pixel}.{m}.{tag}");
                    std::fs::write(dir.join(format!("{stem}.dynamic.dxil")), dynamic).unwrap();
                    std::fs::write(dir.join(format!("{stem}.fixed.dxil")), fixed).unwrap();
                }
            }
            let mut wrong = base.clone();
            wrong.user_data[0].slot ^= 1;
            assert!(fixed_packet_stage(ps, &wrong, m).is_none());
            accepted += 1;
            eprintln!("fixed {first}+{pixel} offset={m} width={p}");
        } else {
            eprintln!("declined {first}+{pixel} offset={m} width={p}");
        }
        assert!(REQUEST.get().is_none());
        assert!(emit::translate(src).unwrap() == ms && emit::translate(ps).unwrap() == base);
    }
    eprintln!(
        "fixed records checked={checked} accepted={accepted} skipped_linked={linked} skipped_vs={vertex}"
    );
    assert!(accepted > 0);
}
