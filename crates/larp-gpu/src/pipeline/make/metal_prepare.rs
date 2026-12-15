//! Offline D3DMetal preparation. Ranking chooses real, undrawn creations.
//! The driver sees the same shaders, graphics state, masks and replacements
//! as replay. No title, draw history or resident pipeline queue is involved.

mod dual;

use super::super::{
    blobs, created, host::dual_source_outputs, mesh_prune, owned_shader, skipped_shader, take_dxil,
};
use super::{
    COMMIT_LOW_BYTES, HostPipeline, Pending, Shader, avail_memory_headroom, drawn_history,
    entry_name,
};
use super::{forget_described, left_out_on_amd, metal_preload};
use created::Listed;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

const MAX_PIPELINES: usize = 8192;
const BATCH: usize = 64;

fn room(sample: Option<(u64, u64)>) -> bool {
    sample.is_some_and(|(commit, phys)| commit.min(phys) >= COMMIT_LOW_BYTES)
}

/// The catalog is much larger than a preparation batch. Keep offsets
/// and hashes, never the whole catalog's containers or translated DXIL.
struct Location {
    at: u64,
    len: usize,
    full: blake3::Hash,
}

struct Index {
    locations: HashMap<String, Location>,
    names: HashMap<String, String>,
    dual_outputs: HashSet<String>,
}

fn index(file: impl Read, pixels: &HashSet<&str>, dual_source: bool) -> io::Result<Index> {
    let mut locations = HashMap::new();
    let mut names = HashMap::new();
    let mut dual_outputs = HashSet::new();
    created::read_records_at(file, created::SHADERS_TAG, |at, bytes| {
        let full = blake3::hash(bytes);
        let short = full.to_hex()[..16].to_owned();
        if pixels.contains(short.as_str()) {
            if dual_source {
                if dual_source_outputs(bytes) {
                    dual_outputs.insert(short.clone());
                } else {
                    dual_outputs.remove(&short);
                }
            } else if let Some(name) = entry_name(bytes).filter(|s| s.len() <= 256) {
                names.insert(short.clone(), name.to_owned());
            } else {
                names.remove(&short);
            }
        }
        // Match selected_containers: last complete occurrence wins.
        locations.insert(
            short,
            Location {
                at,
                len: bytes.len(),
                full,
            },
        );
        true
    })?;
    Ok(Index {
        locations,
        names,
        dual_outputs,
    })
}

impl Location {
    fn load(&self, file: &mut (impl Read + Seek)) -> io::Result<Vec<u8>> {
        file.seek(SeekFrom::Start(self.at))?;
        let mut bytes = vec![0; self.len];
        file.read_exact(&mut bytes)?;
        if blake3::hash(&bytes) != self.full {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "shader catalog changed during preparation",
            ));
        }
        Ok(bytes)
    }
}

fn supported(record: &Listed, mesh: bool) -> bool {
    let mut producer = false;
    let mut pixel = false;
    for (stage, _) in &record.shaders {
        match *stage {
            "vertex" if !producer => producer = true,
            "mesh" if mesh && !producer => producer = true,
            "pixel" if !pixel => pixel = true,
            _ => return false,
        }
    }
    producer
}

struct Selection {
    key: String,
    mask: bool,
    record: Listed,
}

fn select(
    list: Vec<Listed>,
    drawn: &HashSet<String>,
    masks: &HashSet<String>,
    names: &HashMap<String, String>,
    limit: usize,
) -> Vec<Selection> {
    let (keep, plan) = metal_preload::rank(&list, drawn, masks, names, limit, true);
    let wanted: HashSet<_> = plan.keys.iter().map(|(key, _)| key.as_str()).collect();
    let mut records = HashMap::new();
    for (record, keep) in list.into_iter().zip(keep) {
        if keep {
            let key = record.key();
            if wanted.contains(key.as_str()) {
                records.entry(key).or_insert(record);
            }
        }
    }
    // Plan order matters if a memory stop cuts preparation short. A mask
    // can be undrawn even when its base is in drawn-pipelines.txt.
    plan.keys
        .into_iter()
        .filter_map(|(key, mask)| {
            let (known, known_mask) = drawn_history(&key, drawn, masks);
            if known_mask || known != mask {
                return None;
            }
            let record = records.remove(&key)?;
            Some(Selection { key, mask, record })
        })
        .collect()
}

#[derive(Default)]
struct Batch {
    shaders: HashMap<String, Arc<Shader>>,
    work: Vec<(Pending, bool)>,
}

impl Batch {
    /// Resolve on the reader thread. Listed owns Rc streams, whereas
    /// Pending owns all state and can safely be borrowed by GPU workers.
    fn add(
        &mut self,
        entry: &Selection,
        locations: &HashMap<String, Location>,
        file: &mut (impl Read + Seek),
    ) -> io::Result<()> {
        let Some(graphics) = entry.record.graphics() else {
            return Ok(());
        };
        let mut shaders = Vec::with_capacity(entry.record.shaders.len());
        for &(stage, ref hash) in &entry.record.shaders {
            let Some(location) = locations.get(hash) else {
                return Ok(());
            };
            if location.len == 0 || left_out_on_amd(hash) {
                return Ok(());
            }
            let shader = match self.shaders.entry(hash.clone()) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => e.insert(owned_shader(
                    stage,
                    location.full,
                    Cow::Owned(location.load(file)?),
                )),
            };
            if shader.stage != stage || shader.hash != *hash {
                return Ok(());
            }
            shaders.push(Arc::clone(shader));
        }
        if skipped_shader(&shaders).is_some() {
            return Ok(());
        }
        let base = Pending::new(shaders, Some(graphics));
        if base.key() == entry.key {
            self.work.push((base, entry.mask));
        }
        Ok(())
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        // Only this batch owns these shaders. After the scoped workers
        // join, retire each counted translation exactly once, including
        // replacements that could never be shed during gameplay.
        self.work.clear();
        for s in self.shaders.values() {
            for slot in [&s.translated, &s.unreplaced, &s.quad].into_iter().chain(&s.unpromoted) {
                if let Some(Some(t)) = slot.get() {
                    let _ = take_dxil(t);
                }
            }
        }
        mesh_prune::clear_link_cache();
    }
}

fn compile(base: &Pending, mask: bool, dual_source: bool) -> bool {
    let mut success = false;
    // Use replay's panic isolation, but bypass Pending::make: no warm
    // manifest, retained answer, queue or draw/quad history updates.
    base.make_with(|p| {
        for s in &p.shaders {
            let t = if mask && s.stage == "pixel" {
                s.quad_translated()
            } else {
                s.translated()
            };
            if t.and_then(|t| crate::shader_replace::stage_name(t.host.stage)) != Some(s.stage) {
                return;
            }
            if dual_source && s.stage == "pixel" {
                // A replacement might have a different output signature.
                // Leave replacements and their fallback choices to replay.
                if t.is_none_or(|t| t.replaced)
                    || !s
                        .dxil_bytes(false, false)
                        .is_some_and(|bytes| dual_source_outputs(&bytes))
                {
                    return;
                }
            }
        }
        // Drop the PSO and its root reference before the next job. The
        // device-level signature cache lives until this command exits.
        success = HostPipeline::new(&p.shaders, p.graphics.as_deref(), mask).is_some();
    });
    forget_described();
    success
}

#[derive(Default)]
struct Stats {
    attempted: usize,
    prepared: usize,
    variants: usize,
}

fn run(
    work: &[(Pending, bool)],
    jobs: usize,
    dual_source: bool,
    stats: &mut Stats,
) -> Result<(), String> {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for i in 0..jobs.min(work.len()) {
            let worker = super::super::worker_builder().name(format!("larp-prepare-pso-{i}"));
            let handle = worker
                .spawn_scoped(scope, || {
                    let mut counts = Stats::default();
                    while let Some((base, mask)) = work.get(next.fetch_add(1, Ordering::Relaxed)) {
                        if !room(avail_memory_headroom()) {
                            next.store(work.len(), Ordering::Relaxed);
                            break;
                        }
                        counts.attempted += 1;
                        if compile(base, *mask, dual_source) {
                            counts.prepared += 1;
                            counts.variants += usize::from(*mask);
                        }
                    }
                    counts
                })
                .map_err(|e| format!("could not start a pipeline preparation worker: {e}"))?;
            workers.push(handle);
        }
        let before = stats.attempted;
        for worker in workers {
            let count = worker
                .join()
                .map_err(|_| "pipeline preparation worker panicked".to_owned())?;
            stats.attempted += count.attempted;
            stats.prepared += count.prepared;
            stats.variants += count.variants;
        }
        if stats.attempted - before != work.len() {
            return Err(LOW_MEMORY.to_owned());
        }
        Ok(())
    })
}

const LOW_MEMORY: &str =
    "pipeline preparation stopped: less than 2 GiB of available RAM or commit, or no reading";

#[cfg(test)]
pub(super) fn dual_outputs(list: &[Listed]) -> HashSet<String> {
    let pixels = list
        .iter()
        .flat_map(|r| &r.shaders)
        .filter_map(|(stage, hash)| (*stage == "pixel").then_some(hash.as_str()))
        .collect();
    let file = File::open(blobs::dir().unwrap().join(created::SHADERS_FILE)).unwrap();
    index(BufReader::new(file), &pixels, true)
        .unwrap()
        .dual_outputs
}

#[cfg(test)]
pub(super) fn dual_keys(
    list: &[Listed],
    outputs: &HashSet<String>,
    drawn: &HashSet<String>,
    masks: &HashSet<String>,
) -> Vec<String> {
    dual::select(list, outputs, drawn, masks, MAX_PIPELINES)
        .into_iter()
        .map(|p| p.key)
        .collect()
}

/// Prepare up to `limit` ranked graphics PSOs in a dedicated macOS CLI
/// process using the gameplay adapter, shader settings and cache paths.
/// Only the driver can decide whether to reuse its compiled code later.
pub fn prepare_ranked(limit: usize, jobs: usize, dual_source: bool) -> Result<(), String> {
    if !(1..=MAX_PIPELINES).contains(&limit) {
        return Err(format!("pipeline count must be in 1..={MAX_PIPELINES}"));
    }
    if !larp_core::host::on_macos() || crate::shader_cache::offline_warp() {
        return Err("ranked preparation needs a macOS hardware device".into());
    }
    let dir = blobs::dir().ok_or("pipeline cache has not been configured")?;
    let mesh = crate::host::offline_host()?.mesh_shaders();
    if !room(avail_memory_headroom()) {
        return Err(LOW_MEMORY.into());
    }
    let start = Instant::now();
    let jobs = jobs.clamp(1, 4);
    let drawn = created::drawn();
    let masks = created::quads();
    let mut list = created::list();
    if list.is_empty() || (drawn.is_empty() && masks.is_empty()) {
        return Err("run the game first to record pipeline creations and draw history".into());
    }
    list.retain(|r| supported(r, mesh));
    let pixels = list
        .iter()
        .flat_map(|r| &r.shaders)
        .filter_map(|(stage, hash)| (*stage == "pixel").then_some(hash.as_str()))
        .collect();
    let mut file = File::open(dir.join(created::SHADERS_FILE))
        .map_err(|e| format!("cannot open the shader catalog: {e}"))?;
    let Index {
        names,
        locations,
        dual_outputs,
    } = index(BufReader::new(&mut file), &pixels, dual_source)
        .map_err(|e| format!("cannot read the shader catalog: {e}"))?;
    drop(pixels);
    if locations.is_empty() {
        return Err("no complete shader containers in the pipeline cache".into());
    }
    let selected = if dual_source {
        let selected = dual::select(&list, &dual_outputs, &drawn, &masks, limit);
        drop(list);
        selected
    } else {
        select(list, &drawn, &masks, &names, limit)
    };
    drop((names, drawn, masks, dual_outputs));
    let total = selected.len();
    let kind = if dual_source {
        "experimental dual-source"
    } else {
        "ranked graphics"
    };
    println!("pipelines    {total} {kind} pipelines, {jobs} workers");
    let mut stats = Stats::default();
    let mut done = 0;
    let result = (|| -> Result<(), String> {
        for group in selected.chunks(BATCH) {
            if !room(avail_memory_headroom()) {
                return Err(LOW_MEMORY.into());
            }
            let mut batch = Batch::default();
            for entry in group {
                batch
                    .add(entry, &locations, &mut file)
                    .map_err(|e| format!("cannot resolve a pipeline shader: {e}"))?;
            }
            run(&batch.work, jobs, dual_source, &mut stats)?;
            drop(batch);
            done += group.len();
            println!("PROGRESS {done}/{total}");
            let _ = io::stdout().flush();
        }
        Ok(())
    })();
    // Drain any driver blobs without requesting a creation/history save.
    blobs::end();
    blobs::report_cache_reuse("offline");
    println!(
        "prepared     {}/{total} pipelines ({} mask variants, {} attempted) in {:.1} s",
        stats.prepared,
        stats.variants,
        stats.attempted,
        start.elapsed().as_secs_f64()
    );
    result?;
    if total != 0 && stats.prepared == 0 {
        return Err("none of the selected pipelines could be prepared".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn ranked_preparation_indexes_only_whole_records_and_checks_the_reread() {
        let pixel = b"PS_Test_12345678_Wrapped".as_slice();
        let hash = blake3::hash(pixel).to_hex()[..16].to_owned();
        let mut bytes = created::SHADERS_TAG.to_vec();
        for record in [pixel, &[], &[], pixel] {
            bytes.extend_from_slice(&(record.len() as u32).to_le_bytes());
            bytes.extend_from_slice(record);
        }
        let last = bytes.len() - pixel.len();
        bytes.extend_from_slice(&32u32.to_le_bytes());
        bytes.extend_from_slice(b"torn");
        let mut file = Cursor::new(bytes);
        let idx = index(&mut file, &HashSet::from([hash.as_str()]), false).unwrap();
        assert_eq!(idx.locations.len(), 2);
        assert_eq!(idx.names[&hash].as_bytes(), pixel);
        let loc = &idx.locations[&hash];
        assert_eq!(loc.at, last as u64);
        assert_eq!(loc.load(&mut file).unwrap(), pixel);
        file.get_mut()[last] ^= 1;
        assert_eq!(
            loc.load(&mut file).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn ranked_preparation_excludes_used_bases_and_variants_and_deduplicates() {
        let make = |n: u64| {
            Listed::test_graphics(vec![("mesh", format!("{n:016x}")), ("pixel", "p".into())])
        };
        let names = HashMap::from([("p".to_owned(), "PS_A_00000001_Wrapped".to_owned())]);
        let drawn = HashSet::from([make(1).key(), super::super::quad_key(&make(2).key())]);
        let masks = HashSet::from([make(3).key()]);
        let selected = select(
            vec![make(1), make(2), make(3), make(4), make(4)],
            &drawn,
            &masks,
            &names,
            10,
        );
        let keys = selected
            .into_iter()
            .map(|s| (s.key, s.mask))
            .collect::<Vec<_>>();
        assert_eq!(keys, [(make(4).key(), false), (make(1).key(), true)]);
    }

    #[test]
    fn ranked_preparation_rejects_unsupported_stage_sets_and_low_memory() {
        let record = |stages: &[&'static str]| {
            Listed::test_graphics(stages.iter().map(|&s| (s, "unused".into())).collect())
        };
        assert!(supported(&record(&["vertex"]), false));
        assert!(supported(&record(&["pixel", "mesh"]), true));
        assert!(!supported(&record(&["mesh"]), false));
        for stages in [
            &["vertex", "mesh"][..],
            &["compute"],
            &["pixel"],
            &["vertex", "pixel", "pixel"],
        ] {
            assert!(!supported(&record(stages), true));
        }
        let min = COMMIT_LOW_BYTES;
        assert!(room(Some((min, min))));
        assert!(!room(Some((min - 1, min))));
        assert!(!room(Some((min, min - 1))));
        assert!(!room(None));
    }
}
