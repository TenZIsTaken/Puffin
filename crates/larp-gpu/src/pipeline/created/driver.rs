//! Offscreen driver preflight. Read the recording directly, never open it
//! as an output cache. Each compiler configuration needs a fresh process.

use super::*;
use crate::pipeline::host::HostPipeline;
use std::{env, fs, path::PathBuf};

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
            assert_eq!(names.len(), expected);
            for (i, (role, name)) in names.iter().enumerate() {
                assert_eq!(*role, ["record", "raw"][i]);
                assert_eq!(name.len(), 32);
                assert_ne!(Some(name), baseline.as_ref());
            }
            assert!(names.len() < 2 || names[0].1 != names[1].1);
        }
        assert!(!pso.compute && pso.stages.len() == 2);
        let mut words = 0;
        let mut replacements = 0;
        for stage in &pso.stages {
            let t = stage.translated();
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
