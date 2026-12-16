//! One-shot Windows history preparation for a trusted, isolated cache.
//! Use the gameplay description, shader variants, replacements and driver.
//! Never enter the live creation queue or record a draw or a new creation.
use super::super::{blobs, created::history, manifest, samplers};
use super::{
    HostPipeline, Pending, avail_memory_headroom, forget_described, left_out_on_amd, quad_key,
};
use anyhow::{Context, Result, ensure};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

const MAX_WORKERS: usize = 16;
const MAX_SMOKE: usize = 4096;

fn room() -> Result<()> {
    ensure!(
        avail_memory_headroom()
            .is_some_and(|(commit, ram)| commit.min(ram) >= super::COMMIT_LOW_BYTES),
        "need at least 2 GiB of available RAM and commit"
    );
    Ok(())
}

fn options(jobs: usize, limit: Option<usize>) -> Result<()> {
    ensure!(
        (1..=MAX_WORKERS).contains(&jobs),
        "expected 1..={MAX_WORKERS} workers"
    );
    if let Some(n) = limit {
        ensure!(
            (1..=MAX_SMOKE).contains(&n),
            "expected --limit 1..={MAX_SMOKE}"
        );
    }
    Ok(())
}

struct Job {
    base: Arc<Pending>,
    mask: bool,
}

impl Job {
    fn key(&self) -> String {
        if self.mask {
            quad_key(self.base.key())
        } else {
            self.base.key().to_owned()
        }
    }

    fn class(&self) -> usize {
        if self.base.computes() {
            0
        } else {
            let mesh = self.base.shaders.iter().any(|s| s.stage == "mesh");
            1 + usize::from(mesh) + 2 * usize::from(self.mask)
        }
    }
}

// Cover compute, vertex, mesh, and both quad paths before taking more
// records. A smoke attempt counts a variant against the same hard limit.
fn subset(classes: impl Iterator<Item = usize>, limit: usize) -> Vec<usize> {
    let mut slots = [None; 5];
    let mut len = 0;
    for class in classes {
        slots[class].get_or_insert(len);
        len += 1;
    }
    let mut take: Vec<_> = slots.into_iter().flatten().take(limit).collect();
    for i in 0..len {
        if take.len() >= limit {
            break;
        }
        if !slots.contains(&Some(i)) {
            take.push(i);
        }
    }
    take
}

fn select(catalog: history::Catalog, limit: Option<usize>) -> Result<(Vec<Job>, history::Proof)> {
    let history::Catalog {
        records,
        mut shaders,
        drawn,
        quads,
        proof,
    } = catalog;
    let mesh = crate::host::offline_host()
        .map_err(anyhow::Error::msg)?
        .mesh_shaders();
    let mut pending = Vec::with_capacity(records.len());
    let mut replacements = HashSet::new();
    // Stream::decode can query adapter-specific target formats. It must
    // run after selecting the hardware device, never in the read-only scan.
    for record in records {
        let mut stages = Vec::new();
        for (stage, hash) in &record.shaders {
            let shader = shaders
                .get_mut(hash)
                .context("unknown shader")?
                .resolve(stage);
            ensure!(
                shader.stage == *stage && shader.hash == *hash,
                "shared shader stage mismatch"
            );
            ensure!(
                *stage != "mesh" || mesh,
                "mesh shaders unsupported on this adapter"
            );
            ensure!(
                !left_out_on_amd(hash),
                "device policy excludes shader {hash}"
            );
            if crate::shader_replace::has(hash, stage) {
                replacements.insert(hash.clone());
            }
            stages.push(shader);
        }
        pending.push(Arc::new(Pending::new(stages, record.graphics())));
    }
    ensure!(
        !replacements.is_empty(),
        "no staged replacements match this history"
    );
    let mut jobs = expand(pending, &drawn, &quads)?;
    println!(
        "history plan jobs={} quad_mask_variants={} matching_replacements={}",
        jobs.len(),
        jobs.iter().filter(|j| j.mask).count(),
        replacements.len()
    );
    if let Some(n) = limit {
        jobs = subset(jobs.iter().map(Job::class), n)
            .into_iter()
            .map(|i| Job {
                base: jobs[i].base.clone(),
                mask: jobs[i].mask,
            })
            .collect();
    }
    Ok((jobs, proof))
}

fn expand(
    pending: Vec<Arc<Pending>>,
    drawn: &HashSet<String>,
    quads: &HashSet<String>,
) -> Result<Vec<Job>> {
    let mut keys = HashSet::new();
    let mut targets = HashSet::new();
    let mut matched = 0;
    for base in &pending {
        ensure!(
            base.computes() == base.graphics.is_none(),
            "missing recorded graphics stream"
        );
        ensure!(
            keys.insert(base.key().to_owned()),
            "duplicate resolved pipeline {}",
            base.key()
        );
        if quads.contains(base.key()) {
            targets.insert(
                base.graphics
                    .as_ref()
                    .context("compute quad history")?
                    .target_set(),
            );
            matched += 1;
        }
    }
    ensure!(matched == quads.len(), "unresolved recorded quad key");
    // As in make::listed(false, ...), one late mask selects every earlier
    // base with matching target formats. Do not narrow this to drawn keys.
    let mut jobs = Vec::new();
    for base in pending {
        let variant = base
            .graphics
            .as_ref()
            .is_some_and(|g| targets.contains(&g.target_set()));
        jobs.push(Job {
            base: base.clone(),
            mask: false,
        });
        if variant {
            let job = Job { base, mask: true };
            ensure!(keys.insert(job.key()), "ambiguous quad key");
            jobs.push(job);
        }
    }
    ensure!(drawn.is_subset(&keys), "unresolved drawn pipeline or mask");
    Ok(jobs)
}

struct Outcome {
    name: Option<String>,
    compute_name: Option<String>,
    supplemental: Vec<(&'static str, String)>,
    run_own: bool,
    replacements: usize,
    fallback: usize,
    lean: usize,
}

fn compile(job: &Job) -> Result<Outcome> {
    let mut outcome = None;
    forget_described();
    if job.base.computes() {
        blobs::request_compute_receipt();
    }
    // Same host creation and panic isolation as the startup workers, without
    // pass-over, retained PSOs, prebind, job publication or title callbacks.
    job.base.make_with(|base| {
        let (Some(pso), supplemental) = blobs::with_record_receipts(|| {
            HostPipeline::new(&base.shaders, base.graphics.as_deref(), job.mask)
        }) else {
            return;
        };
        let raw = pso.record.as_ref().is_some_and(|pair| pair.raw.is_some());
        if !valid_supplemental(&supplemental, job.class(), pso.record.is_some(), raw, pso.batch.is_some()) {
            return;
        }
        let extra_pixel = job.mask && !base.shaders.iter().any(|s| s.stage == "pixel");
        if pso.compute != base.computes()
            || pso.quad_stage != extra_pixel
            || pso.stages.len() != base.shaders.len() + usize::from(extra_pixel)
            || !pso.stages.iter().all(|s| {
                let stage = s.shader.stage;
                crate::shader_replace::stage_name(s.translated().host.stage) == Some(stage)
                    && s.quad == (job.mask && stage == "pixel" && !extra_pixel)
            })
        {
            return;
        }
        outcome = Some(Outcome {
            name: blobs::take_last_name(),
            compute_name: blobs::take_compute_receipt(),
            supplemental,
            run_own: samplers::take_run_own(),
            replacements: pso
                .stages
                .iter()
                .filter(|s| s.translated().replaced)
                .count(),
            fallback: pso.stages.iter().filter(|s| s.fallback).count(),
            lean: pso.stages.iter().filter(|s| s.lean).count(),
        });
    });
    forget_described();
    let result = outcome
        .with_context(|| format!("host refused or mismatched {} mask={}", job.key(), job.mask))?;
    ensure!(
        result.name.is_some() != job.base.computes()
            && result.compute_name.is_some() == job.base.computes(),
        "unexpected blob name for {}",
        job.key()
    );
    Ok(result)
}

fn valid_supplemental(
    receipts: &[(&str, String)],
    class: usize,
    record: bool,
    raw: bool,
    batch: bool,
) -> bool {
    let roles: &[&str] = match (class, record, raw, batch) {
        (_, false, false, false) => &[],
        (2, true, false, false) => &["record"],
        (2, true, true, false) => &["record", "raw"],
        (2, false, false, true) => &["batch"],
        _ => return false,
    };
    receipts.len() == roles.len()
        && receipts.iter().zip(roles).all(|((role, name), expected)| {
            role == expected
                && name.len() == 32
                && name
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        && (receipts.len() != 2 || receipts[0].1 != receipts[1].1)
}

#[derive(Default)]
struct Totals {
    supplemental: Vec<(String, &'static str, String)>,
    successful: [usize; 5],
    names: HashMap<String, String>,
    compute_keys: Vec<(String, String)>,
    run_own: usize,
    replacements: usize,
    fallback: usize,
    lean: usize,
}

impl Totals {
    fn add(&mut self, job: &Job, result: Outcome) -> Result<()> {
        self.successful[job.class()] += 1;
        self.replacements += result.replacements;
        self.fallback += result.fallback;
        self.lean += result.lean;
        for (role, name) in result.supplemental {
            ensure!(
                !result.run_own
                    && result.name.as_ref().is_some_and(|n| n != &name)
                    && result.lean == 0
                    && result.fallback == 0
                    && result.replacements == 0,
                "incompatible supplemental PSO for {}",
                job.key()
            );
            self.supplemental.push((job.key(), role, name));
        }
        if let Some(name) = result.name {
            if result.run_own {
                // A driver slot assigned by creation order is process-local.
                self.run_own += 1;
            } else {
                ensure!(
                    self.names.insert(job.key(), name).is_none(),
                    "duplicate warm key"
                );
            }
        } else {
            self.compute_keys.push((
                job.key(),
                result.compute_name.context("missing compute receipt")?,
            ));
        }
        Ok(())
    }

    // Bind the actual successful job set to the persisted graphics map.
    // Compute never enters the manifest. Record its driver names separately.
    fn receipt(&mut self, small: bool) {
        let mut pairs: Vec<_> = self.names.iter().collect();
        pairs.sort_unstable();
        self.compute_keys.sort_unstable();
        let mut graphics = blake3::Hasher::new();
        let mut compute = blake3::Hasher::new();
        for (key, name) in pairs {
            graphics
                .update(key.as_bytes())
                .update(b"\t")
                .update(name.as_bytes())
                .update(b"\n");
            if small {
                println!("history smoke_graphics={key}\t{name}");
            }
        }
        let mut mapping = blake3::Hasher::new();
        for (key, name) in &self.compute_keys {
            compute.update(key.as_bytes()).update(b"\n");
            mapping
                .update(key.as_bytes())
                .update(b"\t")
                .update(name.as_bytes())
                .update(b"\n");
            println!("history compute_mapping={key}\t{name}");
            if small {
                println!("history smoke_compute={key}");
            }
        }
        println!("history compute_mapping_blake3={}", mapping.finalize());
        println!(
            "history mapping_blake3={} compute_blake3={}",
            graphics.finalize(),
            compute.finalize()
        );
        if std::env::var_os("LARP_DRAW_RECORDS").is_some()
            || std::env::var_os("LARP_MESH_BATCH").is_some()
        {
            self.supplemental.sort_unstable();
            let mut digest = blake3::Hasher::new();
            for (key, role, name) in &self.supplemental {
                let line = format!("{key}\t{role}\t{name}");
                digest.update(line.as_bytes()).update(b"\n");
                println!("history supplemental_mapping={line}");
            }
            println!(
                "history supplemental_count={} supplemental_blake3={}",
                self.supplemental.len(),
                digest.finalize()
            );
        }
    }

    fn count(&self) -> usize {
        self.successful.iter().sum()
    }

    fn report(&self, wanted: usize) {
        let [compute, vertex, mesh, vertex_quad, mesh_quad] = self.successful;
        println!(
            "history requested={wanted} accepted={} compute={compute} vertex={vertex} mesh={mesh} \
            vertex_quad={vertex_quad} mesh_quad={mesh_quad} replacement_stages={} fallback_stages={} \
            lean_stages={} run_own={} reusable_names={}",
            self.count(),
            self.replacements,
            self.fallback,
            self.lean,
            self.run_own,
            self.names.len()
        );
    }
}

fn run(work: &[Job], jobs: usize, totals: &mut Totals) -> Result<()> {
    let next = AtomicUsize::new(0);
    let began = Instant::now();
    let state = std::sync::Mutex::new(totals);
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        let mut error = None;
        for i in 0..jobs.min(work.len()) {
            let worker = super::super::worker_builder().name(format!("puffin-history-{i}"));
            let handle = worker.spawn_scoped(scope, || -> Result<()> {
                blobs::waits_for_room();
                while let Some(job) = work.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let result = room().and_then(|_| compile(job)).and_then(|value| {
                        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                        state.add(job, value)?;
                        let n = state.count();
                        if n.is_multiple_of(1024) {
                            println!(
                                "history progress completed={n} of={} seconds={}",
                                work.len(),
                                began.elapsed().as_secs()
                            );
                        }
                        Ok(())
                    });
                    if result.is_err() {
                        next.store(work.len(), Ordering::Relaxed);
                        return result;
                    }
                }
                Ok(())
            });
            match handle {
                Ok(handle) => handles.push(handle),
                Err(e) => {
                    next.store(work.len(), Ordering::Relaxed);
                    error = Some(anyhow::Error::from(e));
                    break;
                }
            }
        }
        for handle in handles {
            if let Err(e) = handle
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("history worker panicked")))
            {
                error.get_or_insert(e);
            }
        }
        error.map_or(Ok(()), Err)
    })
}

fn fresh(dir: &Path) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        ensure!(
            !entry
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .starts_with("warm-manifest"),
            "use a fresh copy without manifests"
        );
    }
    Ok(())
}

/// Audit a trusted capture or prepare it in a dedicated Windows process.
/// The CLI must validate a private tree, restore the profile's screen effects
/// and load its replacement pack before calling. Do not call during gameplay.
/// Smoke runs persist shard entries in their own scratch copy but no manifest.
pub fn prepare_history(cache: &Path, warm: bool, jobs: usize, limit: Option<usize>) -> Result<()> {
    use crate::{shader_cache, shader_replace};
    options(jobs, limit)?;
    ensure!(
        cache.is_absolute()
            && std::env::var_os("LARP_CACHE_DIR").as_deref() == Some(cache.as_os_str())
            && blobs::dir().is_none(),
        "require an independent private cache process"
    );
    larp_core::ensure_outside_repo(cache)?;
    ensure!(
        !crate::host::on_wine() && !shader_cache::offline_warp(),
        "require native Windows hardware"
    );
    for key in [
        "LARP_SKIP_PIPELINES",
        "LARP_WARP",
        "LARP_SHADER_SAVE",
        "LARP_FULLSCREEN_TWIN",
        "LARP_FULLSCREEN_CAPTURE",
        "LARP_PIPELINE_BLOBS",
        "LARP_INPUT_SCRIPT",
    ] {
        ensure!(
            std::env::var_os(key).is_none(),
            "unset {key} for offline history preparation"
        );
    }
    let dir = cache.join("pipelines");
    let blobs_dir = dir.join("blobs");
    fresh(&blobs_dir)?;
    room()?;
    let catalog = history::load(&dir)?;
    ensure!(
        shader_replace::counts()[1] == 0,
        "refused shader replacement files"
    );
    if !warm {
        println!("history audit only, hardware not opened and no cache writes requested");
        return Ok(());
    }
    room()?;
    let shader_writes = shader_cache::history::begin()?;
    blobs::use_pipeline_cache(dir.clone());
    shader_cache::use_shader_cache(cache.join("shaders"));
    ensure!(
        shader_cache::store_failures() == 0,
        "cannot open private shader cache"
    );
    shader_cache::prepare_host_for_cache().map_err(anyhow::Error::msg)?;
    ensure!(
        blobs::entries_dir() == Some(blobs_dir.as_path()),
        "unexpected driver blob directory"
    );
    println!(
        "history adapter view_heap_limit={} view_title_limit={} wave32={} wave_max={} replacement_blake3={}",
        larp_shader::emit::view_heap_limit(),
        larp_shader::emit::view_title_limit(),
        larp_shader::emit::host_uses_wave32(),
        larp_shader::emit::host_max_wave(),
        blake3::Hash::from_bytes(shader_replace::identity())
    );
    let (work, proof) = select(catalog, limit)?;
    if limit.is_none() {
        manifest::load();
        ensure!(
            manifest::mode() == manifest::Mode::On,
            "cannot open gameplay warm manifest"
        );
    }
    let workers = super::super::compile_slots(jobs).min(work.len());
    println!(
        "history selected={} workers={workers} smoke={}",
        work.len(),
        limit.is_some()
    );
    let mut totals = Totals::default();
    let attempted = run(&work, workers, &mut totals);
    totals.report(work.len());
    let drained = blobs::drain_history(totals.count() + totals.supplemental.len());
    let unchanged = proof.check(&dir);
    let [replaced, refused, untranslated] = shader_replace::counts();
    println!(
        "history replacements replaced={replaced} refused={refused} untranslated={untranslated}"
    );
    unchanged?;
    attempted?;
    drained?;
    ensure!(
        totals.count() == work.len() && refused == 0 && untranslated == 0,
        "incomplete preparation"
    );
    ensure!(
        totals
            .names
            .values()
            .chain(totals.compute_keys.iter().map(|(_, name)| name))
            .chain(totals.supplemental.iter().map(|(_, _, name)| name))
            .all(|name| blobs::on_disk(name)),
        "missing persisted pipeline blob"
    );
    fresh(&blobs_dir)?;
    shader_writes.report(shader_cache::counts().1)?;
    totals.receipt(limit.is_some_and(|n| n <= 32));
    if limit.is_some() {
        println!("history smoke complete manifest_entries=0");
        return Ok(());
    }
    // Only publish a complete set after the last writer and history check.
    let entries = manifest::publish_history(totals.names)?;
    println!("history complete manifest_entries={entries}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_mesh_history_can_publish_variant_names() {
        let entries = [("record", "a".repeat(32)), ("raw", "b".repeat(32))];
        let grouped = [("batch", "c".repeat(32))];
        for class in 0..5 {
            assert!(valid_supplemental(&[], class, false, false, false));
            assert_eq!(valid_supplemental(&entries, class, true, true, false), class == 2);
            assert_eq!(valid_supplemental(&grouped, class, false, false, true), class == 2);
            assert!(!valid_supplemental(&grouped, class, true, false, true));
            assert!(!valid_supplemental(&grouped, class, true, false, false));
            assert!(!valid_supplemental(&entries[..1], class, false, false, true));
            assert!(!valid_supplemental(&[], class, false, false, true));
            assert_eq!(
                valid_supplemental(&entries[..1], class, true, false, false),
                class == 2
            );
        }
        assert!(!valid_supplemental(&entries[..1], 2, true, true, false));
        assert!(!valid_supplemental(&entries[1..], 2, false, true, false));
        assert!(!valid_supplemental(&entries[1..], 2, true, false, false));
        for bad in [
            String::new(),
            "a".repeat(32),
            "A".repeat(32),
            "0".repeat(33),
        ] {
            assert!(!valid_supplemental(
                &[entries[0].clone(), ("raw", bad)],
                2,
                true,
                true,
                false
            ));
        }
    }

    #[test]
    fn history_late_quad_selects_earlier_targets_and_uses_original_variant_key() {
        let creation = |id: u8, targets: u32| {
            let bytes = vec![id];
            let shader = crate::pipeline::owned_shader(
                "vertex",
                blake3::hash(&bytes),
                std::borrow::Cow::Owned(bytes),
            );
            let mut g = crate::pipeline::host::GraphicsState::default();
            g.targets.NumRenderTargets = targets;
            Arc::new(Pending::new(vec![shader], Some(Arc::new(g))))
        };
        let early = creation(1, 0);
        let other = creation(2, 1);
        let late = creation(3, 0);
        let quads = HashSet::from([late.key().to_owned()]);
        let drawn = HashSet::from([quad_key(late.key())]);
        let jobs = expand(
            vec![early.clone(), other.clone(), late.clone()],
            &drawn,
            &quads,
        )
        .unwrap();
        assert_eq!(
            jobs.iter().map(|j| j.mask).collect::<Vec<_>>(),
            [false, true, false, false, true]
        );
        assert_eq!(jobs[1].key(), Pending::quad_of(&early).key());
        assert!(expand(vec![other.clone()], &drawn, &quads).is_err());
        assert!(expand(vec![other.clone(), other], &HashSet::new(), &HashSet::new()).is_err());
    }

    #[test]
    fn history_limits_count_the_masks_and_keep_the_distinct_stages() {
        let classes = [1, 1, 1, 4, 3, 0, 2];
        assert_eq!(subset(classes.into_iter(), 5), vec![5, 0, 6, 4, 3]);
        assert_eq!(subset(classes.into_iter(), 3), vec![5, 0, 6]);
        assert_eq!(subset(classes.into_iter(), 99), vec![5, 0, 6, 4, 3, 1, 2]);
        assert_eq!(subset([1, 1, 1].into_iter(), 2), vec![0, 1]);
        assert!(options(0, None).is_err());
        assert!(options(MAX_WORKERS + 1, None).is_err());
        assert!(options(1, Some(0)).is_err());
        assert!(options(1, Some(MAX_SMOKE + 1)).is_err());
        assert!(options(MAX_WORKERS, Some(MAX_SMOKE)).is_ok());
    }
}
