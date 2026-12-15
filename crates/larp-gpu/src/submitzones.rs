//! The submit path's zones in the profiler (builds that are its client,
//! `larp_tracy::ON`): the title's queue calls and
//! present, the frame event wait, the layer's places around a submission
//! ([`enter`]), the stages of a submission one after another inside it
//! ([`submission`], [`to`]), and the waits and host calls inside those
//! ([`within`], [`host`]).
//!
//! A place entered is a zone until its guard goes; a stage is a zone from
//! its [`to`] until the next one or the end of the place it is in. A place
//! entered inside a stage is a zone inside the stage's, its own stages end
//! with it, and the stage goes on after it: zones end in the order they
//! began.
//! A reader of the trace finds the frames by "the title's present".
//! Without a trace server, LARP_SUBMIT_TIMINGS=1 samples just the
//! submission stages and logs cumulative wall times at frame reports.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use larp_tracy::Zone;

/// A place or stage that has a zone.
#[derive(Clone, Copy)]
pub(crate) enum Place {
    // `Host::submit`, stage by stage.
    /// Waiting for the submission lock.
    Lock,
    /// `plan_card_order`.
    Plan,
    /// `late_blocked` and the settle or wait it asks for.
    Blocked,
    /// The sweep, with the settle made for it.
    Sweep,
    /// `make_waiting`, `shadow::preparing`.
    Begin,
    /// The one write-watch asking, its rechecks and the settles they ask for.
    AskOnce,
    /// `run_deferred` of each list (with its planned fills' wait).
    Steps,
    /// `prelude` of each list.
    Preludes,
    /// `Batch::flush`.
    Flush,
    /// `ask_once_end`, `take_snapshots`, the settle for card results.
    Snapshots,
    PiecesSend,
    TextureSend,
    SmallSend,
    HeapSend,
    HeapCut,
    CopySignal,
    TileMappings,
    CardBefore,
    /// The host's `ExecuteCommandLists` of the lists, its `Signal`, the
    /// card clock's signal.
    Execute,
    /// After the send: the ranges the flight declares, until the return.
    After,
    /// A submission that is waited for: from its execute to the return.
    Sync,
    // Outside `Host::submit`.
    /// The title's `ExecuteCommandLists`, outside what is below.
    Queue,
    /// `execute_late` around its submission: joining the line of flights.
    Join,
    /// `execute_late` after the join: the settle or wait it asks for
    /// (fewer than 256 lists in the air; bottom-of-pipe writes).
    Most,
    /// `land`: landed flights' lists reset and kept.
    Land,
    /// `queue::release_held`, outside the submissions it makes.
    Release,
    /// The title's present, outside the above.
    Present,
    /// The title's queue `Signal`.
    Signal,
    /// The title's queue `Wait`.
    Wait,
    /// The frame event wait (`frame::wait`, sleeping to the tick).
    FrameWait,
}

/// A wait or host call inside a place ([`within`]).
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// Waiting for flights to land, or for the card.
    Landings,
    /// Waiting for the submission lock outside a submission.
    Lock,
    /// A host call of the layer's own: list resets and closes,
    /// `ExecuteCommandLists`, `UpdateTileMappings`, signals.
    Host,
}

thread_local! {
    /// The zone of the stage this thread is in.
    static STAGE: RefCell<Option<Zone>> = const { RefCell::new(None) };
}

fn of(place: Place) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match place {
        Place::Lock => at!("submit: the submission lock"),
        Place::Plan => at!("submit: plan_card_order"),
        Place::Blocked => at!("submit: late_blocked"),
        Place::Sweep => at!("submit: sweep"),
        Place::Begin => at!("submit: make_waiting"),
        Place::AskOnce => at!("submit: the write-watch asking"),
        Place::Steps => at!("submit: steps (copies, refreshes, fills)"),
        Place::Preludes => at!("submit: preludes"),
        Place::Flush => at!("submit: flushes"),
        Place::Snapshots => at!("submit: snapshots"),
        Place::PiecesSend => at!("submit: pieces_send"),
        Place::TextureSend => at!("submit: texture_send"),
        Place::SmallSend => at!("submit: small_send"),
        Place::HeapSend => at!("submit: heap_send"),
        Place::HeapCut => at!("submit: heapfeed cut"),
        Place::CopySignal => at!("submit: signal copies"),
        Place::TileMappings => at!("submit: tile mappings"),
        Place::CardBefore => at!("submit: card_before"),
        Place::Execute => at!("submit: execute and signal"),
        Place::After => at!("submit: after the send"),
        Place::Sync => at!("submit: waited-for submission"),
        Place::Queue => at!("the title's ExecuteCommandLists"),
        Place::Join => at!("execute_late: join the line"),
        Place::Most => at!("execute_late: the wait under 256 lists"),
        Place::Land => at!("land: lists reset"),
        Place::Release => at!("release_held"),
        Place::Present => at!("the title's present"),
        Place::Signal => at!("the title's queue Signal"),
        Place::Wait => at!("the title's queue Wait"),
        Place::FrameWait => at!("frame event wait"),
    })
}

/// A place's zone and the stage it interrupts, until the guard goes.
#[must_use]
pub(crate) struct Opened {
    zone: Option<Zone>,
    outer: Option<Zone>,
}

/// In `place` until the guard goes.
pub(crate) fn enter(place: Place) -> Opened {
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None };
    }
    let zone = of(place);
    let outer = STAGE.with(|s| s.take());
    Opened { zone: Some(zone), outer }
}

fn open_submission() -> Opened {
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None };
    }
    let zone = larp_tracy::zone!("submission");
    let outer = STAGE.with(|s| s.replace(Some(of(Place::Lock))));
    Opened { zone: Some(zone), outer }
}

const COUNT: usize = Place::Sync as usize + 1;
static STAGE_NS: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];

pub(crate) fn measuring() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_SUBMIT_TIMINGS").is_some_and(|v| v == "1"))
}

/// These are subintervals of HeapSend, not extra work to add to its time.
/// Count once per drain, never once per write or upload block.
#[derive(Clone, Copy)]
pub(crate) enum Drain {
    Gather,
    Partition,
    Stage,
    Writers,
    Send,
}

static DRAIN_NS: [AtomicU64; Drain::Send as usize + 1] = [const { AtomicU64::new(0) }; Drain::Send as usize + 1];

pub(crate) struct HeapTiming(Option<Instant>);

impl HeapTiming {
    pub(crate) fn start() -> Self {
        Self(measuring().then(Instant::now))
    }

    #[inline]
    pub(crate) fn finish(&mut self, step: Drain) {
        if let Some(since) = &mut self.0 {
            let now = Instant::now();
            DRAIN_NS[step as usize].fetch_add((now - *since).as_nanos() as u64, Ordering::Relaxed);
            *since = now;
        }
    }
}

/// The timer belongs to this submission even if another zone is opened
/// inside it. Count repeated per-list steps individually, including the
/// final stage on early returns. No timer reads in ordinary runs.
#[must_use]
pub(crate) struct Submission {
    _opened: Opened,
    stage: Option<(Instant, Place)>,
}

pub(crate) fn submission() -> Submission {
    Submission {
        _opened: open_submission(),
        stage: measuring().then(|| (Instant::now(), Place::Lock)),
    }
}

impl Submission {
    #[inline]
    fn mark(&mut self, next: Place) {
        if let Some((since, stage)) = &mut self.stage {
            let now = Instant::now();
            STAGE_NS[*stage as usize].fetch_add((now - *since).as_nanos() as u64, Ordering::Relaxed);
            *since = now;
            *stage = next;
        }
    }

    #[inline]
    pub(crate) fn to(&mut self, place: Place) {
        self.mark(place);
        to(place);
    }
}

impl Drop for Submission {
    fn drop(&mut self) {
        self.mark(Place::Lock);
    }
}

pub(crate) fn report(frames: usize) {
    if !measuring() {
        return;
    }
    crate::list::report_spares(frames);
    let us = |p: Place| STAGE_NS[p as usize].swap(0, Ordering::Relaxed) / 1000;
    let drain = |p: Drain| DRAIN_NS[p as usize].swap(0, Ordering::Relaxed) / 1000;
    tracing::info!(
        frames,
        lock_us = us(Place::Lock),
        plan_us = us(Place::Plan),
        blocked_us = us(Place::Blocked),
        sweep_us = us(Place::Sweep),
        begin_us = us(Place::Begin),
        ask_once_us = us(Place::AskOnce),
        steps_us = us(Place::Steps),
        preludes_us = us(Place::Preludes),
        flush_us = us(Place::Flush),
        snapshots_us = us(Place::Snapshots),
        pieces_send_us = us(Place::PiecesSend),
        texture_send_us = us(Place::TextureSend),
        small_send_us = us(Place::SmallSend),
        heap_send_us = us(Place::HeapSend),
        heap_gather_us = drain(Drain::Gather),
        heap_partition_us = drain(Drain::Partition),
        heap_stage_us = drain(Drain::Stage),
        heap_writers_us = drain(Drain::Writers),
        heap_dispatch_us = drain(Drain::Send),
        heap_cut_us = us(Place::HeapCut),
        copy_signal_us = us(Place::CopySignal),
        tile_mappings_us = us(Place::TileMappings),
        card_before_us = us(Place::CardBefore),
        execute_us = us(Place::Execute),
        after_us = us(Place::After),
        sync_us = us(Place::Sync),
        "submission stage totals"
    );
}

impl Drop for Opened {
    fn drop(&mut self) {
        if !larp_tracy::ON {
            return;
        }
        // Its last stage, then itself, then the stage it interrupted
        // goes on: zones end in the order they began.
        drop(STAGE.with(|s| s.take()));
        drop(self.zone.take());
        let outer = self.outer.take();
        STAGE.with(|s| *s.borrow_mut() = outer);
    }
}

/// The next stage of a submission (or the next part of a place).
pub(crate) fn to(place: Place) {
    if !larp_tracy::ON {
        return;
    }
    drop(STAGE.with(|s| s.take()));
    let next = of(place);
    STAGE.with(|s| *s.borrow_mut() = Some(next));
}

/// A wait or host call, a zone until it goes.
pub(crate) fn within(kind: Kind) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match kind {
        Kind::Landings => at!("wait: landings or the card"),
        Kind::Lock => at!("wait: the submission lock"),
        Kind::Host => at!("host call"),
    })
}

/// `f`, a host call of the layer's own ([`Kind::Host`]).
pub(crate) fn host<R>(f: impl FnOnce() -> R) -> R {
    let _host = within(Kind::Host);
    f()
}
