//! Preselected high-cost pairs, supplied by digest. Test compiler metadata
//! and SDK validity only. Does not time, execute or infer image equivalence.
use crate::HwStage;
use crate::emit::{self, HostShader, validator::Validator};
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Read};

fn verify(check: &mut Validator, shader: &HostShader) {
    check.validate(&mut shader.dxil.clone()).unwrap();
    assert!(shader.indexed_srv_inputs().is_some());
}

fn metadata(s: &HostShader) -> HostShader {
    let mut copy = s.clone();
    copy.dxil.clear();
    copy
}

fn compare(a: &HostShader, b: &HostShader) {
    let mut logical = metadata(b);
    let added = logical.indexed_srv_inputs().unwrap().len();
    logical.user_data.truncate(logical.user_data.len() - added);
    let mut original = metadata(a);
    if original.user_data_dwords() > logical.user_data_dwords() {
        for (i, u) in original.user_data.iter_mut().enumerate() {
            u.index = i as u32;
        }
    }
    assert_eq!(original, logical);
    assert!(b.root_dwords() <= a.root_dwords());
    if a.user_data == b.user_data {
        assert!(a.dxil == b.dxil);
    }
}

fn lower_pair(
    first: &[u8],
    pixel: &[u8],
    masked: bool,
    candidate: bool,
    check: &mut Validator,
) -> (HostShader, HostShader, bool, bool) {
    crate::with_translation_setting(&emit::lower::TEST_DENSE_ROWS, Some(candidate), || {
        let mode = if !candidate {
            emit::lower::IndexMode::Off
        } else if std::env::var("LARP_TEST_GRAPHICS_MODE").as_deref() == Ok("adaptive") {
            emit::lower::IndexMode::Adaptive
        } else {
            emit::lower::IndexMode::All
        };
        crate::with_translation_setting(&emit::lower::TEST_INDEXED_SRVS, Some(mode), || {
            let geometry = emit::translate(first).unwrap();
            let ps = if masked {
                emit::translate_quad_masked(pixel)
            } else {
                emit::translate(pixel)
            }
            .unwrap();
            assert!(matches!(geometry.stage, HwStage::Ms | HwStage::Vs));
            assert_eq!(ps.stage, HwStage::Ps);
            verify(check, &geometry);
            verify(check, &ps);
            let mut linked = false;
            let mut pruned = false;
            if geometry.stage == HwStage::Ms {
                if let Some(ms) = emit::link_mesh(first, &geometry.dxil, &ps.dxil, false).unwrap() {
                    let compact = emit::link_pixel(pixel, masked, false).unwrap();
                    assert_eq!(metadata(&ms), metadata(&geometry));
                    assert_eq!(metadata(&compact), metadata(&ps));
                    verify(check, &ms);
                    verify(check, &compact);
                    linked = true;
                } else if emit::mesh_declared_savings(&geometry.dxil, &ps.dxil).unwrap() > 0 {
                    let ms = emit::link_mesh_declared(first, &ps.dxil).unwrap();
                    assert_eq!(metadata(&ms), metadata(&geometry));
                    assert!(
                        emit::mesh_declared_contract(&geometry.dxil, &ms.dxil, &ps.dxil).unwrap()
                    );
                    verify(check, &ms);
                    pruned = true;
                }
            }
            (geometry, ps, linked, pruned)
        })
    })
}

#[test]
#[ignore = "frozen shader records and comma-separated first+pixel hashes, run alone"]
fn profiled_graphics_pairs() {
    let sdk = Validator::default_path().unwrap();
    let mut check = Validator::load(Some(&sdk)).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    let keys = std::env::var("LARP_TEST_GRAPHICS_PAIRS").unwrap();
    let pairs: Vec<_> = keys
        .split(',')
        .map(|s| s.split_once('+').unwrap())
        .collect();
    let wanted: HashSet<_> = pairs.iter().flat_map(|&(a, b)| [a, b]).collect();
    assert!(
        !pairs.is_empty()
            && wanted
                .iter()
                .all(|k| k.len() == 16 && k.bytes().all(|b| b.is_ascii_hexdigit()))
    );
    let f = std::fs::File::open(std::env::var_os("LARP_TEST_SHADER_RECORDS").unwrap()).unwrap();
    let mut records = BufReader::new(f);
    let mut tag = [0; 8];
    records.read_exact(&mut tag).unwrap();
    assert_eq!(&tag, b"VICPSHD1");
    let mut data = HashMap::new();
    let mut bytes = Vec::new();
    let mut size = [0; 4];
    while records.read(&mut size[..1]).unwrap() != 0 {
        records.read_exact(&mut size[1..]).unwrap();
        let n = u32::from_le_bytes(size) as usize;
        assert!(n <= 16 << 20);
        bytes.resize(n, 0);
        records.read_exact(&mut bytes).unwrap();
        let hash = blake3::hash(&bytes).to_hex();
        let key = &hash[..16];
        if wanted.contains(key) {
            if let Some(old) = data.insert(key.to_string(), bytes.clone()) {
                assert!(old == bytes, "ambiguous truncated key");
            }
        }
    }
    assert_eq!(data.len(), wanted.len());
    for (first, pixel) in pairs {
        for masked in [false, true] {
            eprintln!("pair={first}+{pixel} masked={masked}");
            let base = lower_pair(&data[first], &data[pixel], masked, false, &mut check);
            let candidate = lower_pair(&data[first], &data[pixel], masked, true, &mut check);
            assert_eq!((base.2, base.3), (candidate.2, candidate.3));
            for (a, b) in [(&base.0, &candidate.0), (&base.1, &candidate.1)] {
                compare(a, b);
                let (single, bundle) = a.table_srv_split();
                eprintln!(
                    "stage={:?} root={}->{} user={}->{} singles={} bundled={} indexed={} linked={} pruned={}",
                    a.stage,
                    a.root_dwords(),
                    b.root_dwords(),
                    a.user_data_dwords(),
                    b.user_data_dwords(),
                    single.len(),
                    bundle.len(),
                    b.indexed_srv_inputs().unwrap().len(),
                    base.2,
                    base.3
                );
            }
        }
    }
}
