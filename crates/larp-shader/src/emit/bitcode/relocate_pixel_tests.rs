use super::*;
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read};

#[cfg(all(windows, feature = "host"))]
#[path = "packet_gpu_tests.rs"]
mod gpu;

#[cfg(windows)]
#[path = "joint_record_tests.rs"]
mod joint;

#[cfg(windows)]
#[path = "inline_archive_tests.rs"]
mod inline;

fn word(index: u32, root: RootType) -> UserData {
    UserData {
        index,
        root,
        slot: 0,
        dword: 0,
    }
}

fn read(s: &mut Shader, h: V, index: u32, zero: Option<V>) -> V {
    let mut row = s.m.i32(index / 4);
    if let Some(z) = zero {
        row = s.m.bin(s.entry, Bin::Add, row, z);
    }
    let v = s.op(
        s.entry,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[h, row],
    );
    s.m.extract(s.entry, v, index % 4)
}

fn location(m: &Module, scalar: V) -> (V, u32, Option<V>) {
    let V::Inst(ex) = scalar else { panic!() };
    let Op::Extract(V::Inst(load), lane) = m.insts[ex as usize].op else {
        panic!()
    };
    let Op::Call(_, args) = &m.insts[load as usize].op else {
        panic!()
    };
    let (row, z) = match args[2] {
        V::Inst(add) => {
            let Op::Bin(Bin::Add, k, z) = m.insts[add as usize].op else {
                panic!()
            };
            (k, Some(z))
        }
        k => (k, None),
    };
    (args[1], m.int_value(row).unwrap() as u32 * 4 + lane, z)
}

#[test]
fn dynamic_preserves_two_dependent_groups_and_unrelated_cbv() {
    let words = [
        word(0, RootType::Table),
        word(3, RootType::Other(USER_ZERO)),
        word(5, RootType::Constants),
        word(6, RootType::Other(emit::USER_INDEXED_SRV)),
    ];
    for offset in (4..=56).step_by(4) {
        let mut s = Shader::new(true);
        let h = s.user_data_handle();
        let a = read(&mut s, h, 3, None);
        let b = read(&mut s, h, 0, Some(a));
        let c = read(&mut s, h, 5, Some(a));
        let cbv = s.root_cbv_handle(0);
        let other = read(&mut s, cbv, 5, None);
        let head = s.m.blocks[s.entry].body.len();
        let indexed = s.user_data_handle();
        let d = read(&mut s, indexed, 3, None);
        let e = read(&mut s, indexed, 6, Some(d));
        s.m.blocks[s.entry].body.rotate_left(head);
        s.user_data = 7;
        let before = s.m.blocks[s.entry].body.clone();
        let n = s.m.insts.len();
        assert_eq!(move_rows(&mut s, &words, offset, true), Some(7 + offset));
        assert_eq!(s.user_data, 7 + offset);
        assert_eq!(before, s.m.blocks[s.entry].body);
        assert_eq!(n, s.m.insts.len());
        assert_eq!(location(&s.m, other), (cbv, 5, None));
        for (value, handle, index, zero) in [
            (a, h, 3, None),
            (b, h, 0, Some(a)),
            (c, h, 5, Some(a)),
            (d, indexed, 3, None),
            (e, indexed, 6, Some(d)),
        ] {
            assert_eq!(location(&s.m, value), (handle, offset + index, zero));
        }
    }
}

#[test]
fn ordinary_rows_include_padding_and_repeated_reads() {
    let mut s = Shader::new(true);
    let h = s.user_data_handle();
    let words = [word(1, RootType::Table), word(15, RootType::Constants)];
    let indices = [1, 15, 1];
    let reads = indices.map(|i| read(&mut s, h, i, None));
    s.user_data = 16;
    assert_eq!(move_rows(&mut s, &words, 48, false), Some(64));
    for (r, i) in reads.into_iter().zip(indices) {
        assert_eq!(location(&s.m, r), (h, i + 48, None));
    }
}

#[test]
fn no_partial_change_for_unproved_or_shared_address() {
    for which in 0..10 {
        let mut s = Shader::new(true);
        let h = s.user_data_handle();
        let mut words = vec![
            word(2, RootType::Other(USER_ZERO)),
            word(4, RootType::Constants),
        ];
        let z = read(&mut s, h, 2, None);
        let r = read(&mut s, h, 4, Some(z));
        s.user_data = 5;
        let V::Inst(ex) = r else { panic!() };
        match which {
            0 => {
                read(&mut s, h, 4, None);
            }
            1 => {
                read(&mut s, h, 0, Some(z));
            }
            2 => {
                read(&mut s, h, 4, Some(r));
            }
            3 => {
                s.m.bin(s.entry, Bin::Add, V::Inst(ex - 2), z);
            }
            4 => {
                s.m.extract(s.entry, V::Inst(ex - 1), 2);
            }
            5 => {
                words.insert(1, word(3, RootType::Table));
            }
            6 => s.quad_mask = true,
            7 => words[0].dword = 1,
            8 => {
                let _ = s.user_data_handle();
            }
            _ => {
                let V::Inst(i) = h else { panic!() };
                let Op::Call(_, args) = &mut s.m.insts[i as usize].op else {
                    panic!()
                };
                args[2] = z;
            }
        }
        let before = format!("{:?}", s.m.insts);
        assert!(
            move_rows(&mut s, &words, 4, true).is_none(),
            "mutation {which}"
        );
        assert_eq!(s.user_data, 5);
        assert_eq!(before, format!("{:?}", s.m.insts));
    }
}

#[test]
fn invalid_segment_capacity_and_layout() {
    let mut words = [word(1, RootType::Table), word(6, RootType::Constants)];
    assert_eq!(width(&words, 56), Some(63));
    for offset in [1, 5, 60, 64, u32::MAX] {
        assert_eq!(width(&words, offset), None);
    }
    assert_eq!(width(&[], 4), None);
    words[1].root = RootType::Other(USER_QUAD_MASK);
    assert_eq!(width(&words, 4), None);
    words[1] = words[0];
    assert_eq!(width(&words, 4), None);
    words[1].index = u32::MAX;
    assert_eq!(width(&words, 4), None);
}

#[test]
fn prefix_must_not_read_the_next_segment_or_a_padding_lane() {
    for mesh in [false, true] {
        for index in [0, 4, 7, 8, 12] {
            let mut s = Shader::new(false);
            if mesh {
                s.mesh = Some(emit::shader::Mesh {
                    max_vertices: 3,
                    max_primitives: 1,
                    topology: 2,
                });
                s.threads = Some([32, 1, 1]);
            }
            let h = s.user_data_handle();
            let z = read(&mut s, h, 4, None);
            let _ = read(&mut s, h, 0, Some(z));
            let _ = read(&mut s, h, index, Some(z));
            let words = [
                word(0, RootType::Table),
                word(4, RootType::Other(USER_ZERO)),
            ];
            s.user_data = 5;
            let before = format!("{:?}", s.m.insts);
            assert_eq!(
                move_rows(&mut s, &words, 0, true),
                (index == 0).then_some(5)
            );
            assert!(move_rows(&mut s, &words, 4, true).is_none());
            assert_eq!(before, format!("{:?}", s.m.insts));
        }
    }
}

#[test]
fn retry_checks_every_prefix_and_cannot_clear_a_refusal() {
    let mut s = Shader::new(false);
    let h = s.user_data_handle();
    let _ = read(&mut s, h, 1, None);
    let words = [word(1, RootType::Table)];
    s.user_data = 2;
    let first = attempt(Request::Pending(0), &mut s, &words, false);
    let second = attempt(first, &mut s, &words, false);
    assert!(matches!(first, Request::Verified(2)));
    assert!(matches!(second, Request::Verified(2)));
    let _ = read(&mut s, h, 4, None);
    let invalid = attempt(second, &mut s, &words, false);
    assert!(matches!(invalid, Request::Refused));
    s.user_data = 5;
    let valid = [words[0], word(4, RootType::Constants)];
    assert!(matches!(
        attempt(invalid, &mut s, &valid, false),
        Request::Refused
    ));
    assert!(matches!(
        attempt(Request::Pending(0), &mut s, &valid, false),
        Request::Verified(5)
    ));
}

#[test]
fn cancelled_or_repeated_attempt_cannot_publish_a_sibling() {
    let mut s = Shader::new(true);
    let h = s.user_data_handle();
    let _ = read(&mut s, h, 0, None);
    let words = [word(0, RootType::Table)];
    s.user_data = 1;
    crate::with_translation_setting(&REQUEST, Some(Request::Applied(5)), || {
        apply(&mut s, &words);
        assert!(matches!(REQUEST.get(), Some(Request::Refused)));
    });
    assert!(REQUEST.get().is_none());
    apply(&mut s, &words);
    assert_eq!(s.user_data, 1);
}

fn recorded(keys: &HashSet<&str>) -> HashMap<String, Vec<u8>> {
    let file = std::fs::File::open(std::env::var_os("LARP_TEST_SHADER_RECORDS").unwrap()).unwrap();
    let mut stream = BufReader::new(file);
    let mut tag = [0u8; 8];
    stream.read_exact(&mut tag).unwrap();
    assert_eq!(&tag, b"VICPSHD1");
    let mut data = HashMap::new();
    let mut bytes = Vec::new();
    let mut size = [0u8; 4];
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
            assert!(old == bytes, "ambiguous source digest");
        }
    }
    assert_eq!(data.len(), keys.len());
    data
}

/// Re-emit ordinary translations only. No replacement selection, driver or
/// gameplay. Use a fresh private dump directory only for offline IR checks.
#[test]
#[ignore = "private archived graphics pairs, Windows SDK and isolated process"]
fn archived_relocate_pixel() {
    use emit::validator::Validator;
    let mut check = Validator::load(Some(&Validator::default_path().unwrap())).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    if std::env::var_os("LARP_TEST_DEVICE_LIMITS").is_some() {
        emit::set_view_heap_limit(999_999);
        emit::set_view_title_limit(606_782);
        assert_eq!(emit::heap_view_slot(), 606_783);
        eprintln!("device limits heap=999999 title=606782");
    }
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
    let output = std::env::var_os("LARP_TEST_RELOCATE_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &output {
        assert!(dir.is_absolute());
        std::fs::create_dir(dir).unwrap();
    }
    let mut checked = 0;
    let mut accepted = 0;
    let mut links = 0;
    for (first, pixel) in pairs {
        let mut geometry = emit::translate(&data[first]).unwrap();
        assert!(matches!(geometry.stage, HwStage::Ms | HwStage::Vs));
        let source = &data[pixel];
        let mut base = emit::translate(source).unwrap();
        let mut before = None;
        if std::env::var_os("LARP_TEST_REQUIRE_LINK").is_some()
            && geometry.stage == HwStage::Ms
            && let Some(linked) =
                emit::link_mesh(&data[first], &geometry.dxil, &base.dxil, false).unwrap()
        {
            let compact = emit::link_pixel(source, false, false).unwrap();
            let old = (
                std::mem::take(&mut geometry.dxil),
                std::mem::take(&mut base.dxil),
            );
            geometry.dxil = linked.dxil.clone();
            base.dxil = compact.dxil.clone();
            assert!(geometry == linked && base == compact);
            before = Some(old);
            links += 1;
        }
        assert_eq!(base.stage, HwStage::Ps);
        check.validate(&mut base.dxil.clone()).unwrap();
        let offset = geometry.user_data_dwords();
        let n = base.user_data_dwords();
        let prefix = if let Some((m, p)) = &before {
            verified_linked_prefix(&data[first], &geometry, m, p)
        } else {
            verified_packet_prefix(&data[first], &geometry)
        };
        assert!(relocate_pixel(source, &base, 0).is_none());
        let shift = if before.is_some() {
            relocate_linked_pixel
        } else {
            relocate_pixel
        };
        let result = shift(source, &base, offset);
        if prefix.is_none() || result.is_none() {
            eprintln!("prefix={} pixel={}", prefix.is_some(), result.is_some());
        }
        checked += 1;
        if let (Some(dxil), Some(prefix)) = (result, prefix) {
            assert!(offset > 0 && n > 0 && n + offset <= 64);
            assert!(dxil != base.dxil);
            assert!(prefix == geometry.dxil);
            check.validate(&mut prefix.clone()).unwrap();
            check.validate(&mut dxil.clone()).unwrap();
            let stage = if geometry.stage == HwStage::Ms {
                "ms"
            } else {
                "vs"
            };
            for (tag, s) in [(stage, &geometry), ("ps", &base)] {
                let mask = s
                    .user_data
                    .iter()
                    .fold(0u64, |acc, w| acc | 1u64 << w.index);
                let zero = s
                    .user_data
                    .iter()
                    .find(|w| w.root == RootType::Other(USER_ZERO))
                    .unwrap()
                    .index;
                eprintln!("segment {first}+{pixel} {tag} mask={mask:016x} zero={zero}");
            }
            if let Some(dir) = &output {
                let stem = format!("{first}.{pixel}.{offset}");
                std::fs::write(dir.join(format!("{stem}.{stage}.dxil")), prefix).unwrap();
                std::fs::write(dir.join(format!("{stem}.base.dxil")), &base.dxil).unwrap();
                std::fs::write(dir.join(format!("{stem}.shifted.dxil")), dxil).unwrap();
            }
            let mut mismatch = base.clone();
            mismatch.user_data[0].slot ^= 1;
            assert!(shift(source, &mismatch, offset).is_none());
            accepted += 1;
            eprintln!("relocated {first}+{pixel} offset={offset} width={n}");
        } else {
            eprintln!("declined {first}+{pixel} offset={offset} width={n}");
        }
        assert!(REQUEST.get().is_none());
        assert!(
            if before.is_some() {
                emit::link_pixel(source, false, false).unwrap()
            } else {
                emit::translate(source).unwrap()
            } == base,
            "changed base translation"
        );
    }
    eprintln!("pixel relocation checked={checked} accepted={accepted} linked={links}");
    if std::env::var_os("LARP_TEST_REQUIRE_LINK").is_some() {
        assert!(links > 0);
        assert_eq!(accepted, checked);
    }
    assert!(accepted > 0);
}

#[test]
#[ignore = "private archived pairs and Windows SDK, no device"]
fn archived_fed_packets() {
    // The pilot selects by table location, not SRV number. Keep the full
    // inventory in its receipt so an independent decoder can reselect the
    // same two inputs and verify that every other raw binding remains.
    let common = std::env::var_os("LARP_TEST_COMMON").is_some();
    let biased = std::env::var_os("LARP_TEST_BIASED").is_some();
    let pages = std::env::var_os("LARP_TEST_PAGES").is_some();
    assert!(!common || biased || pages);
    let (project, ext, action) = if pages {
        assert!(common && !biased);
        emit::set_view_heap_limit(999_999);
        emit::set_view_title_limit(606_782);
        assert_eq!(emit::heap_view_slot(), 606_783);
        (
            emit::project_page_pixel
                as fn(&[u8], &HostShader, u32, bool, &[u8], u32) -> Option<Vec<u8>>,
            "pages",
            "pages",
        )
    } else if biased {
        (
            emit::project_biased_pixel
                as fn(&[u8], &HostShader, u32, bool, &[u8], u32) -> Option<Vec<u8>>,
            "biased",
            if common { "biased-common" } else { "biased" },
        )
    } else {
        (
            emit::project_fed_pixel
                as fn(&[u8], &HostShader, u32, bool, &[u8], u32) -> Option<Vec<u8>>,
            "fed",
            "projected",
        )
    };
    use emit::validator::Validator;
    let mut sdk = Validator::load(Some(&Validator::default_path().unwrap())).unwrap();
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
    let archive = recorded(&keys);
    let dir = std::path::PathBuf::from(std::env::var_os("LARP_TEST_FED_DIR").unwrap());
    assert!(dir.is_absolute());
    std::fs::create_dir(&dir).unwrap();
    let mut accepted = 0;
    let heap = emit::heap_view_slot();
    for &(first, pixel) in &pairs {
        let source = &archive[pixel];
        let mesh = emit::translate(&archive[first]).unwrap();
        if mesh.stage != HwStage::Ms {
            eprintln!("skipped {first}+{pixel}");
            continue;
        }
        let mut ps = emit::translate(source).unwrap();
        let linked = emit::link_mesh(&archive[first], &mesh.dxil, &ps.dxil, false)
            .unwrap()
            .is_some();
        if linked {
            ps = emit::link_pixel(source, false, false).unwrap();
        }
        let offset = mesh.user_data_dwords();
        let suffix = offset + ps.user_data_dwords();
        let dynamic = if linked {
            relocate_linked_pixel
        } else {
            relocate_pixel
        };
        let baseline = dynamic(source, &ps, offset).unwrap();
        sdk.validate(&mut baseline.clone()).unwrap();
        let mut selected = ps
            .promoted_srvs
            .iter()
            .copied()
            .filter(|&(_, slot, entry, _)| !common || (slot == 0 && matches!(entry, 50 | 55)))
            .collect::<Vec<_>>();
        let inventory = if common {
            selected.sort_unstable_by_key(|v| v.0);
            assert_eq!(selected.len(), 2, "incomplete common pair {first}+{pixel}");
            assert_ne!(selected[0].2, selected[1].2);
            let mut all = ps.promoted_srvs.clone();
            all.sort_unstable_by_key(|v| v.0);
            let mapping = all
                .iter()
                .map(|(r, slot, entry, bound)| format!("{r}:{slot}:{entry}:{bound}"))
                .collect::<Vec<_>>()
                .join(",");
            format!(" selectors={mapping}")
        } else {
            String::new()
        };
        let regs = selected.iter().map(|v| v.0).collect::<Vec<_>>();
        let raw = selected
            .iter()
            .map(|v| format!("{}:{}", v.0, v.3))
            .collect::<Vec<_>>()
            .join(",");
        assert!(project(source, &ps, offset, linked, &[], heap).is_none());
        assert!(project(source, &ps, offset, linked, &regs, heap + 1).is_none());
        let Some(result) = project(source, &ps, offset, linked, &regs, heap) else {
            eprintln!("declined {first}+{pixel}");
            continue;
        };
        assert!(result != baseline);
        sdk.validate(&mut result.clone()).unwrap();
        assert!(dynamic(source, &ps, offset).unwrap() == baseline);
        let stem = format!("{first}.{pixel}.{offset}");
        std::fs::write(dir.join(format!("{stem}.dynamic.dxil")), baseline).unwrap();
        std::fs::write(dir.join(format!("{stem}.{ext}.dxil")), result).unwrap();
        eprintln!(
            "{action} {first}+{pixel} offset={offset} suffix={suffix} heap={heap} raw={raw}{inventory}"
        );
        accepted += 1;
    }
    let label = if common { action } else { ext };
    eprintln!("{label} projection pairs={} accepted={accepted}", pairs.len());
    assert!(accepted > 0);
    if common {
        assert_eq!(accepted, pairs.len());
    }
}
