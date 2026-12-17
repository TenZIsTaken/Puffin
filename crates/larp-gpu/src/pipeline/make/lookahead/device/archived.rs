//! Offscreen replay of the route-specific part of the title's creation
//! phases. The scoring input is not opened until after the actual phase
//! fence and a snapshot of all resident matches. This is no timing model
//! of the other startup work, title recording, or the resulting frames.
use super::{blobs, created, make, setup, until};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering::Relaxed},
};
use std::time::Instant;
use std::{env, fs};

fn keys(path: &Path, width: usize, limit: usize) -> Vec<String> {
    let mut unique = HashSet::new();
    let mut result = Vec::new();
    for key in fs::read_to_string(path).unwrap().lines() {
        assert!(
            key.len() == width
                && key
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        );
        assert!(result.len() < limit && unique.insert(key.to_owned()));
        result.push(key.to_owned());
    }
    assert!(!result.is_empty());
    result
}

// Copy only files from the configured seed. No fallback to a generated
// shader from a replay output. A cache miss fails a warm-shader run.
fn stage_shaders(out: &Path) {
    let Some(path) = env::var_os("LARP_TEST_PSO_SHADER_LIST") else {
        return;
    };
    let seed = PathBuf::from(env::var_os("LARP_TEST_PSO_CACHE").unwrap())
        .canonicalize()
        .unwrap();
    let original = seed
        .parent()
        .unwrap()
        .join("shaders")
        .canonicalize()
        .unwrap();
    assert!(!out.canonicalize().unwrap().starts_with(&original));
    let names = keys(Path::new(&path), 64, 1024);
    let mut bytes = 0;
    for name in &names {
        let (prefix, file) = name.split_at(2);
        let source = original.join(prefix).join(file).canonicalize().unwrap();
        assert!(source.starts_with(&original));
        let data = fs::read(source).unwrap();
        let (body, seal) = data.split_last_chunk::<{ blake3::OUT_LEN }>().unwrap();
        let mut digest = blake3::Hasher::new();
        digest.update(blake3::Hash::from_hex(name).unwrap().as_bytes());
        digest.update(body);
        assert!(digest.finalize().as_bytes() == seal, "invalid seed shader");
        let dir = out.join("shaders").join(prefix);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(file), &data).unwrap();
        bytes += data.len();
    }
    eprintln!("route_fixture staged_shaders={} bytes={bytes}", names.len());
}

// The same tiny, frozen set of content-addressed driver files in both
// arms. Copy only bytes under the test seed into the new output. No
// manifest or index shortcut: normal host creation validates every load.
fn stage(out: &Path) {
    let seed = PathBuf::from(env::var_os("LARP_TEST_PSO_CACHE").unwrap());
    let quad = seed.join("quad-pipelines.txt");
    if quad.is_file() {
        fs::copy(quad, out.join("quad-pipelines.txt")).unwrap();
    }
    let Some(path) = env::var_os("LARP_TEST_PSO_BLOB_LIST") else {
        return;
    };
    let names = keys(Path::new(&path), 32, 128);
    let mut bytes = 0;
    for name in &names {
        let (prefix, file) = name.split_at(2);
        let dir = out.join("blobs").join(prefix);
        fs::create_dir_all(&dir).unwrap();
        let src = seed.join("blobs").join(prefix).join(file);
        assert!(
            src.canonicalize()
                .unwrap()
                .starts_with(seed.canonicalize().unwrap())
        );
        bytes += fs::copy(src, dir.join(file)).unwrap();
        assert!(blobs::valid_payload(name));
    }
    eprintln!("route_fixture staged_files={} bytes={bytes}", names.len());
}

fn local(catalog: &[created::Listed], take: impl Fn(&str) -> bool) -> Vec<Arc<make::Pending>> {
    let mut scan = created::KeyScan::default();
    let rows: Vec<_> = catalog
        .iter()
        // Draw/dispatch stall logs can name compute jobs. They never
        // enter the production route matcher, even on a shared hash.
        .filter(|r| {
            !r.shaders.is_empty() && !r.shaders.iter().any(|(stage, _)| *stage == "compute")
        })
        .filter(|record| take(&scan.key(record)))
        .filter(|record| record.graphics().is_some())
        .collect();
    let hashes = rows
        .iter()
        .flat_map(|r| r.shaders.iter().map(|(_, h)| h.as_str()))
        .collect();
    let mut shaders = created::selected_containers(&hashes);
    rows.into_iter()
        .map(|r| {
            let stages = r
                .shaders
                .iter()
                .map(|(stage, hash)| {
                    let shader = shaders
                        .get_mut(hash)
                        .expect("missing local shader")
                        .resolve(stage);
                    assert!(shader.stage == *stage && shader.hash == *hash);
                    shader
                })
                .collect();
            let graphics = r.graphics().expect("validated local graphics record");
            let p = make::shared(make::Pending::new(stages, Some(graphics)));
            assert!(
                p.graphics.is_some() && !p.computes(),
                "expected a graphics PSO"
            );
            assert!(
                p.key() == r.key(),
                "resolved state differs from recorded state"
            );
            p
        })
        .collect()
}

fn counts() -> (u64, u64) {
    (blobs::LOADED.load(Relaxed), blobs::MADE.load(Relaxed))
}

pub(super) fn run() {
    let out = setup();
    stage(&out);
    stage_shaders(&out);
    assert!(make::forecast::enabled() && make::quad_variant_waits());
    assert!(env::var_os("LARP_TEST_PSO_TIGHT").is_none());
    let treatment = env::var_os("LARP_PSO_ROUTE_HISTORY").is_some();
    let slots = make::route_history::slots();
    assert_eq!(treatment, slots > 0);
    let before = fs::read(out.join("drawn-pipelines.txt")).unwrap();
    let catalog = created::list();
    let known = make::prior_draws();
    let masks = make::prior_quads();
    static HEARTBEAT: AtomicU64 = AtomicU64::new(0);
    make::feed_watchdog_at(std::ptr::addr_of!(HEARTBEAT) as usize);
    assert!(make::waits_for_all() && make::workers());
    assert_eq!(counts(), (0, 0));

    // Reconstruct all possible local route matches from the frozen creation
    // streams in catalogue order, including previously undrawn variants.
    let scan = Instant::now();
    let jobs = local(&catalog, |key| {
        make::route_history::contains(key) || make::route_history::contains(&make::quad_key(key))
    });
    let scan_us = scan.elapsed().as_micros();
    let phase = Instant::now();
    make::set_worker_phase(&make::AT_PHASES, true);
    let resident = make::PHASE_PRELOADS.during(|| {
        for p in &jobs {
            let (drawn, variant) = make::drawn_history(p.key(), known, masks);
            make::route_history::created(p, drawn, variant);
        }
        make::wait_until_all_made();
        let shared = make::SHARED.lock().unwrap();
        let mut resident = HashMap::new();
        let mut matched = 0;
        for p in shared.iter().flat_map(|t| t.values()) {
            assert!(!p.requested_or_hinted());
            if p.preload_tier() == make::TIER_ROUTE {
                matched += 1;
                assert!(make::route_history::contains(p.key()) && !known.contains(p.key()));
                if make::peek(p).is_some() {
                    resident.insert(p.key().to_owned(), Arc::clone(p));
                }
            }
        }
        let (loads, builds) = counts();
        let held = resident.len();
        let phase_us = phase.elapsed().as_micros();
        eprintln!(
            "route_fixture donor={treatment} slots={slots} matched={matched} resident={held} \
             scan_us={scan_us} phase_us={phase_us} loads={loads} builds={builds}"
        );
        assert!(matched <= slots && (!treatment || matched > 0));
        assert_eq!(loads + builds, held as u64);
        resident
    });
    assert!(make::lookahead::SEEN.lock().unwrap().events.is_empty());
    assert_eq!(fs::read(out.join("drawn-pipelines.txt")).unwrap(), before);

    // Neither the target list nor its size was available to the selector.
    // This fixture intentionally scores only exact undrawn base graphics.
    let path = env::var_os("LARP_TEST_PSO_TARGETS").unwrap();
    let targets = keys(Path::new(&path), 32, 64);
    let actual: HashMap<_, _> = local(&catalog, |k| targets.iter().any(|t| t == k))
        .into_iter()
        .map(|p| (p.key().to_owned(), p))
        .collect();
    assert_eq!(actual.len(), targets.len());
    let mut hits = 0;
    let mut total_us = 0;
    for (i, key) in targets.iter().enumerate() {
        let p = &actual[key];
        assert!(!known.contains(key) && !p.requested_or_hinted());
        let selected = make::route_history::contains(key);
        let retained = resident.get(key);
        if let Some(q) = retained {
            assert!(selected && Arc::ptr_eq(q, p) && make::peek(p).is_some());
            hits += 1;
        }
        let (loads, builds) = counts();
        let started = Instant::now();
        let host = make::ready(p).expect("required exact host PSO");
        let us = started.elapsed().as_micros();
        total_us += us;
        assert!(std::ptr::eq(host, make::ready(p).unwrap()));
        assert_eq!(host.stages.len(), p.shaders.len());
        for stage in &host.stages {
            assert!(p.shaders.iter().any(|s| Arc::ptr_eq(s, &stage.shader)));
        }
        until("demand drain", 30, || make::waiting() == 0);
        let (after_loads, after_builds) = counts();
        if retained.is_some() {
            assert_eq!((loads, builds), (after_loads, after_builds));
        }
        eprintln!(
            "route_fixture ord={} selected={selected} retained={} first_us={us} loads={} builds={}",
            i + 1,
            retained.is_some(),
            after_loads - loads,
            after_builds - builds
        );
    }
    assert_eq!(
        make::lookahead::SEEN.lock().unwrap().events.len(),
        targets.len()
    );
    blobs::drain_history(resident.len() + targets.len() - hits).unwrap();
    if env::var_os("LARP_TEST_PSO_SHADER_LIST").is_some() {
        let (hits, misses) = crate::shader_cache::counts();
        assert!(hits > 0 && misses == 0, "missing seed shader in warm trial");
    }
    eprintln!(
        "route_fixture demands={} retained={hits} serial_first_us={total_us}",
        targets.len()
    );
    blobs::end();
}
