//! Offscreen driver preflight. Read the recording directly, never open it
//! as an output cache. Each compiler configuration needs a fresh process.

use super::*;
use crate::pipeline::host::HostPipeline;
use std::{env, fs, path::PathBuf};

#[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
fn check_batch_root(pso: &HostPipeline) {
    use crate::pipeline::host::SrvTarget;
    use larp_shader::emit;

    // Independently reconstruct every ordinary parameter from the retained
    // stage plans. An indexed view occupies a word inside b0, a bundle a
    // single table, and a shared system SRV a single two-DWORD descriptor.
    let batch = pso.batch.as_deref().unwrap();
    assert!((1..=64).contains(&batch.parameters) && batch.param < batch.parameters);
    assert!((2..=4).contains(&batch.capacity));
    assert!((8..=32).contains(&batch.width) && batch.width % 4 == 0);
    let mut costs = vec![0u32; batch.parameters as usize];
    let mut charge = |param: u32, dwords: u32| {
        assert!((1..=64).contains(&dwords));
        assert_eq!(std::mem::replace(&mut costs[param as usize], dwords), 0);
    };
    for (i, stage) in pso.stages.iter().enumerate() {
        assert!(stage.root_uavs.is_empty() && stage.promoted_table_uavs.is_empty()
            && stage.promoted_uav_bundle.is_none());
        if let Some((param, width)) = stage.user_data {
            charge(param, width);
        }
        for &(_, param) in &stage.root_cbvs {
            charge(param, 2);
        }
        for &(slot, param) in &stage.root_srvs {
            if i == 1 && pso.stages[0].root_srvs.contains(&(slot, param)) {
                assert!(matches!(slot, emit::SLOT_SHIFTS | emit::SLOT_STRIDES | emit::SLOT_MEMORY));
                continue;
            }
            charge(param, if slot == emit::SLOT_TABLES { 1 } else { 2 });
        }
        for &(_, _, param) in &stage.promoted_cbvs {
            charge(param, 2);
        }
        for &(_, _, _, _, param) in &stage.promoted_srvs {
            charge(param, 2);
        }
        for &(_, _, _, _, target) in &stage.promoted_table_srvs {
            match target {
                SrvTarget::Table(param) => charge(param, 1),
                SrvTarget::Word(word) => assert!(u32::from(word) < stage.user_data.unwrap().1),
            }
        }
        if let Some(bundle) = &stage.promoted_bundle {
            charge(bundle.param, 1);
        }
        for &(_, _, _, param) in &stage.promoted_samplers {
            charge(param, 1);
        }
    }
    assert!(!costs.contains(&0));
    assert_eq!(costs[batch.param as usize], batch.width);
    let ordinary = costs.iter().sum::<u32>();
    let widened = ordinary + batch.width * (batch.capacity - 1);
    assert!(widened <= 64 && (batch.capacity == 4 || widened + batch.width > 64));
    eprintln!("batch root ordinary={ordinary} widened={widened} parameters={}", batch.parameters);
    if env::var("LARP_TEST_BATCH_CENSUS").as_deref() == Ok("1") {
        crate::draw::check_batch_census(pso);
    }
}

#[test]
#[ignore = "needs a trusted private history, hardware, shader pack and stage pair selection"]
fn archived_graphics_driver() {
    let dir =
        PathBuf::from(env::var_os("LARP_TEST_PSO_CACHE").expect("recorded pipelines directory"));
    let selection =
        env::var("LARP_TEST_GRAPHICS_PAIRS").expect("first+pixel hashes separated by commas");
    let mut counts = HashMap::new();
    let mut needed = HashSet::new();
    for pair in selection.split(',') {
        let (first, pixel) = pair.split_once('+').unwrap();
        for hash in [first, pixel] {
            assert!(hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
            needed.insert(hash);
        }
        assert!(counts.insert((first, pixel), 0usize).is_none());
    }
    let bytes = fs::read(dir.join(FILE)).unwrap();
    let (records, whole) = parse(&bytes);
    assert_eq!(whole, bytes.len() as u64, "truncated pipeline records");
    let file = fs::File::open(dir.join(SHADERS_FILE)).unwrap();
    let size = file.metadata().unwrap().len();
    let (mut stored, read) =
        parse_shaders(BufReader::with_capacity(IO_BUFFER, file), Some(&needed)).unwrap();
    assert_eq!(read, size, "truncated shader records");
    assert_eq!(stored.len(), needed.len(), "missing shader records");
    crate::shader_replace::open().unwrap();
    crate::shader_cache::prepare_host_for_cache().unwrap();
    let mut accepted = 0;
    let mut twins = 0;
    let mut indexed = 0;
    let mut fallback = 0;
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    let mut projected = 0;
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    let mut records_built = 0;
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    let mut raw_built = 0;
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    let mut batches = 0;
    for record in &records {
        if record.shaders.len() != 2 {
            continue;
        }
        let find = |name: &str| {
            record
                .shaders
                .iter()
                .find(|(s, _)| *s == name)
                .map(|(_, h)| h.as_str())
        };
        let (Some(first), Some(ps)) = (find("mesh").or_else(|| find("vertex")), find("pixel"))
        else {
            continue;
        };
        let Some(count) = counts.get_mut(&(first, ps)) else {
            continue;
        };
        *count += 1;
        let state = record.graphics().expect("missing graphics stream");
        let shaders: Vec<_> = record
            .shaders
            .iter()
            .map(|(s, h)| stored.get_mut(h).unwrap().resolve(s))
            .collect();
        let key = record.key();
        let make = || HostPipeline::new(&shaders, Some(&state), false);
        #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
        let (pipeline, names) = crate::pipeline::blobs::with_record_receipts(make);
        #[cfg(not(all(windows, feature = "replay", not(feature = "diagnostics"))))]
        let pipeline = make();
        let Some(pso) = pipeline else {
            eprintln!("refused {key} {first}+{ps}");
            continue;
        };
        #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
        {
            let baseline = crate::pipeline::blobs::take_last_name();
            let expected = pso
                .record
                .as_ref()
                .map_or(0, |pair| 1 + usize::from(pair.raw.is_some()));
            assert_eq!(names.len(), expected + usize::from(pso.batch.is_some()));
            for (i, (role, name)) in names.iter().enumerate() {
                assert_eq!(*role, if pso.batch.is_some() { "batch" } else { ["record", "raw"][i] });
                assert_eq!(name.len(), 32);
                assert_ne!(Some(name), baseline.as_ref());
            }
            assert!(names.len() < 2 || names[0].1 != names[1].1);
        }
        assert!(!pso.compute && pso.stages.len() == 2);
        if first == "4d13d75c51c8ffca"
            && let Some(dir) = env::var_os("LARP_TEST_MESH_BIND_DIR")
        {
            check_mesh_binding(&pso.stages[0], PathBuf::from(dir));
        }
        let mut words = 0;
        let mut replacements = 0;
        for stage in &pso.stages {
            let t = stage.translated();
            if let Some(folder) = env::var_os("LARP_TEST_LAYOUT_DIR") {
                check_partition(stage, &PathBuf::from(folder));
            }
            assert_eq!(
                crate::shader_replace::stage_name(t.host.stage),
                Some(stage.shader.stage)
            );
            indexed += usize::from(t.host.indexed_srvs());
            fallback += usize::from(stage.fallback || stage.lean);
            words += stage.user_data.map_or(0, |(_, n)| n);
            replacements += usize::from(t.replaced);
        }
        accepted += 1;
        #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
        if let Some(batch) = pso.batch.as_deref() {
            assert!(pso.mesh && pso.record.is_none() && pso.table_sibling.is_none());
            assert!(pso.grade.is_none() && !pso.quad_stage && replacements == 0);
            assert!(pso.stages.iter().all(|s| !s.fallback && !s.lean && !s.quad));
            assert_eq!(pso.stages[0].user_data, Some((batch.param, batch.width)));
            check_batch_root(&pso);
            assert!(batch.pso != pso.pso && batch.root != pso.root);
            batches += 1;
            eprintln!("mesh batch {first}+{ps} width={} rows={} param={}", batch.width, batch.capacity, batch.param);
        }
        #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
        if let Some(alternate) = pso.table_sibling.as_deref() {
            assert!(pso.mesh && !pso.compute && replacements == 0);
            assert_ne!(alternate.pso, pso.pso);
            assert_eq!(pso.stages[0].user_data.unwrap().1, alternate.width);
            assert_eq!(
                alternate.width as usize,
                (pso.stages[0].translated().host.user_data.len() + alternate.entries.len())
                    .next_multiple_of(4)
            );
            eprintln!(
                "mesh sibling {first}+{ps} width={} entries={:?}",
                alternate.width, alternate.entries
            );
            projected += 1;
        }
        #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
        if let Some(pair) = pso.record.as_deref() {
            let alt = &pair.pipeline;
            assert!(pso.mesh && alt.mesh && replacements == 0);
            assert_ne!(alt.root, pso.root);
            assert_ne!(alt.pso, pso.pso);
            assert!(alt.record.is_none() && pso.table_sibling.is_none());
            assert_eq!(alt.stages.len(), 2);
            let table = pair.raw.as_ref().and_then(|a| a.table.as_deref());
            for (i, (src, dst)) in pso.stages.iter().zip(&alt.stages).enumerate() {
                let mut width = src.user_data.unwrap().1;
                if i == 0
                    && let Some(t) = table
                {
                    assert_eq!(t.first, dst.translated().host.user_data.len());
                    assert_eq!(
                        (t.first + t.entries.len()).next_multiple_of(4),
                        t.width as usize
                    );
                    assert!(t.width >= width);
                    width = t.width;
                    eprintln!(
                        "joint record {first}+{ps} first={} width={} entries={:?}",
                        t.first, width, t.entries
                    );
                }
                assert_eq!(dst.user_data, Some((0, width)));
                assert!(std::ptr::eq(src.translated(), dst.translated()));
            }
            records_built += 1;
            if let Some(view) = pair.raw.as_ref() {
                assert_ne!(view.pso, alt.pso);
                assert_ne!(view.pso, pso.pso);
                assert!(
                    view.count() >= 2 && view.count() as usize <= alt.stages[1].promoted_srvs.len()
                );
                raw_built += 1;
                eprintln!("raw record {first}+{ps} views={}", view.count());
            }
            eprintln!("draw record {first}+{ps} words={words}");
        }
        if pso.grade.as_ref().is_some_and(|t| t.variant == crate::pipeline::host::grade::Variant::Bundle) {
            let ps = &pso.stages[1];
            assert!(crate::draw::fullscreen_capture::binding_contract(ps),
                "grading PS table requirements {:?}", ps.plan.tables.iter().map(|p| {
                    (p.slot, p.every_slot, &p.named, &p.halves)
                }).collect::<Vec<_>>());
        }
        twins += usize::from(pso.grade.is_some());
        if let Some(dir) = env::var_os("LARP_TEST_ORIGINAL_DIR")
            && let Some(twin) = pso.grade.as_deref()
        {
            use std::io::Write as _;
            let original = twin.original.as_ref().expect("original grading pipeline not captured");
            let dir = PathBuf::from(dir).join(&key);
            fs::create_dir(&dir).unwrap();
            let mut report = String::new();
            original.save(&dir, &mut report).unwrap();
            fs::File::create_new(dir.join("receipt.txt")).unwrap().write_all(report.as_bytes()).unwrap();
            eprintln!("original grading pipeline matched {key}");
        }
        eprintln!(
            "accepted {key} {first}+{ps} words={words} replacements={replacements} twin={}",
            pso.grade.is_some()
        );
    }
    let expected: usize = counts.values().sum();
    eprintln!(
        "driver accepted={accepted}/{expected} pairs={} indexed_stages={indexed} fallback_stages={fallback} twins={twins}",
        counts.len()
    );
    assert!(
        counts.values().all(|&count| count > 0),
        "missing pairs {counts:?}"
    );
    assert_eq!(accepted, expected);
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    if let Ok(n) = env::var("LARP_TEST_BATCH_COUNT") {
        eprintln!("driver batches={batches}");
        assert_eq!(batches, n.parse::<usize>().unwrap());
    }
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    if let Ok(n) = env::var("LARP_TEST_RECORD_COUNT") {
        if let Ok(count) = env::var("LARP_TEST_RAW_COUNT") {
            eprintln!("driver raw records={raw_built}");
            assert_eq!(raw_built, count.parse::<usize>().unwrap());
        }
        eprintln!("driver records={records_built}");
        assert_eq!(records_built, n.parse::<usize>().unwrap());
    }
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    if let Ok(n) = env::var("LARP_TEST_PROJECTED_COUNT") {
        eprintln!("driver projected={projected}");
        assert_eq!(projected, n.parse::<usize>().unwrap());
    }
    if crate::pipeline::mesh_prune::columns::enabled() {
        let (linked, refused) = crate::pipeline::mesh_prune::columns::counts();
        eprintln!("driver linked={linked} refused={refused}");
        assert_eq!(refused, 0, "column link required a fallback");
        assert!(linked > 0, "no linked mesh PSO exercised");
    }
    if env::var_os("LARP_FULLSCREEN_TWIN").is_some() {
        assert!(twins > 0, "no compatible grading PSO");
    }
}

// Match generated code and actual host targets separately. A valid PSO
// can still be wrong if its runtime input plan uses the old index order.
fn check_partition(stage: &crate::pipeline::host::Stage, folder: &std::path::Path) {
    use crate::pipeline::host::SrvTarget;
    let t = stage.translated();
    assert!(folder.is_absolute() && !stage.fallback && !stage.lean && !stage.quad && !t.replaced);
    let name = &stage.shader.hash;
    let bytes = t.dxil.lock().unwrap().clone().unwrap();
    let archived = fs::read(folder.join(format!("{name}.base.dxil"))).unwrap();
    assert_eq!(blake3::hash(&bytes), blake3::hash(&archived), "{name}");
    let h = &t.host;
    let words = h.indexed_srv_inputs().unwrap();
    let logical = &h.promoted_table_srvs;
    let bundle = stage.promoted_bundle.as_ref().map_or(0, |b| b.entries.len());
    let direct = stage.promoted_table_srvs.len().checked_sub(words.len()).unwrap();
    assert_eq!(direct + words.len() + bundle, logical.len());
    let mut params = HashSet::new();
    for (i, &(shift, slot, entry, shape, target)) in stage.promoted_table_srvs.iter().enumerate() {
        let (reg, s, e, k) = logical[i];
        assert_eq!((slot, entry, shape), (s, e, k));
        assert_eq!(shift, if shape == 11 { 15 - reg } else { 255 });
        match target {
            SrvTarget::Table(p) => assert!(i < direct && params.insert(p)),
            SrvTarget::Word(w) => {
                let word = words[i - direct];
                assert_eq!((word.index, word.slot, word.dword & 255), (w.into(), s, reg.into()));
                assert_eq!(word.dword >> 9, direct as u32);
            }
        }
    }
    if let Some(b) = &stage.promoted_bundle {
        assert!(params.insert(b.param));
        let tail = &logical[direct + words.len()..];
        assert_eq!(usize::from(h.promoted_bundle), tail.len());
        for (&(reg, s, e, k), &(off, shift, slot, entry, shape)) in tail.iter().zip(&b.entries) {
            assert_eq!((slot, entry, shape), (s, e, k));
            assert_eq!(u32::from(reg - tail[0].0), u32::from(off));
            assert_eq!(shift, if shape == 11 { 15 - reg } else { 255 });
        }
    }
    assert!(h.root_dwords() <= larp_shader::emit::stage_root_cap(h.stage));
    eprintln!("layout {name} fixed={direct} indexed={} bundled={bundle} root={}", words.len(), h.root_dwords());
}

#[test]
#[ignore = "trusted compute history, exact exported DXIL and isolated D3D12 host"]
fn archived_compute_layout() {
    let dir = PathBuf::from(env::var_os("LARP_TEST_PSO_CACHE").unwrap());
    let folder = PathBuf::from(env::var_os("LARP_TEST_LAYOUT_DIR").unwrap());
    let selection = env::var("LARP_TEST_COMPUTE_IDS").unwrap();
    let ids: Vec<_> = selection.split(',').collect();
    let needed: HashSet<_> = ids.iter().copied().collect();
    assert_eq!(ids.len(), needed.len());
    assert!(ids.iter().all(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())));
    let replacements = env::var("LARP_TEST_EXPECT_COMPUTE_REPLACEMENTS").unwrap_or_default();
    let replaced: HashSet<_> = replacements.split(',').filter(|s| !s.is_empty()).collect();
    assert!(replaced.is_subset(&needed));
    let bytes = fs::read(dir.join(FILE)).unwrap();
    let (records, whole) = parse(&bytes);
    assert_eq!(whole, bytes.len() as u64);
    let file = fs::File::open(dir.join(SHADERS_FILE)).unwrap();
    let size = file.metadata().unwrap().len();
    let (mut stored, read) = parse_shaders(BufReader::with_capacity(IO_BUFFER, file), Some(&needed)).unwrap();
    assert_eq!(read, size);
    assert_eq!(stored.len(), needed.len());
    crate::shader_replace::open().unwrap();
    crate::shader_cache::prepare_host_for_cache().unwrap();
    for id in &ids {
        assert!(records.iter().any(|r| matches!(&r.shaders[..], [("compute", h)] if h == *id)),
            "no compute pipeline for {id}");
        let shader = stored.get_mut(*id).unwrap().resolve("compute");
        let pso = HostPipeline::new(&[shader], None, false).unwrap();
        assert!(pso.compute && pso.stages.len() == 1);
        let stage = &pso.stages[0];
        let t = stage.translated();
        eprintln!("compute {id} replaced={} fallback={} lean={} quad={}",
                  t.replaced, stage.fallback, stage.lean, stage.quad);
        if replaced.contains(id) {
            // An installed replacement has its own interface. Require the
            // expected file verbatim and compare interface receipts in both
            // arms. Never count it as a changed translated layout.
            assert!(t.replaced && !stage.fallback && !stage.lean && !stage.quad);
            let pack = PathBuf::from(env::var_os("LARP_SHADER_REPLACE").unwrap());
            let actual = t.dxil.lock().unwrap().clone().unwrap();
            let expected = fs::read(pack.join(format!("{id}.compute.dxil"))).unwrap();
            assert!(actual.as_ref() == &expected[..]);
            let abi = format!("{:?}", t.host);
            eprintln!("replacement {id} code={} abi={}", blake3::hash(&actual), blake3::hash(abi.as_bytes()));
        } else {
            check_partition(stage, &folder);
        }
    }
    eprintln!("compute layouts accepted={} installed={}", ids.len() - replaced.len(), replaced.len());
}

fn check_mesh_binding(stage: &crate::pipeline::host::Stage, dir: PathBuf) {
    use crate::pipeline::host::SrvTarget;
    assert!(dir.is_absolute() && !stage.fallback && !stage.lean && !stage.quad);
    let t = stage.translated();
    assert!(!t.replaced && t.host.packed_shifts);
    let bytes = t.dxil.lock().unwrap().clone().unwrap();
    let expected = fs::read(dir.join("4d13d75c51c8ffca.base.dxil")).unwrap();
    if expected != &*bytes {
        let difference = expected.iter().zip(bytes.iter()).position(|(a, b)| a != b);
        eprintln!("actual/expected {} / {} bytes, first delta {:?}, root={} tables={:?}",
            bytes.len(), expected.len(), difference, t.host.root_dwords(), t.host.promoted_table_srvs);
        let dst = PathBuf::from(env::var_os("LARP_DATA_DIR").unwrap());
        fs::create_dir_all(&dst).unwrap();
        let mut copy = fs::File::create_new(dst.join("4d13.driver.dxil")).unwrap();
        std::io::Write::write_all(&mut copy, &bytes).unwrap();
    }
    assert_eq!(blake3::hash(&bytes), blake3::hash(&expected));
    let mode = env::var("LARP_MESH_BIND").unwrap_or_default();
    let (root, width) = match mode.as_str() {
        "" => (17, 12),
        "singles" => (16, 8),
        "bundle" => (14, 8),
        _ => panic!("unexpected layout"),
    };
    assert_eq!(stage.user_data.unwrap().1, width);
    assert_eq!(t.host.root_dwords(), root);
    let entries = [40, 43, 60];
    if mode == "bundle" {
        let plan = stage.promoted_bundle.as_ref().unwrap();
        assert!(stage.promoted_table_srvs.is_empty());
        assert_eq!(plan.count, 3);
        assert_eq!(plan.entries, [(0,15,0,40,11), (1,14,0,43,11), (2,13,0,60,11)]);
    } else {
        assert!(stage.promoted_bundle.is_none());
        assert_eq!(stage.promoted_table_srvs.len(), 3);
        let mut distinct = HashSet::new();
        for (i, &(shift, slot, entry, shape, target)) in stage.promoted_table_srvs.iter().enumerate() {
            assert_eq!((shift, slot, entry, shape), (15 - i as u8, 0, entries[i], 11));
            match target {
                SrvTarget::Table(p) => assert!(mode == "singles" && distinct.insert(p)),
                SrvTarget::Word(w) => assert!(mode.is_empty() && usize::from(w) == i + 6),
            }
        }
    }
    eprintln!("raw mesh checked width={width} root={root} mode={mode:?}");
}
