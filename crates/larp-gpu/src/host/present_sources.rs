//! Optional ownership and ordering for a queued plain desktop present.
//! A copy list has no title resource handles to pass to HostList::uses.
//! Keep the exact source owners on that recording and expose only reads
//! and the layout changes which the original bracket already recorded.

use super::{HostList, TexUse, Touch};
use crate::resource::HostTexture;
use std::sync::{Arc, Mutex, MutexGuard, Once, OnceLock, TryLockError};
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode { Off, Sources, Ordered }

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("LARP_PRESENT_SOURCES").as_deref() {
        Ok("1") => Mode::Sources,
        Ok("ordered") => Mode::Ordered,
        _ => Mode::Off,
    })
}

pub(super) fn enabled() -> bool {
    mode() != Mode::Off
}

type Submission<'a> = MutexGuard<'a, [u64; 2]>;

fn begin(mode: Mode, eligible: bool, submitted: &Mutex<[u64; 2]>) -> Option<(Submission<'_>, bool)> {
    if mode != Mode::Ordered || !eligible {
        return None;
    }
    Some(match submitted.try_lock() {
        Ok(g) => (g, false),
        Err(TryLockError::Poisoned(e)) => (e.into_inner(), false),
        Err(TryLockError::WouldBlock) => (submitted.lock().unwrap_or_else(|e| e.into_inner()), true),
    })
}

// HostList::layouts_submitted publishes under this same mutex. In the
// ordered probe, keep that publication out of the interval from reading
// the very first layout through enqueuing the copy. Transfer the guard to
// submit, which must release it before DXGI Present. No CPU fence wait.
pub(super) fn begin_ordered(
    eligible: bool, submitted: &Mutex<[u64; 2]>, frame: u64, hud: usize, air: u64,
) -> Option<Submission<'_>> {
    let (guard, contended) = begin(mode(), eligible, submitted)?;
    static FIRST: Once = Once::new();
    static CONTENTION: Once = Once::new();
    FIRST.call_once(|| tracing::info!(frame, hud, air, "present layouts locked through submission"));
    if contended {
        CONTENTION.call_once(|| tracing::info!(frame, hud, air, "present recording waited for submission lock"));
    }
    Some(guard)
}

struct Plane<T> {
    owner: Arc<T>,
    physical: usize,
    bracket: bool,
}

pub(super) struct Planes<T> {
    dest: usize,
    planes: Vec<Plane<T>>,
    views: crate::planes::retained::Views,
    refused: bool,
}

impl<T> Planes<T> {
    fn new(dest: usize) -> Self {
        Self { dest, planes: Vec::new(), views: Default::default(), refused: false }
    }

    // Physical identities are compared only, never used to recover an
    // owner. Queue dependency keys are the same Arc identities as Named.
    fn add(&mut self, owner: &Arc<T>, owned: usize, bound: usize, bracket: bool) {
        if owned != bound || owned == 0 || owned == self.dest {
            self.refused = true;
            return;
        }
        for earlier in &mut self.planes {
            let same = Arc::ptr_eq(&earlier.owner, owner);
            if same != (earlier.physical == owned) {
                self.refused = true;
                return;
            }
            if same {
                earlier.bracket |= bracket;
                return;
            }
        }
        self.planes.push(Plane { owner: owner.clone(), physical: owned, bracket });
    }

    fn declare(&self, touch: &mut Touch, identity: impl Fn(&T) -> usize) -> bool {
        if self.refused || self.planes.is_empty()
            || self.planes.iter().any(|p| p.physical != identity(&p.owner))
        {
            return false;
        }
        for plane in &self.planes {
            let key = Arc::as_ptr(&plane.owner) as usize;
            let usage = touch.textures.entry(key).or_insert(TexUse { write: false, bracket: false });
            usage.bracket |= plane.bracket;
        }
        true
    }
}

fn physical(copy: &HostTexture) -> usize {
    copy.texture.as_raw() as usize
}

// Diagnostic only. Emit after queue submission but before entering DXGI,
// and again on return. A missing return or failed status invalidates the run.
pub(super) fn entering(frame: u64, flight: u64, hud: usize, air: u64, ordered: bool) {
    tracing::info!(
        "queued present begin frame={frame} flight={flight} hud={hud} air={air} ordered={}",
        u8::from(ordered)
    );
}

pub(super) fn returned(frame: u64, status: i32) {
    tracing::info!("queued present end frame={frame} status={status}");
}

impl Planes<HostTexture> {
    pub(super) fn scene(
        owner: &Arc<HostTexture>,
        source: &ID3D12Resource,
        back: &ID3D12Resource,
        bracket: bool,
    ) -> Self {
        let mut reads = Self::new(back.as_raw() as usize);
        reads.add(owner, physical(owner), source.as_raw() as usize, bracket);
        reads
    }

    pub(super) fn overlay(&mut self, owner: &Arc<HostTexture>, source: &ID3D12Resource, bracket: bool) {
        self.add(owner, physical(owner), source.as_raw() as usize, bracket);
    }
}

// execute_own has a single ready Touch. Insert dependencies before
// graphics_lists examines earlier flights, and keep them in that same
// Touch for later compute submissions. The ordinary recording owns the
// Arcs through its next reset, which requires FINISHED >= flown. Never
// hold a swap-chain backbuffer here (it must be releasable at resize).
pub(super) fn declare(runs: &[&HostList], touch: &mut Touch) {
    if !enabled() {
        return;
    }
    static FIRST: Once = Once::new();
    static REFUSED: Once = Once::new();
    for list in runs {
        let deferred = list.deferred();
        for item in &deferred.held {
            let Some(planes) = item.downcast_ref::<Planes<HostTexture>>() else { continue };
            if planes.declare(touch, physical) {
                FIRST.call_once(|| {
                    let moved = planes.planes.iter().filter(|plane| plane.bracket).count();
                    tracing::info!(sources = planes.planes.len(), moved, "present source owners and reads retained");
                });
            } else {
                REFUSED.call_once(|| tracing::warn!("present source owner proof refused"));
            }
        }
    }
}

impl HostList {
    // Only the exact queued recording carrying the plane owners can lease
    // descriptors. A failed proof cannot fall through to the shared ring.
    pub(crate) fn with_present_views<T>(
        &self,
        plane: &ID3D12Resource,
        reserve: impl FnOnce(&mut crate::planes::retained::Views) -> Result<T, &'static str>,
    ) -> Option<Result<T, &'static str>> {
        if !enabled() {
            return None;
        }
        let mut deferred = self.deferred();
        let record = deferred.held.iter_mut()
            .find_map(|item| item.downcast_mut::<Planes<HostTexture>>())?;
        let bound = plane.as_raw() as usize;
        if record.refused || !record.planes.iter()
            .any(|p| p.physical == bound && physical(&p.owner) == bound)
        {
            return Some(Err("unproven presentation plane"));
        }
        Some(reserve(&mut record.views))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{bracketed, meet, untold};

    #[test]
    fn only_ordered_queued_present_excludes_intervening_publication() {
        let submitted = Mutex::new([9, 11]);
        for (mode, eligible) in [(Mode::Off, true), (Mode::Sources, true), (Mode::Ordered, false)] {
            assert!(begin(mode, eligible, &submitted).is_none());
            assert!(submitted.try_lock().is_ok());
        }
        let (mut guard, contended) = begin(Mode::Ordered, true, &submitted).unwrap();
        assert!(!contended);
        std::thread::scope(|scope| {
            scope.spawn(|| assert!(matches!(submitted.try_lock(), Err(TryLockError::WouldBlock))))
                .join().unwrap();
        });
        guard[0] += 1;
        drop(guard);
        assert_eq!(*submitted.try_lock().unwrap(), [10, 11]);
    }

    #[test]
    fn owns_each_unique_source_until_recycle_and_conflicts_with_writers() {
        let scene = Arc::new(41usize);
        let hud = Arc::new(57usize);
        let weak = Arc::downgrade(&scene);
        let key = Arc::as_ptr(&scene) as usize;
        let mut planes = Planes::new(1);
        planes.add(&scene, 41, 41, false);
        planes.add(&hud, 57, 57, false);
        planes.add(&scene, 41, 41, false);
        assert_eq!(Arc::strong_count(&scene), 2);
        drop(scene);
        drop(hud);
        let mut current = Touch::default();
        assert!(planes.declare(&mut current, |v| *v));
        assert_eq!(current.textures.len(), 2);
        let mut peer = Touch::default();
        peer.textures.insert(key, TexUse { write: false, bracket: false });
        assert!(!meet(&current, &peer).order);
        peer.textures.get_mut(&key).unwrap().write = true;
        assert!(meet(&current, &peer).order && meet(&peer, &current).order);
        assert!(weak.upgrade().is_some());
        drop(planes);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn existing_transitions_order_named_and_untracked_readers_both_ways() {
        let scene = Arc::new(9usize);
        let key = Arc::as_ptr(&scene) as usize;
        let mut planes = Planes::new(1);
        for moved in [false, true, false] {
            planes.add(&scene, 9, 9, moved);
        }
        let mut current = Touch::default();
        assert!(planes.declare(&mut current, |v| *v));
        assert!(current.textures[&key].bracket && !current.textures[&key].write);
        let mut peer = Touch::default();
        assert_eq!(untold(&current, &peer), 1);
        assert_eq!(bracketed(&peer, &current, 0), 1);
        peer.textures.insert(key, TexUse { write: false, bracket: false });
        assert!(meet(&current, &peer).order && meet(&peer, &current).order);
        assert_eq!(untold(&current, &peer), 0);
        assert_eq!(bracketed(&peer, &current, 0), 0);
    }

    #[test]
    fn stale_owner_alias_or_backbuffer_never_publishes_a_partial_set() {
        let scene = Arc::new(9usize);
        let alias = Arc::new(9usize);
        for (owner, owned, bound) in [
            (&scene, 9, 1), (&scene, 9, 0), (&scene, 0, 0),
            (&scene, 1, 1), (&scene, 8, 8), (&alias, 9, 9),
        ] {
            let mut planes = Planes::new(1);
            planes.add(&scene, 9, 9, false);
            planes.add(owner, owned, bound, true);
            let mut empty = Touch::default();
            assert!(!planes.declare(&mut empty, |v| *v));
            assert!(empty.textures.is_empty());
        }
        let mut planes = Planes::new(1);
        planes.add(&scene, 9, 9, false);
        assert!(!planes.declare(&mut Touch::default(), |_| 8));
    }
}
