use super::*;
use crate::emit::{self, bitcode::Attr, shader::Shader};

#[cfg(all(windows, feature = "host"))]
#[path = "user_rows_gpu_tests.rs"]
mod gpu;

fn read(s: &mut Shader, h: V, index: u32, z: Option<V>) -> V {
    let mut row = s.m.i32(index / 4);
    if let Some(z) = z {
        row = s.m.bin(s.entry, Bin::Add, row, z);
    }
    let value = s.op(
        s.entry,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[h, row],
    );
    s.m.extract(s.entry, value, index % 4)
}

// Independent decode of emitted reads. A constant replacing a dynamic
// row fails even when it has the right numeric value.
fn location(m: &Module, out: V, h: V, zero: Option<V>) -> u32 {
    let V::Inst(e) = out else { panic!() };
    let Op::Extract(V::Inst(call), lane) = m.insts[e as usize].op else {
        panic!()
    };
    let Op::Call(_, args) = &m.insts[call as usize].op else {
        panic!()
    };
    assert_eq!(args[1], h);
    let base = match zero {
        None => args[2],
        Some(z) => {
            let V::Inst(add) = args[2] else { panic!() };
            let Op::Bin(Bin::Add, v, extra) = m.insts[add as usize].op else {
                panic!()
            };
            assert_eq!(extra, z);
            v
        }
    };
    (m.int_value(base).unwrap() as u32) * 4 + lane
}

fn word(index: u32) -> UserData {
    UserData {
        index,
        root: RootType::Constants,
        slot: 4,
        dword: index + 7,
    }
}

#[test]
fn sparse_graphics_layout_preserves_zero_dependency_repeated_reads_and_neighbors() {
    let mut s = Shader::new(true);
    let h = s.user_data_handle();
    let mut words = [word(8), word(9), word(14), word(17), word(18)];
    words[0].root = RootType::Table;
    words[3].root = RootType::Other(USER_ZERO);
    words[4].root = RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS);
    let z = read(&mut s, h, 17, None);
    let indices = [14, 8, 9, 18, 8, 14];
    let live = indices.map(|i| read(&mut s, h, i, Some(z)));
    let other = s.root_cbv_handle(3);
    let untouched = read(&mut s, other, 18, None);
    let old = words;
    assert_eq!(s.m.pack_user_rows(h, Some(z), &mut words), Some(5));
    assert_eq!(location(&s.m, z, h, None), 3);
    assert_eq!(location(&s.m, untouched, other, None), 18);
    for (index, before) in old.into_iter().enumerate() {
        assert_eq!(
            words[index],
            UserData {
                index: index as u32,
                ..before
            }
        );
    }
    for (input, value) in indices.into_iter().zip(live) {
        assert_eq!(old[location(&s.m, value, h, Some(z)) as usize].index, input);
    }
}

#[test]
fn sparse_compute_words_match_a_full_register_file() {
    let mut seed = 411u64;
    for _ in 0..256 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let mut s = Shader::new(false);
        let h = s.user_data_handle();
        let mut words: Vec<_> = (0..64)
            .filter(|&i| ((seed >> i) & 1) != 0)
            .map(word)
            .collect();
        words[0].root = RootType::Other(emit::USER_GROUP_BASE);
        let original = words.clone();
        let reads: Vec<_> = words
            .iter()
            .rev()
            .map(|w| read(&mut s, h, w.index, None))
            .collect();
        assert_eq!(
            s.m.pack_user_rows(h, None, &mut words),
            Some(words.len() as u32)
        );
        let mut fixed = [0u32; 64];
        let mut packed = [0u32; 64];
        for (a, b) in original.iter().zip(&words) {
            fixed[a.index as usize] = a.dword ^ seed as u32;
            packed[b.index as usize] = b.dword ^ seed as u32;
        }
        for (before, value) in original.iter().rev().zip(reads) {
            assert_eq!(
                fixed[before.index as usize],
                packed[location(&s.m, value, h, None) as usize]
            );
        }
    }
}

#[test]
fn failed_preflight_leaves_the_complete_program_untouched() {
    for condition in 0..6 {
        let mut s = Shader::new(false);
        let h = s.user_data_handle();
        let a = read(&mut s, h, 5, None);
        let b = read(&mut s, h, 16, None);
        let mut words = vec![word(5), word(16)];
        match condition {
            0 => words.push(word(17)),
            1 => {
                words.remove(1);
            }
            2 => words.push(word(16)),
            3 => {
                let V::Inst(j) = b else { panic!() };
                s.m.extract(s.entry, V::Inst(j - 1), 3);
            }
            4 => words.swap(0, 1),
            _ => {
                read(&mut s, h, 16, Some(a));
            }
        }
        let before = words.clone();
        assert_eq!(s.m.pack_user_rows(h, None, &mut words), None);
        assert_eq!(words, before);
        assert_eq!(location(&s.m, a, h, None), 5);
        assert_eq!(location(&s.m, b, h, None), 16);
    }
}

#[test]
fn dense_user_data_is_part_of_the_translation_identity() {
    assert!(crate::SWITCHES.contains(&"LARP_DENSE_USER_DATA"));
}

/// Read-only translation and SDK validation. This checks the complete host
/// binding schema and emitted modules, not driver behavior or image equality.
#[test]
#[ignore = "private frozen created-shaders.bin and SDK DXIL validator, run alone"]
fn frozen_shader_pairs() {
    use std::io::{BufReader, Read};
    let path = std::env::var_os("LARP_TEST_SHADER_RECORDS").unwrap();
    let sdk = emit::validator::Validator::default_path().expect("Windows SDK dxil.dll");
    let mut validator = emit::validator::Validator::load(Some(&sdk)).unwrap();
    let mut reader = BufReader::new(std::fs::File::open(path).unwrap());
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    let mut tag = [0; 8];
    reader.read_exact(&mut tag).unwrap();
    assert_eq!(&tag, b"VICPSHD1");
    // Split by content digest before translating or inspecting the result.
    let (prefix, indexed) = match std::env::var("LARP_TEST_SHADER_SAMPLE").as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("development") => (0, false),
        Ok("holdout") => (0xa4, false),
        Ok("indexed") => (0, true),
        Ok("indexed-holdout") => (0xc2, true),
        _ => panic!("unknown sample"),
    };
    let mut converted = [0u64; 5];
    let mut lean = 0;
    let mut groups = [[0u64; 8]; 2];
    let mut sample = blake3::Hasher::new();
    let mut identities = std::collections::HashSet::new();
    let mut bytes = Vec::new();
    let mut records = 0;
    loop {
        let mut len = [0; 4];
        if reader.read(&mut len[..1]).unwrap() == 0 {
            break;
        }
        reader.read_exact(&mut len[1..]).unwrap();
        let n = u32::from_le_bytes(len) as usize;
        assert!(n <= 16 << 20);
        bytes.resize(n, 0);
        reader.read_exact(&mut bytes).unwrap();
        records += 1;
        let hash = blake3::hash(&bytes);
        let group = hash.as_bytes()[0].wrapping_sub(prefix) as usize;
        if group >= groups.len() || !identities.insert(hash) {
            continue;
        }
        sample.update(hash.as_bytes());
        let g = &mut groups[group];
        g[0] += 1;
        let run = |packed| {
            crate::with_translation_setting(&emit::lower::TEST_DENSE_ROWS, Some(packed), || {
                crate::with_translation_setting(
                    &emit::lower::TEST_INDEXED_SRVS,
                    Some(if indexed && packed {
                        emit::lower::IndexMode::All
                    } else {
                        emit::lower::IndexMode::Off
                    }),
                    || emit::translate(&bytes),
                )
            })
        };
        let (mut a, mut b) = match (run(false), run(true)) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(a), Err(b)) => {
                assert_eq!(a.to_string(), b.to_string());
                g[1] += 1;
                continue;
            }
            _ => panic!("translation result changed at record {records}"),
        };
        let (from, to) = (a.user_data_dwords(), b.user_data_dwords());
        assert!(
            b.root_dwords() <= a.root_dwords(),
            "root budget at {records}"
        );
        let suffix = b.indexed_srv_inputs().expect("valid descriptor suffix");
        let moved = suffix.len();
        if moved != 0 {
            assert!(indexed && moved == a.promoted_table_srvs.len());
            assert!(b.table_srv_split().0.is_empty() && b.bundle_range().is_none());
            let (single, bundle) = a.table_srv_split();
            converted[0] += 1;
            converted[1] += single.len() as u64;
            converted[2] += u64::from(!bundle.is_empty());
            converted[3] += bundle.len() as u64;
            converted[4] += a.promoted_table_srvs.iter().filter(|e| e.3 == 11).count() as u64;
            b.user_data.truncate(b.user_data.len() - moved);
        }
        let dense = b.user_data_dwords();
        // Check the unpromoted contract on a fixed subset. Replacements
        // use these same physical indices even when packing is requested.
        if hash.as_bytes()[1] < 32 {
            let (plain, candidate) = emit::with_promote_cbvs_disabled(|| (run(false), run(true)));
            match (plain, candidate) {
                (Ok(left), Ok(right)) => {
                    assert!(left == right, "lean code or interface changed at {records}");
                    lean += 1;
                }
                (Err(left), Err(right)) => assert_eq!(left.to_string(), right.to_string()),
                _ => panic!("lean support changed at {records}"),
            }
        }
        assert!(dense <= from);
        assert_eq!(
            a.user_data.len(),
            b.user_data.len(),
            "record {records} widths {from} vs {to}"
        );
        g[2] += u64::from(to < from);
        g[3] += u64::from(from);
        g[4] += u64::from(to);
        g[5] += u64::from(a.stage == crate::HwStage::Cs);
        g[6] += u64::from(
            a.user_data
                .iter()
                .any(|w| w.root == RootType::Other(USER_ZERO)),
        );
        g[7] += u64::from(to < from && a.stage == crate::HwStage::Cs);
        if from != dense {
            for (i, u) in a.user_data.iter_mut().enumerate() {
                u.index = i as u32;
            }
        }
        if from != dense || moved != 0 {
            assert!(a.dxil != b.dxil);
        } else {
            assert!(
                a.dxil == b.dxil,
                "noncandidate bytes changed at record {records}"
            );
        }
        for shader in [&mut a, &mut b] {
            let mut code = std::mem::take(&mut shader.dxil);
            validator
                .validate(&mut code)
                .unwrap_or_else(|why| panic!("DXIL refused at record {records}: {why}"));
        }
        assert!(a == b, "non-layout binding change at record {records}");
    }
    for g in groups {
        assert!(g[0] > g[1] && g[2] > 0);
    }
    if indexed {
        assert!(converted[0] > 0 && converted[1] > 0);
        eprintln!("indexed stages, singles, bundles, bundled members, raw = {converted:?}");
    }
    eprintln!(
        "records={records} prefix={prefix:x} lean={lean} sample={} groups={groups:?}",
        sample.finalize()
    );
}
