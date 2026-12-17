//! Private offscreen PSO fixture. The production worker pool lives to process
//! exit, so this test must be the only one in a fresh test process.
#![cfg(all(test, windows, feature = "replay", not(feature = "diagnostics")))]

use super::super as make;
use crate::pipeline::{blobs, created};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

mod archived;

#[test]
#[ignore = "isolated D3D12, fresh output, strict lazy Optimized, frozen donor optional, LARP_TEST_PSO_TARGETS"]
fn archived_route_first_demands() {
    archived::run();
}

fn until(label: &str, seconds: u64, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(seconds),
            "timeout waiting for {label}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "run alone with --exact, D3D12, private LARP_TEST_PSO_CACHE and a new LARP_TEST_PSO_OUTPUT"]
fn exact_in_world_compilation() {
    let out = setup();
    run_known(out, None);
}

#[test]
#[ignore = "isolated D3D12 process with a fresh output, Optimized flags and >=2 processors"]
fn strict_wait_releases_the_background_owner() {
    let out = setup();
    let inherited = make::urgency::sample().mask;
    assert!(inherited.count_ones() >= 2);
    let subset = inherited & inherited.wrapping_neg();
    crate::set_pipeline_background_mask(subset);
    assert!(make::lead::enabled());
    run_known(out, Some((subset, inherited)));
}

fn setup() -> PathBuf {
    assert!(
        env::args_os().any(|a| a == "--exact"),
        "run this test by exact name in a fresh process"
    );
    assert!(blobs::dir().is_none() && make::WORKER_POOL.get().is_none());
    assert!(super::enabled() && make::wait_all_graphics() && !make::bulk_building());
    assert_eq!(env::var("LARP_DRIVER_CACHE_TRIM").as_deref(), Ok("0"));
    let seed = PathBuf::from(env::var_os("LARP_TEST_PSO_CACHE").unwrap())
        .canonicalize()
        .unwrap();
    let out = PathBuf::from(env::var_os("LARP_TEST_PSO_OUTPUT").unwrap());
    assert!(seed.is_dir() && out.is_absolute());
    assert!(
        !out.parent()
            .unwrap()
            .canonicalize()
            .unwrap()
            .starts_with(&seed)
    );
    // Never register the seed, even briefly. No hard links and no existing
    // outputs, shader cache, manifest or driver blobs to mask a missed compile.
    fs::create_dir(&out).unwrap();
    let shaders = out.join("shaders");
    fs::create_dir(&shaders).unwrap();
    for name in [
        "created-pipelines.bin",
        created::SHADERS_FILE,
        "drawn-pipelines.txt",
    ] {
        assert!(fs::copy(seed.join(name), out.join(name)).unwrap() > 0);
    }
    blobs::use_pipeline_cache(out.clone());
    assert_eq!(blobs::dir(), Some(&out));
    super::initialize();
    crate::shader_cache::use_shader_cache(shaders);
    crate::shader_replace::open().unwrap();
    crate::shader_cache::prepare_host_for_cache().unwrap();
    assert!(!crate::shader_cache::offline_warp());
    out
}

fn run_known(out: PathBuf, placement: Option<(usize, usize)>) {
    let drawn = created::drawn();
    let mut ids = HashSet::new();
    let mut stages = HashSet::new();
    let records: Vec<_> = created::list()
        .into_iter()
        .filter(|r| {
            if r.shaders.len() != 2
                || !r
                    .shaders
                    .iter()
                    .any(|(s, _)| matches!(*s, "vertex" | "mesh"))
                || !r.shaders.iter().any(|(s, _)| *s == "pixel")
                || r.shaders.iter().any(|(_, hash)| stages.contains(hash))
                || r.graphics().is_none()
            {
                return false;
            }
            let key = r.key();
            if !drawn.contains(&key) || !ids.insert(key) {
                return false;
            }
            stages.extend(r.shaders.iter().map(|(_, h)| h.clone()));
            true
        })
        // Bake/cull stages are already startup priorities. Resolve a few
        // alternatives so the streamed case uses an ordinary live state.
        .take(8)
        .collect();
    let needed = stages.iter().map(String::as_str).collect();
    let mut containers = created::selected_containers(&needed);
    assert_eq!(containers.len(), stages.len());
    let jobs: Vec<_> = records
        .iter()
        .map(|r| {
            let shaders = r
                .shaders
                .iter()
                .map(|(stage, hash)| {
                    let s = containers.get_mut(hash).unwrap().resolve(stage);
                    assert_eq!((s.stage, &s.hash), (*stage, hash));
                    s
                })
                .collect();
            let job = make::shared(make::Pending::new(shaders, r.graphics()));
            assert_eq!(job.key(), r.key());
            assert!(super::blocking(&job) && make::peek(&job).is_none());
            job
        })
        .collect();
    let jobs: Vec<_> = jobs
        .into_iter()
        .filter(|p| p.preload_tier() != make::TIER_DRAWN)
        .take(4)
        .collect();
    assert_eq!(
        jobs.len(),
        4,
        "need four distinct ordinary drawn graphics states"
    );

    // The strict wait uses a heartbeat in ordinary gameplay. Supply an
    // aligned process-lifetime counter here, with no title or mapped pointer.
    static HEARTBEAT: AtomicU64 = AtomicU64::new(0);
    make::feed_watchdog_at(std::ptr::addr_of!(HEARTBEAT) as usize);
    assert!(make::waits_for_all() && make::workers());
    // While the title builds the render phases, its creation calls must
    // not be mistaken for an in-world change of scene.
    make::PHASE_PRELOADS.during(|| {
        super::streamed(&jobs[1]);
        super::record(&jobs[0]);
        assert!(jobs.iter().all(|job| job.hint.get().is_none()));
    });
    let before = make::FINISHED.load(Ordering::Relaxed);
    for (i, job) in jobs.iter().enumerate() {
        let source = ["record", "stream", "control", "immediate"][i];
        if i == 3 && placement.is_some() {
            make::lead::HOLD.set(job.key().to_owned()).unwrap();
        }
        if i != 2 {
            // A worker can still be taking the first memory sample. Drive
            // the real entry points without overriding their admission.
            until(source, 5, || {
                if i != 1 {
                    super::record(job);
                } else {
                    super::streamed(job);
                }
                job.hint.get().is_some()
            });
            if i < 2 {
                until("background publication", 90, || job.made.get().is_some());
                assert!(make::peek(job).is_some(), "{source} PSO refused");
            }
        } else {
            assert!(job.hint.get().is_none() && job.made.get().is_none());
            assert_eq!(job.queue_state.load(Ordering::Relaxed), make::NOT_QUEUED);
        }
        assert_eq!(job.asked.load(Ordering::Relaxed), u64::MAX);
        if i == 3 && placement.is_some() {
            until("owned before draw", 10, || make::lead::HELD.load(Ordering::Acquire));
        }
        let start = Instant::now();
        let pso = make::ready(job).expect("strict request must produce the exact PSO");
        let elapsed = start.elapsed();
        assert!(std::ptr::eq(pso, make::ready(job).unwrap()));
        assert_ne!(job.asked.load(Ordering::Relaxed), u64::MAX);
        assert_eq!(pso.stages.len(), job.shaders.len());
        if i == 3 && let Some((subset, inherited)) = placement {
            make::lead::check_donation(job, subset, inherited);
        }
        for stage in &pso.stages {
            assert!(job.shaders.iter().any(|s| Arc::ptr_eq(s, &stage.shader)));
        }
        until("compiler drain", 30, || {
            make::waiting() == 0 && job.owner.load(Ordering::Acquire) == 0
        });
        assert_eq!(
            make::FINISHED.load(Ordering::Relaxed) - before,
            (i + 1) as u64
        );
        eprintln!(
            "source={source} key={} hinted={} ready_us={}",
            job.key(),
            job.hint.get().is_some(),
            elapsed.as_micros()
        );
    }
    blobs::drain_history(jobs.len()).unwrap();
    if super::tracking() {
        let samples = super::SEEN.lock().unwrap().clone();
        assert_eq!(samples.events.len(), 4);
        assert_eq!((samples.record, samples.stream), (2, 1));
        // Immediate demand can win the race or find the PSO already built.
        assert!((2..=3).contains(&samples.ready));
        assert_eq!(samples.hinted_ready, samples.ready);
        blobs::save_created();
        let bytes = fs::read(out.join(super::FILE)).unwrap();
        let rows = super::decode(&bytes).unwrap();
        assert_eq!(rows.len(), 4);
        assert!(
            jobs.iter()
                .all(|p| rows.iter().any(|e| Some(e.key) == super::key(p.key())))
        );
    }
    blobs::end();
    assert_eq!(make::BUSY.load(Ordering::Relaxed), 0);
    assert!(make::QUEUE.lock().unwrap().hint_budget.is_some());
}

fn undrawn_depth() -> Arc<make::Pending> {
    assert_eq!(env::var("LARP_TEST_PSO_TIGHT").as_deref(), Ok("1"));
    assert_eq!(make::hints::sample(), make::hints::Grant::Tight);
    let drawn = created::drawn();
    let r = created::list()
        .into_iter()
        .find(|r| {
            r.shaders.len() == 2
                && r.shaders.iter().any(|(s, _)| *s == "pixel")
                && r.shaders
                    .iter()
                    .any(|(s, _)| matches!(*s, "vertex" | "mesh"))
                && r.graphics().is_some_and(|g| g.is_depth_tested_geometry())
                && !drawn.contains(&r.key())
                && !drawn.contains(&make::quad_key(&r.key()))
                && !make::prior_quads().contains(&r.key())
        })
        .expect("need one genuinely undrawn depth base");
    let mut containers =
        created::selected_containers(&r.shaders.iter().map(|(_, h)| h.as_str()).collect());
    let shaders = r
        .shaders
        .iter()
        .map(|(stage, hash)| containers.get_mut(hash).unwrap().resolve(stage))
        .collect();
    let p = make::shared(make::Pending::new(shaders, r.graphics()));
    assert_eq!(p.key(), r.key());
    static HEARTBEAT: AtomicU64 = AtomicU64::new(0);
    make::feed_watchdog_at(std::ptr::addr_of!(HEARTBEAT) as usize);
    assert!(make::waits_for_all() && make::workers());
    p
}

#[test]
#[ignore = "isolated D3D12, fresh output, Optimized lazy flags, LARP_TEST_PSO_TIGHT=1, no donor path"]
fn independent_route_never_counts_as_local_history() {
    let out = setup();
    let p = undrawn_depth();
    let original = fs::read(out.join("drawn-pipelines.txt")).unwrap();
    let local = make::prior_draws();
    assert!(!local.contains(p.key()));
    let present = local.iter().next().unwrap();
    let donor = format!("{present}\n{}\n{}\n", p.key(), p.key());
    make::route_history::fixture(donor.as_bytes());
    assert_eq!(make::route_history::slots(), 1);
    assert!(make::route_history::contains(p.key()));
    // Reading keys alone cannot materialize a job. Only a matching
    // local title creation may queue the proof's exact shader/state pair.
    assert_eq!(p.queue_state.load(Ordering::Relaxed), make::NOT_QUEUED);
    assert_eq!(p.preload_tier(), make::TIER_NONE);
    make::PHASE_PRELOADS.during(|| {
        make::route_history::created(&p, false, false);
        assert_eq!(p.preload_tier(), make::TIER_ROUTE);
    });
    until("retained or disk-only route match", 90, || {
        (make::peek(&p).is_some() || p.warmed.load(Ordering::Relaxed)) && make::waiting() == 0
    });
    blobs::drain_history(1).unwrap();
    assert_eq!(fs::read(out.join("drawn-pipelines.txt")).unwrap(), original);
    assert_eq!(p.asked.load(Ordering::Relaxed), u64::MAX);
    assert!(p.hint.get().is_none() && super::SEEN.lock().unwrap().events.is_empty());
    assert!(!make::prior_draws().contains(p.key()));
    let a = make::ready(&p).expect("strict local route PSO");
    assert!(std::ptr::eq(a, make::ready(&p).unwrap()));
    assert_eq!(super::SEEN.lock().unwrap().events.len(), 1);
    until("drain", 30, || make::waiting() == 0);
    blobs::end();
}

#[test]
#[ignore = "isolated D3D12, fresh private output, Optimized lazy flags and LARP_TEST_PSO_TIGHT=1"]
fn refused_stream_warms_without_first_use_or_retention() {
    let _out = setup();
    assert!(make::forecast::enabled());
    let p = undrawn_depth();
    assert_eq!(p.preload_tier(), make::TIER_NONE);
    super::streamed(&p);
    // Tight samples reject speculative resident streams. A worker can
    // later retry this exact title object for its blob alone.
    until("stream disk warm completed", 90, || {
        p.warmed.load(Ordering::Relaxed) && make::waiting() == 0
    });
    assert_eq!(p.preload_tier(), make::TIER_PRIME);
    assert!(p.made.get().is_none() && p.hint.get().is_none());
    assert_eq!(p.asked.load(Ordering::Relaxed), u64::MAX);
    assert_eq!(p.queue_state.load(Ordering::Relaxed), make::NOT_QUEUED);
    assert!(super::SEEN.lock().unwrap().events.is_empty());
    blobs::drain_history(1).unwrap();
    assert_eq!(blobs::LOADED.load(Ordering::Relaxed), 0);
    let a = make::ready(&p).expect("expected strict streamed PSO");
    assert!(std::ptr::eq(a, make::ready(&p).unwrap()));
    assert_eq!(super::SEEN.lock().unwrap().events.len(), 1);
    until("drain", 30, || make::waiting() == 0);
    blobs::drain_history(2).unwrap();
    assert_eq!(blobs::LOADED.load(Ordering::Relaxed), 1);
    blobs::end();
}

#[test]
#[ignore = "isolated D3D12, fresh private PSO output, Optimized flags and LARP_TEST_PSO_TIGHT=1"]
fn cold_mask_does_not_require_speculative_residency() {
    let _out = setup();
    assert!(make::companions::enabled() && super::early());
    let p = undrawn_depth();
    until("early bind admitted", 5, || {
        super::bind(&p);
        p.hint.get().is_some()
    });
    assert_eq!(p.hint.get().unwrap().source, "bind");
    assert_eq!(p.asked.load(Ordering::Relaxed), u64::MAX);
    until("base publication", 90, || make::peek(&p).is_some());
    assert!(make::ready(&p).is_some());
    let key = make::quad_key(p.key());
    let pending = || {
        make::SHARED
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .get(&key)
            .cloned()
    };
    until("disk warm completed", 90, || {
        pending().is_some_and(|q| q.warmed.load(Ordering::Relaxed)) && make::waiting() == 0
    });
    let q = pending().unwrap();
    assert_eq!(q.preload_tier(), make::TIER_PRIME);
    assert!(q.made.get().is_none() && q.hint.get().is_none());
    assert_eq!(q.asked.load(Ordering::Relaxed), u64::MAX);
    assert_eq!(q.queue_state.load(Ordering::Relaxed), make::NOT_QUEUED);
    assert_eq!(super::SEEN.lock().unwrap().events.len(), 1);
    blobs::drain_history(2).unwrap();
    assert_eq!(blobs::LOADED.load(Ordering::Relaxed), 0);
    let slot = std::sync::OnceLock::new();
    let demanded = make::quad(&p, &slot, false).unwrap();
    assert!(Arc::ptr_eq(demanded, &q));
    let a = make::ready(demanded).expect("expected strict mask PSO");
    assert!(std::ptr::eq(a, make::ready(demanded).unwrap()));
    assert_eq!(super::SEEN.lock().unwrap().events.len(), 2);
    until("drain", 30, || make::waiting() == 0);
    blobs::drain_history(3).unwrap();
    assert_eq!(blobs::LOADED.load(Ordering::Relaxed), 1);
    blobs::end();
}
