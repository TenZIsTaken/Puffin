//! Preselected high-cost pairs, supplied by digest. Test compiler metadata
//! and SDK validity only. Does not time, execute or infer image equivalence.
use crate::HwStage;
use crate::emit::bitcode::mesh_indices::{FOLDS, TEST_FINAL};
use crate::emit::bitcode::opt::mesh_early_counts::TEST_DISABLED as EARLY_DISABLED;
use crate::emit::bitcode::opt::mesh_schedule::TEST_DISABLED;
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
    crate::with_translation_setting(&TEST_DISABLED, true, || {
        crate::with_translation_setting(&TEST_FINAL, Some(false), || {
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
                        if let Some(ms) =
                            emit::link_mesh(first, &geometry.dxil, &ps.dxil, false).unwrap()
                        {
                            let compact = emit::link_pixel(pixel, masked, false).unwrap();
                            assert_eq!(metadata(&ms), metadata(&geometry));
                            assert_eq!(metadata(&compact), metadata(&ps));
                            verify(check, &ms);
                            verify(check, &compact);
                            linked = true;
                        } else if emit::mesh_declared_savings(&geometry.dxil, &ps.dxil).unwrap() > 0
                        {
                            let ms = emit::link_mesh_declared(first, &ps.dxil).unwrap();
                            assert_eq!(metadata(&ms), metadata(&geometry));
                            assert!(
                                emit::mesh_declared_contract(&geometry.dxil, &ms.dxil, &ps.dxil)
                                    .unwrap()
                            );
                            verify(check, &ms);
                            pruned = true;
                        }
                    }
                    (geometry, ps, linked, pruned)
                })
            })
        })
    })
}

/// Isolate the mesh passes from descriptor relocation. Each uses the same
/// unmodified physical layout as the ordinary stage.
fn mesh_variants(first: &[u8], base: &HostShader, check: &mut Validator) {
    if base.stage != HwStage::Ms {
        return;
    }
    let compile = |final_indices| {
        crate::with_translation_setting(&TEST_FINAL, Some(final_indices), || {
            crate::with_translation_setting(&emit::lower::TEST_DENSE_ROWS, Some(false), || {
                emit::translate(first).unwrap()
            })
        })
    };
    FOLDS.set(0);
    let merged = crate::with_translation_setting(&TEST_DISABLED, true, || compile(true));
    let folds = FOLDS.get();
    verify(check, &merged);
    assert_eq!(metadata(base), metadata(&merged));
    if folds == 0 {
        assert!(base.dxil == merged.dxil);
    }
    eprintln!(
        "mesh export lowerings={folds} changed={} bytes={}->{}",
        base.dxil != merged.dxil,
        base.dxil.len(),
        merged.dxil.len()
    );
    if std::env::var("LARP_MESH_SCHEDULE").as_deref() == Ok("report") {
        let scheduled = compile(false);
        verify(check, &scheduled);
        assert_eq!(metadata(base), metadata(&scheduled));
        eprintln!(
            "mesh scheduling changed={} bytes={}->{}",
            base.dxil != scheduled.dxil,
            base.dxil.len(),
            scheduled.dxil.len()
        );
        let both = compile(true);
        verify(check, &both);
        assert_eq!(metadata(base), metadata(&both));
        eprintln!(
            "mesh combined changed={} bytes={}->{}",
            base.dxil != both.dxil,
            base.dxil.len(),
            both.dxil.len()
        );
    }
}

// A declined replacement may have selected the unpromoted interface for
// just one stage. Require an actual relink in each of the four variants.
fn mixed_links(first: &[u8], pixel: &[u8], masked: bool, check: &mut Validator) {
    for (mesh_lean, pixel_lean) in [(false, false), (true, false), (false, true), (true, true)] {
        eprintln!("link mesh_lean={mesh_lean} pixel_lean={pixel_lean}");
        let ms = if mesh_lean {
            emit::with_promote_cbvs_disabled(|| emit::translate(first))
        } else {
            emit::translate(first)
        }
        .unwrap();
        let translate = || {
            if masked {
                emit::translate_quad_masked(pixel)
            } else {
                emit::translate(pixel)
            }
        };
        let ps = if pixel_lean {
            emit::with_promote_cbvs_disabled(translate)
        } else {
            translate()
        }
        .unwrap();
        let mesh = emit::link_mesh(first, &ms.dxil, &ps.dxil, mesh_lean)
            .unwrap()
            .expect("required relink");
        let compact = emit::link_pixel(pixel, masked, pixel_lean).unwrap();
        assert_eq!(metadata(&mesh), metadata(&ms));
        assert_eq!(metadata(&compact), metadata(&ps));
        if mesh_lean {
            assert!(!mesh.has_promotions() && !mesh.indexed_srvs());
        }
        if pixel_lean {
            assert!(!compact.has_promotions() && !compact.indexed_srvs());
        }
        for shader in [&ms, &ps, &mesh, &compact] {
            verify(check, shader);
        }
    }
}

#[test]
#[ignore = "frozen shader records and comma-separated first+pixel hashes, run alone"]
fn profiled_graphics_pairs() {
    crate::with_translation_setting(&EARLY_DISABLED, true, check_graphics_pairs);
}

fn recordings(keys: &str) -> (Vec<(&str, &str)>, HashMap<String, Vec<u8>>) {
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
    (pairs, data)
}

#[test]
#[ignore = "private profile selection, shader source archive and SDK validator"]
fn observed_bindings() {
    use std::io::Write;
    let from = std::path::PathBuf::from(std::env::var_os("LARP_TEST_OBSERVED_IDS").unwrap());
    let out = std::path::PathBuf::from(std::env::var_os("LARP_TEST_OBSERVED_DIR").unwrap());
    assert!(from.is_absolute() && out.is_absolute());
    let ids = std::fs::read_to_string(from).unwrap();
    let ids = ids.lines().collect::<Vec<_>>();
    assert!(!ids.is_empty() && ids.len() <= 4096);
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
    assert!(ids.iter().all(|id| id.len() == 16
        && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())));
    let keys = ids.iter().map(|id| format!("{id}+{id}")).collect::<Vec<_>>().join(",");
    let (_, data) = recordings(&keys);
    let mut check = Validator::load(Some(&Validator::default_path().unwrap())).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    emit::set_view_heap_limit(999_999);
    emit::set_view_title_limit(606_782);
    assert_eq!(emit::heap_view_slot(), 606_783);
    std::fs::create_dir(&out).unwrap();
    let mut config = std::fs::File::create_new(out.join("settings.txt")).unwrap();
    writeln!(config, "nvidia=1\nwave=32\nheap=999999\ntitle=606782").unwrap();
    for key in crate::SWITCHES {
        if let Ok(value) = std::env::var(key) {
            assert!(!value.contains(['\r', '\n']));
            writeln!(config, "{key}={value}").unwrap();
        }
    }
    let mut results = std::fs::File::create_new(out.join("layout.tsv")).unwrap();
    writeln!(results, "source\tform\tstage\tmodule\troot\twidth\tindexed\tbundle\tpacked\ttable\tviews\tcbvs\troot_srvs\troot_uavs\trows").unwrap();
    let mut misses = std::fs::File::create_new(out.join("declined.txt")).unwrap();
    let mut emitted = 0;
    for id in &ids {
        let source = &data[*id];
        let digest = blake3::hash(source);
        let mut pixel = false;
        for form in ["base", "quad"] {
            if form == "quad" && !pixel {
                break;
            }
            let result = if form == "base" {
                emit::translate(source)
            } else {
                emit::translate_quad_masked(source)
            };
            let t = match result {
                Ok(shader) => shader,
                Err(reason) => {
                    writeln!(misses, "{digest}\t{form}\t{reason:?}").unwrap();
                    continue;
                }
            };
            pixel = t.stage == HwStage::Ps;
            verify(&mut check, &t);
            let rows = t.user_data.iter().map(|u| format!("{},{},{:?},{}", u.index, u.slot, u.root, u.dword))
                .collect::<Vec<_>>().join("|");
            writeln!(results,
                "{digest}\t{form}\t{:?}\t{}\t{}\t{}\t{}\t{}\t{}\t{:?}\t{:?}\t{:?}\t{:?}\t{:?}\t{rows}",
                t.stage, blake3::hash(&t.dxil), t.root_dwords(), t.user_data_dwords(),
                t.indexed_srv_inputs().unwrap().len(), t.promoted_bundle, t.packed_shifts,
                t.promoted_table_srvs, t.promoted_srvs, t.promoted_cbvs, t.root_srvs, t.root_uavs,
            ).unwrap();
            std::fs::write(out.join(format!("{id}.{form}.dxil")), &t.dxil).unwrap();
            emitted += 1;
        }
    }
    eprintln!("observed bindings sources={} validated={emitted}", ids.len());
    assert!(emitted != 0);
}

#[test]
#[ignore = "trusted archived mesh bindings, SDK and a new private output directory"]
fn archived_mesh_bindings() {
    use std::fmt::Write;
    let mut check = Validator::load(Some(&Validator::default_path().unwrap())).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    // The actual 1M heap reserves the last slot and the title/null
    // boundary below the 131072 singles and 262144 staged views.
    // Default compiler globals omit the driver's heap clamps.
    emit::set_view_heap_limit(999_999);
    emit::set_view_title_limit(606_782);
    assert_eq!(emit::heap_view_slot(), 606_783);
    let keys = std::env::var("LARP_TEST_GRAPHICS_PAIRS").unwrap();
    let (_, data) = recordings(&keys);
    let dir = std::path::PathBuf::from(std::env::var_os("LARP_TEST_MESH_BIND_DIR").unwrap());
    assert!(dir.is_absolute());
    std::fs::create_dir(&dir).unwrap();
    let mut ids: Vec<_> = data.keys().collect();
    ids.sort();
    for id in ids {
        let source = &data[id];
        let t = emit::translate(source).unwrap();
        verify(&mut check, &t);
        let indexed = t.indexed_srv_inputs().unwrap().len();
        let mut report = format!(
            "source={}\nmodule={}\nroot={}\nwidth={}\nindexed={indexed}\nbundle={}\npacked={}\ntable={:?}\nroots={:?}\npromoted={:?}\n",
            blake3::hash(source), blake3::hash(&t.dxil), t.root_dwords(), t.user_data_dwords(),
            t.promoted_bundle, t.packed_shifts, t.promoted_table_srvs, t.root_srvs, t.promoted_srvs,
        );
        for row in &t.user_data {
            writeln!(report, "row={},{},{:?},{}", row.index, row.slot, row.root, row.dword).unwrap();
        }
        for key in crate::SWITCHES {
            if let Ok(value) = std::env::var(key) {
                assert!(!value.contains(['\r', '\n']));
                writeln!(report, "{key}={value}").unwrap();
            }
        }
        eprintln!("mesh-bind {id} {:?} root={} width={} indexed={indexed} bundle={}",
            t.stage, t.root_dwords(), t.user_data_dwords(), t.promoted_bundle);
        std::fs::write(dir.join(format!("{id}.base.dxil")), &t.dxil).unwrap();
        std::fs::write(dir.join(format!("{id}.bind.txt")), report).unwrap();
    }
}

#[test]
#[ignore = "trusted archived mesh inputs, SDK and fresh private sibling output"]
fn archived_table_siblings() {
    let mut check = Validator::load(Some(&Validator::default_path().unwrap())).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    let keys = std::env::var("LARP_TEST_GRAPHICS_PAIRS").unwrap();
    let (pairs, data) = recordings(&keys);
    let dir = std::path::PathBuf::from(std::env::var_os("LARP_TEST_TABLE_DIR").unwrap());
    assert!(dir.is_absolute());
    std::fs::create_dir(&dir).unwrap();
    let mut accepted = 0;
    let mut checked = 0;
    for (first, _) in pairs {
        let source = &data[first];
        let base = emit::translate(source).unwrap();
        verify(&mut check, &base);
        std::fs::write(dir.join(format!("{first}.base.dxil")), &base.dxil).unwrap();
        if let Some(sibling) = emit::project_mesh_tables(source, &base) {
            assert_ne!(&first[..4], "b7a8");
            eprintln!(
                "sibling {first} width={} entries={:?}",
                sibling.width, sibling.entries
            );
            assert_ne!(base.dxil, sibling.dxil);
            check.validate(&mut sibling.dxil.clone()).unwrap();
            std::fs::write(dir.join(format!("{first}.sibling.dxil")), &sibling.dxil).unwrap();
            accepted += 1;
        } else {
            eprintln!("declined {first}");
        }
        assert!(
            emit::translate(source).unwrap() == base,
            "sibling leaked into base"
        );
        checked += 1;
    }
    assert_eq!((accepted, checked), (2, 3));
}

#[test]
#[ignore = "trusted mesh/pixel sources, SDK validation and a new private dump directory"]
fn archived_column_pairs() {
    let mut check = Validator::load(Some(&Validator::default_path().unwrap())).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    let keys = std::env::var("LARP_TEST_GRAPHICS_PAIRS").unwrap();
    let (pairs, data) = recordings(&keys);
    let dir = std::path::PathBuf::from(std::env::var_os("LARP_TEST_COLUMN_DIR").unwrap());
    assert!(dir.is_absolute());
    std::fs::create_dir(&dir).unwrap();
    let mut seen = HashSet::new();
    for (first, pixel) in pairs {
        assert!(seen.insert(first));
        let geometry = emit::translate(&data[first]).unwrap();
        verify(&mut check, &geometry);
        assert_eq!(geometry.stage, HwStage::Ms);
        eprintln!(
            "layout {first} root={} width={} indexed={}",
            geometry.root_dwords(),
            geometry.user_data_dwords(),
            geometry.indexed_srv_inputs().unwrap().len()
        );
        for row in &geometry.user_data {
            eprintln!(
                "row {first} index={} slot={} root={:?} dword={}",
                row.index, row.slot, row.root, row.dword
            );
        }
        for (quad, label) in [(false, "plain"), (true, "quad")] {
            let ps = if quad {
                emit::translate_quad_masked(&data[pixel])
            } else {
                emit::translate(&data[pixel])
            }
            .unwrap();
            verify(&mut check, &ps);
            let save = |stage: &str, arm: &str, shader: &HostShader| {
                std::fs::write(
                    dir.join(format!("{first}.{label}.{stage}.{arm}.dxil")),
                    &shader.dxil,
                )
                .unwrap();
            };
            save("ms", "before", &geometry);
            save("ps", "before", &ps);
            let estimate = emit::mesh_column_savings(&geometry.dxil, &ps.dxil).unwrap();
            let result =
                emit::link_mesh_columns(&data[first], &data[pixel], &geometry.dxil, &ps.dxil, quad)
                    .unwrap();
            eprintln!("component link {first}+{pixel} {label} declared reduction {estimate}");
            assert_eq!(
                estimate,
                match &first[..4] {
                    "4d13" => 0,
                    "adc5" => 2048,
                    "b7a8" => 1024,
                    _ => panic!("unexpected pair"),
                }
            );
            if let Some((ms, consumer, bytes)) = result {
                assert_ne!(bytes, 0);
                assert_eq!(bytes, estimate);
                for (stage, before, after) in [("ms", &geometry, &ms), ("ps", &ps, &consumer)] {
                    verify(&mut check, after);
                    assert_eq!(metadata(before), metadata(after));
                    save(stage, "after", after);
                }
            } else {
                assert_eq!(estimate, 0);
            }
        }
    }
    assert_eq!(seen.len(), 3);
}

#[test]
#[ignore = "three trusted original MS programs, exact private control archives and a fresh output"]
fn archived_mesh_batches() {
    let sdk = Validator::default_path().unwrap();
    let mut check = Validator::load(Some(&sdk)).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    let profile = match std::env::var_os("LARP_TEST_BATCH_PROFILE") {
        None => "packed",
        Some(profile) if profile == "portable" => {
            // The headless interpreter's original pair omitted the live
            // heap clamps. Driver comparisons use their own ordinary archive.
            emit::set_view_heap_limit(999_999);
            emit::set_view_title_limit(606_782);
            assert_eq!(emit::heap_view_slot(), 606_783);
            "base"
        }
        _ => panic!("unexpected batch profile"),
    };
    let keys = std::env::var("LARP_TEST_GRAPHICS_PAIRS").unwrap();
    let (pairs, data) = recordings(&keys);
    let dest = std::path::PathBuf::from(std::env::var_os("LARP_TEST_BATCH_DIR").unwrap());
    let reference = std::path::PathBuf::from(std::env::var_os("LARP_TEST_BATCH_CONTROL").unwrap());
    let capacity = match std::env::var_os("LARP_TEST_BATCH_CAPACITY") {
        Some(k) => k.to_str().unwrap().parse::<u32>().unwrap(),
        None => 4,
    };
    assert!((2..=4).contains(&capacity));
    assert!(dest.is_absolute() && reference.is_absolute());
    std::fs::create_dir(&dest).unwrap();
    let mut seen = HashSet::new();
    for (first, _) in pairs {
        assert!(seen.insert(first));
        let source = &data[first];
        let mut shader = emit::translate(source).unwrap();
        let path = reference.join(format!("{first}.{profile}.dxil"));
        assert!(shader.dxil == std::fs::read(path).unwrap(), "ordinary control changed {first}");
        verify(&mut check, &shader);
        eprintln!("ordinary {first} width={} uav={:?} indexed={:?} half={}",
            shader.user_data_dwords(), shader.root_uavs, shader.root_indexed_views.len(), shader.half_accesses);
        let batch = |selected: &[u8], k| {
            emit::batch_mesh_stage_with_capacity(source, &shader, selected, k)
        };
        for invalid in [0, 1, 5, u32::MAX] {
            assert!(batch(&shader.dxil, invalid).is_none());
        }
        let bytes = batch(&shader.dxil, capacity)
            .unwrap_or_else(|| panic!("batch proof refused {first} k={capacity}"));
        assert!(batch(&bytes, capacity).is_none());
        if capacity == 4 {
            assert!(emit::batch_mesh_stage(source, &shader, &shader.dxil).unwrap() == bytes);
        }
        shader.dxil = bytes;
        verify(&mut check, &shader);
        std::fs::write(dest.join(format!("{first}.batch.dxil")), &shader.dxil).unwrap();
        eprintln!("batched {first} k={capacity} bytes={}", shader.dxil.len());
    }
    assert_eq!(seen.len(), 3);
}

#[test]
#[ignore = "selected trusted stage records and fresh private directory for SDK inspection"]
fn archived_packed_records() {
    let sdk = Validator::default_path().unwrap();
    let mut check = Validator::load(Some(&sdk)).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    let keys = std::env::var("LARP_TEST_GRAPHICS_PAIRS").unwrap();
    let (pairs, data) = recordings(&keys);
    let output = std::env::var_os("LARP_TEST_PACKED_DIR").unwrap();
    let dir = std::path::PathBuf::from(output);
    assert!(dir.is_absolute());
    std::fs::create_dir(&dir).unwrap();
    let mut seen = HashSet::new();
    for (first, _) in pairs {
        if !seen.insert(first) {
            continue;
        }
        let mut compiled = [false, true].map(|enabled| {
            crate::with_translation_setting(&emit::TEST_PACKED, Some(enabled), || {
                emit::translate(&data[first]).unwrap()
            })
        });
        let [base, packed] = &mut compiled;
        assert_eq!(metadata(base), metadata(packed));
        if base.stage != HwStage::Ms {
            assert!(base.dxil == packed.dxil);
        }
        for (tag, shader) in [("base", base), ("packed", packed)] {
            verify(&mut check, shader);
            std::fs::write(dir.join(format!("{first}.{tag}.dxil")), &shader.dxil).unwrap();
        }
    }
}

fn check_graphics_pairs() {
    let combined = std::env::var_os("LARP_TEST_GRAPHICS_STACK").is_some();
    if combined {
        for key in [
            "LARP_MESH_SCHEDULE",
            "LARP_MESH_EARLY_COUNTS",
            "LARP_MESH_FINAL_INDICES",
            "LARP_DENSE_USER_DATA",
        ] {
            assert_eq!(std::env::var(key).as_deref(), Ok("1"), "{key}");
        }
        for key in ["LARP_INDEXED_SRVS", "LARP_TEST_GRAPHICS_MODE"] {
            assert_eq!(std::env::var(key).as_deref(), Ok("adaptive"), "{key}");
        }
    }
    let sdk = Validator::default_path().unwrap();
    let mut check = Validator::load(Some(&sdk)).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    let keys = std::env::var("LARP_TEST_GRAPHICS_PAIRS").unwrap();
    let (pairs, data) = recordings(&keys);
    for (first, pixel) in pairs {
        for masked in [false, true] {
            eprintln!("pair={first}+{pixel} masked={masked}");
            if std::env::var_os("LARP_TEST_REQUIRE_LINK").is_some() {
                crate::with_translation_setting(&EARLY_DISABLED, !combined, || {
                    mixed_links(&data[first], &data[pixel], masked, &mut check)
                });
                continue;
            }
            let base = lower_pair(&data[first], &data[pixel], masked, false, &mut check);
            if std::env::var("LARP_MESH_EARLY_COUNTS").as_deref() == Ok("report") {
                // Isolate call placement from all other mesh passes and ABI changes.
                let early = crate::with_translation_setting(&EARLY_DISABLED, false, || {
                    lower_pair(&data[first], &data[pixel], masked, false, &mut check)
                });
                assert_eq!((base.2, base.3), (early.2, early.3));
                assert_eq!(metadata(&base.0), metadata(&early.0));
                assert_eq!(base.1, early.1);
                if base.0.stage != HwStage::Ms {
                    assert!(base.0.dxil == early.0.dxil);
                }
                eprintln!(
                    "early counts isolated stage={:?} changed={} bytes={}->{}",
                    base.0.stage,
                    base.0.dxil != early.0.dxil,
                    base.0.dxil.len(),
                    early.0.dxil.len()
                );
            }
            if !masked && std::env::var_os("LARP_TEST_MESH_PASSES").is_some() {
                mesh_variants(&data[first], &base.0, &mut check);
            }
            let candidate = lower_pair(&data[first], &data[pixel], masked, true, &mut check);
            if combined {
                // Exercise production selection with no test overrides. The
                // mesh passes must leave the adaptive ABI intact and must
                // not perturb non-mesh shader code.
                crate::with_translation_setting(&EARLY_DISABLED, false, || {
                    FOLDS.set(0);
                    let geometry = emit::translate(&data[first]).unwrap();
                    let ps = if masked {
                        emit::translate_quad_masked(&data[pixel])
                    } else {
                        emit::translate(&data[pixel])
                    }
                    .unwrap();
                    verify(&mut check, &geometry);
                    verify(&mut check, &ps);
                    assert_eq!(metadata(&geometry), metadata(&candidate.0));
                    assert_eq!(ps, candidate.1);
                    if geometry.stage != HwStage::Ms {
                        assert!(geometry.dxil == candidate.0.dxil);
                    }
                    eprintln!(
                        "integrated stage={:?} merges={} bytes={}->{} root={}",
                        geometry.stage,
                        FOLDS.get(),
                        candidate.0.dxil.len(),
                        geometry.dxil.len(),
                        geometry.root_dwords() + ps.root_dwords()
                    );
                });
            }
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
