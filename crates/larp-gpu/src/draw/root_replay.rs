//! A graphics binding workload captured at the boundary between resolved
//! root arguments and D3D12 calls. Keep one complete signature run per file.
//! Resource values are identity tokens. Never serialize a device pointer.

use super::Arg;
use std::collections::HashMap;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

#[cfg(test)]
mod offline;
pub(crate) mod packets;
pub(super) mod mesh;

const MAGIC: &[u8; 8] = b"PFRBIND1";
const DRAWS: usize = 32;
// Leave two DWORDs for the verifier's output UAV.
const LIMIT: usize = 62;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Slot {
    kind: Arg,
    param: u8,
    width: u8,
}

impl Slot {
    fn cost(self) -> usize {
        match self.kind {
            Arg::Constants => self.width as usize,
            Arg::Table => 1,
            _ => 2,
        }
    }
}

struct Request {
    path: PathBuf,
    skip: u64,
    attempts: AtomicU64,
    done: AtomicBool,
}

fn request() -> Option<&'static Request> {
    static REQUEST: OnceLock<Option<Request>> = OnceLock::new();
    REQUEST
        .get_or_init(|| {
            let path = PathBuf::from(std::env::var_os("LARP_ROOT_REPLAY_CAPTURE")?);
            if !path.is_absolute()
                || path.extension().and_then(|e| e.to_str()) != Some("vkb")
                || !matches!(path.try_exists(), Ok(false))
            {
                tracing::warn!("LARP_ROOT_REPLAY_CAPTURE requires an absolute, fresh .vkb path");
                return None;
            }
            let skip = match std::env::var("LARP_ROOT_REPLAY_SKIP") {
                Err(std::env::VarError::NotPresent) => 0,
                v => match v.ok().and_then(|n| n.parse().ok()) {
                    Some(n) => n,
                    None => {
                        tracing::warn!(
                            "LARP_ROOT_REPLAY_SKIP requires an unsigned number of graphics binds"
                        );
                        return None;
                    }
                },
            };
            tracing::info!(skip, "graphics root binding capture armed");
            Some(Request {
                path,
                skip,
                attempts: AtomicU64::new(0),
                done: AtomicBool::new(false),
            })
        })
        .as_ref()
}

/// Moves with the recording across worker handoffs. Any unsuccessful bind
/// leaves it open, so the next bind discards the incomplete prefix.
pub(super) struct Probe {
    // Mutually exclusive with .vkb. Piggyback the existing opt-in
    // branch at Sent so ordinary play pays no new per-setter checks.
    packet: Option<Box<packets::Attempts>>,
    mesh: Option<Box<mesh::Attempt>>,
    list: u64,
    first: u64,
    open: bool,
    valid: bool,
    draws: usize,
    index: usize,
    cost: usize,
    mask: u64,
    slots: Vec<Slot>,
    ids: HashMap<(u8, u64), u32>,
    payload: Vec<u8>,
}

impl Probe {
    fn new(list: u64, first: u64) -> Self {
        Self {
            packet: None,
            mesh: None,
            list,
            first,
            open: true,
            valid: true,
            draws: 0,
            index: 0,
            cost: 0,
            mask: 0,
            slots: Vec::new(),
            ids: HashMap::new(),
            payload: Vec::new(),
        }
    }

    fn resume(&mut self, list: u64) -> bool {
        if self.open || self.list != list || !self.valid {
            return false;
        }
        self.open = true;
        self.index = 0;
        true
    }

    fn slot(&mut self, param: u32, kind: Arg, width: usize, range: [u8; 2]) -> bool {
        if !self.valid || !self.open || param >= LIMIT as u32 || !(1..=LIMIT).contains(&width) {
            self.valid = false;
            return false;
        }
        let slot = Slot {
            kind,
            param: param as u8,
            width: width as u8,
        };
        if self.draws == 0 {
            self.cost += slot.cost();
            if self.cost > LIMIT || self.mask & (1 << param) != 0 {
                self.valid = false;
                return false;
            }
            self.mask |= 1 << param;
            self.slots.push(slot);
        } else if self.slots.get(self.index) != Some(&slot) {
            self.valid = false;
            return false;
        }
        self.payload.extend(range);
        self.index += 1;
        true
    }

    pub(super) fn view(&mut self, param: u32, kind: Arg, value: u64, changed: bool) {
        if let Some(packet) = &mut self.packet {
            packet.note(param, kind, value, changed);
            return;
        }
        if let Some(mesh) = &mut self.mesh {
            mesh.view(param, kind, value, changed);
            return;
        }
        if self.slot(param, kind, 1, [0, u8::from(changed)]) {
            let next = self.ids.len() as u32 + 1;
            let id = self.ids.entry((kind as u8, value)).or_insert(next);
            self.payload.extend(id.to_le_bytes());
        }
    }

    pub(super) fn words(&mut self, param: u32, words: &[u32], range: Option<&Range<usize>>) {
        if let Some(packet) = &mut self.packet {
            packet.note(param, Arg::Constants, words.len() as u64, range.is_some());
            return;
        }
        if let Some(mesh) = &mut self.mesh {
            mesh.words(param, words, range.is_some());
            return;
        }
        let span = range.map_or([0; 2], |r| [r.start as u8, (r.end - r.start) as u8]);
        if self.slot(param, Arg::Constants, words.len(), span) {
            for word in words {
                self.payload.extend(word.to_le_bytes());
            }
        }
    }

    fn complete(&mut self) -> bool {
        self.open = false;
        self.valid &= self.index == self.slots.len()
            && self.mask == (1u64 << self.index) - 1
            && self.slots.iter().any(|s| s.kind == Arg::Constants)
            && self.slots.iter().any(|s| s.kind == Arg::Table)
            && self
                .slots
                .iter()
                .any(|s| matches!(s.kind, Arg::Cbv | Arg::Srv | Arg::Uav));
        self.draws += 1;
        self.valid && self.draws == DRAWS
    }

    fn encode(&self, skip: u64) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        bytes.extend(skip.to_le_bytes());
        bytes.extend(self.first.to_le_bytes());
        bytes.extend((self.draws as u32).to_le_bytes());
        bytes.extend((self.slots.len() as u32).to_le_bytes());
        for s in &self.slots {
            bytes.extend([s.kind as u8, s.param, s.width, 0]);
        }
        bytes.extend_from_slice(&self.payload);
        bytes.extend(blake3::hash(&bytes).as_bytes());
        bytes
    }
}

pub(super) fn start(probe: &mut Option<Box<Probe>>, list: u64, compute: bool, fresh: bool) {
    let Some(r) = request() else {
        if let Some(attempts) = packets::binding(list, compute) {
            *probe = Some(Box::new(Probe { packet: Some(attempts), ..Probe::new(list, 0) }));
        } else if !compute && super::mesh_runs::recording() {
            *probe = Some(Box::new(Probe {
                mesh: Some(Box::new(mesh::Attempt::new(list))),
                ..Probe::new(list, 0)
            }));
        } else if probe.is_some() {
            *probe = None;
        }
        return;
    };
    if compute || r.done.load(Relaxed) {
        *probe = None;
        return;
    }
    let first = r.attempts.fetch_add(1, Relaxed);
    if first < r.skip {
        return;
    }
    if fresh {
        *probe = Some(Box::new(Probe::new(list, first)));
    } else if !probe.as_mut().is_some_and(|p| p.resume(list)) {
        *probe = None;
    }
}

fn publish(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("vkb");
    let temp = path.with_extension(format!("{ext}.{}.partial", std::process::id()));
    let mut file = std::fs::File::create_new(&temp)?;
    let result = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| std::fs::hard_link(&temp, path));
    let _ = std::fs::remove_file(temp);
    result
}

pub(super) fn finish(
    state: &mut super::State,
    list: &super::HostList,
    pipeline: &super::HostPipeline,
    heap: Option<packets::Heap<'_>>,
) {
    let probe = &mut state.sent.probe;
    let Some(p) = probe else { return };
    if let Some(attempts) = p.packet.take() {
        *probe = None;
        packets::bound(state, list, pipeline, heap, *attempts);
        return;
    }
    if let Some(attempt) = p.mesh.take() {
        *probe = None;
        let roots = attempt.finish(state, list, pipeline);
        super::mesh_runs::bound(state, list, pipeline, roots);
        return;
    }
    if !p.complete() {
        if !p.valid {
            *probe = None;
        }
        return;
    }
    let p = probe.take().unwrap();
    let Some(r) = request() else { return };
    if !r.done.swap(true, Relaxed) {
        match publish(&r.path, &p.encode(r.skip)) {
            Ok(()) => tracing::info!(
                first = p.first,
                params = p.slots.len(),
                draws = DRAWS,
                "graphics root binding capture saved"
            ),
            Err(error) => tracing::warn!(%error, "graphics root binding capture failed"),
        }
    }
}
