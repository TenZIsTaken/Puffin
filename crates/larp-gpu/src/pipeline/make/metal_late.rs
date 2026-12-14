//! The loading screen cannot predict PSOs absent from the creation list.
//! Once the title has finished its bulk phases, new graphics creations are
//! rare. Use spare workers to start a bounded number before list recording.
use super::*;

pub(super) static ACTIVE: AtomicBool = AtomicBool::new(false);
static ROOM: AtomicUsize = AtomicUsize::new(0);
static INIT: std::sync::Once = std::sync::Once::new();

fn budget(value: Option<&str>) -> usize {
    value.and_then(|s| s.trim().parse().ok()).unwrap_or(0).min(128)
}

pub(super) fn after_phases() {
    INIT.call_once(|| {
        if lazy_pipelines() && larp_core::host::on_macos() {
            let limit = budget(std::env::var("LARP_MACOS_PSO_LATE").ok().as_deref());
            ROOM.store(limit, Ordering::Relaxed);
            ACTIVE.store(limit != 0, Ordering::Release);
        }
    });
}

fn admit(room: &AtomicUsize, submit: impl FnOnce() -> bool) -> bool {
    if room
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
        .is_err()
    {
        return false;
    }
    if submit() {
        return true;
    }
    room.fetch_add(1, Ordering::Relaxed);
    false
}

fn spare(outstanding: u64, headroom: Option<(u64, u64)>) -> bool {
    outstanding < 2 && headroom.is_some_and(|(commit, ram)| commit.min(ram) >= CRITICAL_BYTES)
}

pub(super) fn consider(p: &Arc<Pending>) {
    if ROOM.load(Ordering::Relaxed) == 0
        || p.made.get().is_some()
        || bulk_building()
        || PHASE_PRELOADS.0.load(Ordering::Relaxed) != 0
        || p.pending_state().is_some()
        || p.graphics.is_none()
    {
        return;
    }
    let free = avail_memory_headroom();
    let waiting = WAITING.load(Ordering::Relaxed);
    let queued = spare(waiting, free) && admit(&ROOM, || super::hint(p, "create"));
    if queued || std::env::var_os("LARP_PSO_HINT_TRACE").is_some_and(|v| v == "1") {
        let free_mb = free.map(|(commit, ram)| commit.min(ram) >> 20);
        tracing::info!(
            queued,
            waiting,
            ?free_mb,
            left = ROOM.load(Ordering::Relaxed),
            "Mac PSO: late creation"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_work_is_bounded_and_does_not_charge_failed_hints() {
        assert_eq!(budget(None), 0);
        assert_eq!(budget(Some("-1")), 0);
        assert_eq!(budget(Some(" 32 ")), 32);
        assert_eq!(budget(Some("400")), 128);
        let room = AtomicUsize::new(1);
        assert!(!admit(&room, || false));
        assert!(admit(&room, || !admit(&room, || panic!())));
        assert!(!admit(&room, || panic!()));
    }

    #[test]
    fn pressure_or_a_busy_queue_rejects_speculation() {
        let free = CRITICAL_BYTES;
        assert!(spare(1, Some((free, free))));
        assert!(!spare(2, Some((free, free))));
        assert!(!spare(0, None));
        assert!(!spare(0, Some((free - 1, free))));
        assert!(!spare(0, Some((free, free - 1))));
    }
}
