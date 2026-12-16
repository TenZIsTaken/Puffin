//! Read-only accounting under the existing SPARSE -> POOLS lock order.
//! A positive result says nothing about queue ordering, residency, or
//! permission to relocate. The snapshot and witness die with this call.

mod model;

use self::model::{Account, Interval, MAX_INTERVALS, MAX_SLOTS, Snapshot};
use super::{CARD_KINDS, CardSpace, Growth, Kind, POOLS, spaces_locked, try_pools};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::core::Interface;

const MAX_REGISTRY: usize = 4096;
const LOCK_BUDGET: Duration = Duration::from_millis(1);
type Spaces = [CardSpace; CARD_KINDS.len()];

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(all(
            windows,
            feature = "replay",
            not(feature = "diagnostics")
        )) && std::env::var("LARP_GEOMETRY_OWNERS").as_deref() == Ok("1")
            && std::env::var("LARP_MEM_LOG").as_deref() == Ok("1")
            && !crate::host::on_wine()
            && !larp_core::host::on_macos()
    })
}

/// Take both views at once. No allocation, tracing, driver calls, COM
/// clones, or drops of resources under either lock. A slot number alone
/// would be unsafe across replacement. Join on the exact heap object
/// while both references are borrowed and the locked slot cannot change.
fn capture(snapshot: &mut Snapshot) -> Result<(Spaces, Duration), &'static str> {
    let start = Instant::now();
    crate::sparse::inspect_geometry(MAX_REGISTRY, |roster| {
        let pools = try_pools(&POOLS, CARD_KINDS).ok_or("pools_unavailable")?;
        const { assert!(matches!(CARD_KINDS[0], Kind::Card)) };
        let pool = &pools[0];
        if pool.growth != Growth::Ready {
            return Err("growth_backoff");
        }
        if pool.heaps.len() > MAX_SLOTS
            || pools.iter().any(|p| p.heaps.len() > MAX_REGISTRY)
        {
            return Err("slot_limit");
        }
        let mut add = |interval| {
            if snapshot.ranges.len() >= MAX_INTERVALS {
                return Err("interval_limit");
            }
            if snapshot.ranges.len().is_multiple_of(64) && start.elapsed() >= LOCK_BUDGET {
                return Err("lock_budget");
            }
            snapshot.ranges.push(interval);
            Ok(())
        };
        for (slot, heap) in pool.heaps.iter().enumerate() {
            let Some(h) = heap else { continue };
            if pool.heaps[..slot]
                .iter()
                .flatten()
                .any(|other| other.heap.as_raw() == h.heap.as_raw())
            {
                return Err("duplicate_heap");
            }
            snapshot.accounts[slot] = Some(Account {
                size: h.size,
                free: h.free_bytes,
                largest: h.largest,
            });
            for (&at, &len) in &h.free {
                add(Interval::hole(slot, at, len))?;
            }
        }
        for owner in roster.chunks() {
            let t = owner.tiles;
            if t.kind != Kind::Card || t.pool != crate::hostmem::Pool::Geometry {
                return Err("foreign_pool");
            }
            let actual = pool
                .heaps
                .get(t.number)
                .and_then(Option::as_ref)
                .map(|h| h.heap.as_raw());
            model::same_heap(actual, t.heap.as_raw())?;
            let state = model::Owner {
                chunk: owner.chunk,
                width: owner.width,
                index: owner.index,
                users: owner.users,
                mapped: owner.mapped,
                pending: owner.pending,
                idle: owner.idle,
                dead: owner.dead,
            };
            add(Interval::geometry(t.number, t.at, t.len, state)?)?;
        }
        let spaces = spaces_locked(&pools);
        let elapsed = start.elapsed();
        if elapsed >= LOCK_BUDGET {
            return Err("lock_budget");
        }
        Ok((spaces, elapsed))
    })
}

fn observe() -> Result<Spaces, &'static str> {
    let mut snapshot = Snapshot::allocate()?;
    let (spaces, held) = capture(&mut snapshot)?;
    let report = snapshot.analyze()?;
    let card = &spaces[0];
    if card.heaps != report.heaps || card.free != report.free || card.capacity != report.capacity {
        return Err("accounting_mismatch");
    }
    let best = report.best;
    tracing::info!(
        lock_us = held.as_micros() as u64,
        heaps = report.heaps,
        grows = card.grows,
        capacity_bytes = report.capacity,
        free_bytes = report.free,
        active_bytes = report.active,
        pending_bytes = report.pending,
        idle_bytes = report.idle,
        dead_bytes = report.dead,
        unproven_bytes = report.unknown,
        empty_heaps = report.empty,
        active_only_heaps = report.exclusive,
        idle_only_heaps = report.idle_only,
        owner_pairs = report.pairs,
        sufficient_bytes_pairs = report.by_bytes,
        placement_pairs = report.feasible,
        witness = best.is_some(),
        source_bytes = best.map_or(0, |p| p.bytes),
        chunks = best.map_or(0, |p| p.chunks),
        destination_slots = best.map_or(0, |p| p.slots),
        destination_heaps = best.map_or(0, |p| p.destinations),
        "geometry ownership snapshot"
    );
    Ok(spaces)
}

/// Called only at the existing memory summary. A failed observation
/// cannot count as a negative result or suppress the ordinary summary.
pub(super) fn sample() -> Option<Spaces> {
    if !enabled() {
        return None;
    }
    match observe() {
        Ok(spaces) => Some(spaces),
        Err(reason) => {
            tracing::info!(reason, "geometry ownership skipped");
            None
        }
    }
}
