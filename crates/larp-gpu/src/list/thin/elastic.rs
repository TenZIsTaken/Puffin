//! `LARP_THIN_ELASTIC=1`: how many threads of ours translate lists beside
//! the title's, chosen by trying one other count against the frames.
//!
//! Why: with all its translators an i7-8700 (six cores, the title filling
//! them) had its frames come long and short in turn: a thread of ours
//! holding a list was displaced by the title's job threads 9,400 times a
//! second while the submission waited for that list. With the title's own
//! threads translating, the 99th-percentile frame was 26% shorter and no
//! frame passed 65 ms; with two translators beside them it was also the
//! fastest, 4% over six. A 9800X3D on the same day was as full by every
//! reading (one idle logical processor in sixteen, translators off the
//! processor a quarter of their time) and was 6% slower with fewer than
//! all eight. Idle processors and displaced translators were tried as the
//! measure and told these two machines the same thing. Only the frames
//! tell them apart, which is what [`super::adapt`] found for all or none.
//!
//! How: seats are the translators that may hold a list nobody waits for.
//! A trial runs pairs of windows of [`WINDOW_MS`], one at another count
//! and one at the count kept, in an order drawn at random for each pair,
//! each window scored as [`super::adapt`] scores its windows: the mean
//! frame time, plus half the mean change from frame to frame, plus a
//! quarter of how far the longest frame lies above the mean. Only pairs of
//! a like load are compared. The other count is kept if it wins the pairs
//! its bar asks for ([`AWAY`] to leave the count kept, [`BACK`] to return
//! to every seat), and the search goes on in the same direction after
//! [`AGAIN_MS`]. A trial ends as soon as that cannot happen. Otherwise the
//! next trial looks the other way, and the wait before it doubles from
//! [`HOLD_FIRST_MS`] to [`HOLD_MOST_MS`]. [`Governor::other`] says which
//! count each trial looks at.
//!
//! Why so many pairs: replayed on the frames recorded on both machines,
//! with nothing changed between the windows, the route's own wander puts
//! one pair in ten below 0.89 and one in ten above 1.11. Five pairs in a
//! fixed order, four to win, moved the count in 5-15% of such trials; a
//! load that swings with the period of the order moves it every time. In
//! an order drawn at random a pair is won by chance half the time at most,
//! whatever the load does, and thirteen of fourteen with the first among
//! them one time in a thousand. The six-core's gain with two seats (a
//! score 20% better) is found by nearly every trial; a gain of 5% by few,
//! and it would take some forty pairs to tell from the wander. Counts
//! that close are left alone.
//!
//! Where the other count is worse a trial mostly ends with its first pair:
//! a second or two at that count, once a minute when nothing changes. That
//! is the difference from trying all against none for twelve seconds of
//! every minute.
//!
//! While every seat is granted nothing changes: chunks are queued and
//! taken as before. With fewer, the title's thread translates a chunk it
//! hands over at once if no seat is free. A list it queued it takes back
//! at a later chunk if no translator began it and none can (no seat is
//! free, or the list is three chunks behind), and from a translator that
//! reserved it but has not run for three chunks. A list a translator
//! holds stays with it. Lists a submission waits for are taken by any
//! translator whatever the seats, as before. Order within a list, the one
//! translator at a time, the pins and the waits are unchanged: the title's
//! thread translating its own chunk is the path [`super::adapt`] and
//! external calls already take.

use super::adapt::Window;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

/// How long each count is tried at a time.
pub(super) const WINDOW_MS: u64 = 1_000;
/// What of a window is not counted: lists handed over before the switch
/// are still being submitted.
const SETTLE_MS: u64 = 200;
/// What the other count must show in a trial to be kept.
struct Bar {
    /// The pairs compared at most, and how many of them it may lose.
    pairs: usize,
    losses: usize,
    /// Whether losing the first pair ends the trial.
    first: bool,
    /// What the median of its score over the kept count's must lie below.
    below: f64,
}
/// For leaving the count kept: thirteen pairs of fourteen, the first among
/// them, and better by [`MARGIN`]. Replayed on the desktop's frames with
/// nothing changed between the windows this moved the count in one trial
/// in a thousand; a count 10% better was found in 52% of trials and one
/// 15% better in 84% (ten of ten: 31% and 65%), and a trial of a count 5%
/// worse spent 1.8 s there.
const AWAY: Bar = Bar { pairs: 14, losses: 1, first: true, below: 1.0 - MARGIN };
/// For returning to every seat: five pairs of six, and better at all.
/// Every seat is how the lists were translated before there were seats,
/// so a lower count has to go on showing its gain. In the same replay
/// this returned from a count 5% worse in 48% of trials and from one 5%
/// better in 0.5%.
const BACK: Bar = Bar { pairs: 6, losses: 1, first: false, below: 1.0 };
/// The share by which another count must score better (the median of its
/// pairs) to leave the one kept: a gain too small to matter moves nothing.
const MARGIN: f64 = 0.03;
/// Windows are compared only if their draws a frame are within this share
/// of each other.
const LIKE_DRAWS: f64 = 0.20;
/// Pairs running that could not be compared (menus, a loading screen, the
/// view changing, a stall) after which a trial is given up. It is also
/// given up after twice its bar's pairs in all.
const UNLIKE: usize = 5;
/// Pairs compared from which a trial lost with the other count ahead (its
/// median under the bar) is run again after [`HOLD_FIRST_MS`].
const AHEAD: usize = 6;
/// After a trial that kept the count: how long until the next, at first
/// and at most.
const HOLD_FIRST_MS: u64 = 10_000;
const HOLD_MOST_MS: u64 = 60_000;
/// After a trial that moved the count: how soon the next step that way.
const AGAIN_MS: u64 = 1_000;
/// After a trial given up: how long until the next, at first and at most.
const RETRY_MS: u64 = 5_000;
const RETRY_MOST_MS: u64 = 20_000;

/// What a trial found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Verdict {
    /// The count kept before, the count tried, and the count kept now.
    pub(super) kept: usize,
    pub(super) tried: usize,
    pub(super) now: usize,
    /// Pairs compared, and of them those the tried count won (all, or all
    /// but the last).
    pub(super) pairs: usize,
    pub(super) wins: usize,
    /// Pairs that could not be compared.
    pub(super) unlike: usize,
    /// Median over the pairs of the tried count's score over the kept
    /// count's (below 1: the tried count better; 1 with no pairs).
    pub(super) ratio: f64,
}

#[derive(Debug)]
enum Phase {
    /// Keeping the count until `until`.
    Holding { until: u64 },
    /// Trying `tried`. A pair is two windows, at the tried count first if
    /// `tried_first`: the window under way, the pair's first once done, the
    /// tried count's score over the kept one's for each pair compared, and
    /// the pairs that could not be, in all and in a row.
    Trying {
        tried: usize,
        tried_first: bool,
        since: u64,
        window: Window,
        first: Option<Window>,
        ratios: Vec<f64>,
        unlike: usize,
        row: usize,
    },
}

/// The controller: told of each presented frame, says how many seats.
/// Times are in microseconds from any fixed start.
#[derive(Debug)]
pub(super) struct Governor {
    most: usize,
    kept: usize,
    /// Whether the next trial looks at fewer seats, and the trials each
    /// way that kept the count since it last moved.
    down: bool,
    down_kept: usize,
    up_kept: usize,
    hold_ms: u64,
    retry_ms: u64,
    phase: Phase,
    /// Draws the order of each pair ([`flip`]).
    order: u64,
    last: Option<u64>,
    last_ms: Option<f64>,
    drawn: Option<u64>,
}

/// The next order of a pair: whether the tried count comes first. Drawn,
/// not taken in turn: a load that swings by itself (a camera pan, a patrol
/// coming round) then favours neither count from pair to pair, and each
/// pair is won by chance half the time at most.
fn flip(order: &mut u64) -> bool {
    // xorshift64: any sequence without a period near a trial's will do.
    *order ^= *order << 13;
    *order ^= *order >> 7;
    *order ^= *order << 17;
    *order >> 63 == 1
}

impl Governor {
    /// Starts at `now` with every one of `most` seats.
    pub(super) fn new(most: usize, now: u64) -> Self {
        Governor {
            most,
            kept: most,
            down: true,
            down_kept: 0,
            up_kept: 0,
            hold_ms: HOLD_FIRST_MS,
            retry_ms: RETRY_MS,
            phase: Phase::Holding { until: now + RETRY_MS * 1_000 },
            order: 0x9E37_79B9_7F4A_7C15,
            last: None,
            last_ms: None,
            drawn: None,
        }
    }

    /// The seats now: the count tried during its window of a pair, else the
    /// count kept.
    pub(super) fn seats(&self) -> usize {
        match self.phase {
            Phase::Trying { tried, tried_first, ref first, .. } if tried_first == first.is_none() => tried,
            _ => self.kept,
        }
    }

    /// Whether the next trial looks at fewer seats: there is no other way
    /// from all or from none.
    fn looks_down(&self) -> bool {
        self.kept != 0 && (self.kept >= self.most || self.down)
    }

    /// The count the next trial looks at, one further each time a trial
    /// that way kept the count, and round again. Down: half the seats kept
    /// (rounded up), half of that and so on to one, then none, then one
    /// fewer: from six 3, 2, 1, 0, 5 (a gain may only show with very few,
    /// and the six-core's best count was two). Up: all, one more, all,
    /// halfway to all; all comes every other time because it is the count
    /// to return to ([`BACK`]). One fewer and one more make every count
    /// reachable from every other. `None` with no translators.
    fn other(&self) -> Option<usize> {
        if self.most == 0 {
            return None;
        }
        Some(if self.looks_down() {
            let halvings =
                || std::iter::successors(Some(self.kept), |&c| (c > 0).then(|| if c == 1 { 0 } else { c.div_ceil(2) })).skip(1);
            let fewer = self.kept.saturating_sub(1);
            // One fewer is among the halvings of three seats or less.
            let steps = halvings().count() + usize::from(self.kept > 3);
            halvings().nth(self.down_kept % steps).unwrap_or(fewer)
        } else {
            [self.most, self.kept + 1, self.most, (self.kept + self.most).div_ceil(2)][self.up_kept % 4]
        })
    }

    /// The count kept, whatever a trial is trying.
    pub(super) fn kept(&self) -> usize {
        self.kept
    }

    /// Forget the frame before: the next one's time would span a gap. A
    /// pair under way begins again with that frame.
    pub(super) fn gap(&mut self) {
        self.last = None;
        self.last_ms = None;
        self.drawn = None;
    }

    /// A frame presented at `now`, with `drawn` draws counted so far. A
    /// verdict when a trial ends.
    pub(super) fn frame(&mut self, now: u64, drawn: u64) -> Option<Verdict> {
        let ms = self.last.map(|l| now.saturating_sub(l) as f64 / 1_000.0);
        let draws = self.drawn.map(|d| drawn.saturating_sub(d) as f64);
        let step = match (ms, self.last_ms) {
            (Some(a), Some(b)) => Some((a - b).abs()),
            _ => None,
        };
        // A window's length without a frame (a load, the title held for
        // pipelines) is a gap whoever caused it: scored, its one frame
        // would decide the pair for whichever count it fell to.
        let apart = ms.is_none_or(|ms| ms >= WINDOW_MS as f64);
        self.last = Some(now);
        self.last_ms = if apart { None } else { ms };
        self.drawn = Some(drawn);
        if let Phase::Holding { until } = self.phase {
            if now >= until {
                self.phase = match self.other() {
                    Some(tried) => Phase::Trying {
                        tried,
                        tried_first: flip(&mut self.order),
                        since: now,
                        window: Window::default(),
                        first: None,
                        ratios: Vec::new(),
                        unlike: 0,
                        row: 0,
                    },
                    None => Phase::Holding { until: now + HOLD_MOST_MS * 1_000 },
                };
            }
            return None;
        }
        let Phase::Trying { tried, tried_first, since, window, first, ratios, unlike, row } = &mut self.phase else {
            return None;
        };
        if apart {
            // The pair under way begins again here, and counts as one that
            // could not be compared: a title that keeps stalling does not
            // hold a trial open.
            *since = now;
            *window = Window::default();
            *first = None;
            *unlike += 1;
            *row += 1;
        } else {
            let into = now.saturating_sub(*since);
            if let (Some(ms), Some(draws)) = (ms, draws)
                && into >= SETTLE_MS * 1_000
            {
                window.add(ms, step, draws);
            }
            if into < WINDOW_MS * 1_000 {
                return None;
            }
            let done = std::mem::take(window);
            *since = now;
            let Some(before) = first.take() else {
                *first = Some(done);
                return None;
            };
            let (at_tried, at_kept) = if *tried_first { (before, done) } else { (done, before) };
            match ratio(&at_tried, &at_kept) {
                Some(r) => {
                    ratios.push(r);
                    *row = 0;
                }
                None => {
                    *unlike += 1;
                    *row += 1;
                }
            }
        }
        let bar = if *tried == self.most { &BACK } else { &AWAY };
        let pairs = ratios.len();
        let wins = ratios.iter().filter(|&&r| r < 1.0).count();
        let lost = pairs - wins > bar.losses || (bar.first && wins == 0 && pairs == 1);
        // Given up after [`UNLIKE`] pairs running that could not be
        // compared, or twice the bar's pairs in all.
        let given_up = *row >= UNLIKE || pairs + *unlike >= 2 * bar.pairs;
        if !lost && pairs < bar.pairs && !given_up {
            *tried_first = flip(&mut self.order);
            return None;
        }
        let (tried, kept, unlike) = (*tried, self.kept, *unlike);
        let median = median(ratios);
        if pairs != 0 {
            self.retry_ms = RETRY_MS;
        }
        let wait = if !lost && pairs < bar.pairs {
            // Neither way is counted as tried. With nothing to compare at
            // all (menus, a map screen) the next comes later each time, so
            // the tried count is not in force a third of the time for as
            // long as the scene lasts.
            let wait = self.retry_ms;
            if pairs == 0 {
                self.retry_ms = (self.retry_ms * 2).min(RETRY_MOST_MS);
            }
            wait
        } else if !lost && median < bar.below {
            self.down = tried < kept;
            self.kept = tried;
            self.down_kept = 0;
            self.up_kept = 0;
            self.hold_ms = HOLD_FIRST_MS;
            AGAIN_MS
        } else if lost && pairs >= AHEAD.min(bar.pairs) && median < bar.below {
            // Lost while ahead (a count 10% better loses two pairs of
            // fourteen in half its trials): the same count again soon,
            // not after every other count has had its turn.
            HOLD_FIRST_MS
        } else {
            if tried < kept {
                self.down_kept += 1;
            } else {
                self.up_kept += 1;
            }
            self.down = tried > kept;
            let wait = self.hold_ms;
            self.hold_ms = (self.hold_ms * 2).min(HOLD_MOST_MS);
            wait
        };
        self.phase = Phase::Holding { until: now + wait * 1_000 };
        Some(Verdict { kept, tried, now: self.kept, pairs, wins, unlike, ratio: median })
    }
}
/// The tried window's score over the kept one's, if both say something and
/// are of a like load.
fn ratio(tried: &Window, kept: &Window) -> Option<f64> {
    let (a, b) = (tried.score()?, kept.score()?);
    let (da, db) = (tried.draws(), kept.draws());
    ((da - db).abs() <= LIKE_DRAWS * da.max(db)).then_some(a / b)
}

/// The median (1 of none); sorts.
fn median(ratios: &mut [f64]) -> f64 {
    ratios.sort_by(f64::total_cmp);
    match ratios.len() {
        0 => 1.0,
        n if n % 2 == 1 => ratios[n / 2],
        n => (ratios[n / 2 - 1] + ratios[n / 2]) / 2.0,
    }
}

/// Seats granted now. `usize::MAX` until the first frame and whenever the
/// switch is off: every comparison with it then reads as "as before".
static SEATS: AtomicUsize = AtomicUsize::new(usize::MAX);

/// Since the last line: chunks queued for a translator while seats were
/// short, chunks the title's thread translated for want of a seat, and
/// lists it took back.
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
pub(super) const QUEUED: usize = 0;
pub(super) const INLINE: usize = 1;
pub(super) const TAKEN_BACK: usize = 2;

#[inline]
pub(super) fn count(which: usize) {
    COUNTS[which].fetch_add(1, Relaxed);
}

/// Whether the switch is on (`LARP_THIN_ELASTIC=1`, Windows replay builds
/// with lists a submission waits for marked early, and not with
/// `LARP_DEFER_LISTS=auto`, which chooses for itself).
#[inline]
pub(super) fn enabled() -> bool {
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            std::env::var_os("LARP_THIN_ELASTIC").is_some_and(|v| v == "1")
                && !super::AUTO.get().copied().unwrap_or(false)
                // The seats bound only work nobody waits for, and that is
                // known to a translator only while submissions are counted.
                && super::early_priority()
                && !crate::host::on_wine()
        })
    }
    #[cfg(not(all(windows, feature = "replay", not(feature = "diagnostics"))))]
    {
        false
    }
}

/// `LARP_THIN_ELASTIC_SEATS=N`: for a measurement, the seats held at `N`
/// and nothing tried. Unset for ordinary runs.
fn pinned() -> Option<usize> {
    static PINNED: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *PINNED.get_or_init(|| std::env::var("LARP_THIN_ELASTIC_SEATS").ok().and_then(|v| v.trim().parse().ok()))
}

/// The seats granted now (`usize::MAX`: every one, nothing changes).
#[inline]
pub(super) fn seats() -> usize {
    SEATS.load(Relaxed)
}

/// The seats, if fewer than the translators are granted: only then does
/// the title's thread translate chunks or take lists back. `threads` is
/// asked only then.
#[inline]
pub(super) fn short(threads: impl FnOnce() -> usize) -> Option<usize> {
    let seats = SEATS.load(Relaxed);
    (seats != usize::MAX && seats < threads()).then_some(seats)
}

struct Clock {
    governor: Governor,
    start: std::time::Instant,
    /// With the seats held for a measurement: when the counts were last
    /// logged, µs from `start`.
    told: u64,
}

/// With the seats held for a measurement: how often the counts are logged.
const TELL_MS: u64 = 10_000;

static CLOCK: std::sync::Mutex<Option<Clock>> = std::sync::Mutex::new(None);

/// A frame the title presented at `now`, with `threads` translators and
/// `drawn` draws counted so far. `bulk`: pipelines are being built in bulk
/// (the menu hold, the render phases), when no frame says anything about
/// the world.
pub(super) fn frame(now: std::time::Instant, threads: usize, drawn: u64, bulk: bool) {
    if !enabled() {
        return;
    }
    let Ok(mut clock) = CLOCK.try_lock() else { return };
    let clock = clock.get_or_insert_with(|| {
        tracing::info!(
            threads,
            window_ms = WINDOW_MS,
            pairs = AWAY.pairs,
            pairs_back = BACK.pairs,
            margin = MARGIN,
            pinned = ?pinned(),
            "deferred lists: the number of translators that hold lists nobody waits for is tried against the frames (LARP_THIN_ELASTIC)"
        );
        Clock { governor: Governor::new(threads, 0), start: now, told: 0 }
    });
    let at = now.saturating_duration_since(clock.start).as_micros() as u64;
    if let Some(held) = pinned() {
        SEATS.store(held.min(threads), Relaxed);
        if at.saturating_sub(clock.told) >= TELL_MS * 1_000 {
            clock.told = at;
            let [queued, inline, taken_back] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
            tracing::info!(
                seats = held.min(threads),
                threads,
                queued_chunks = queued,
                title_thread_chunks = inline,
                taken_back,
                "deferred lists: translator seats held (LARP_THIN_ELASTIC_SEATS)"
            );
        }
        return;
    }
    if bulk {
        // Nothing is tried meanwhile: the count kept stands.
        clock.governor.gap();
        SEATS.store(clock.governor.kept(), Relaxed);
        return;
    }
    let verdict = clock.governor.frame(at, drawn);
    SEATS.store(clock.governor.seats(), Relaxed);
    if let Some(v) = verdict {
        let [queued, inline, taken_back] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
        tracing::info!(
            seats = v.now,
            kept = v.kept,
            tried = v.tried,
            threads,
            pairs = v.pairs,
            tried_better_in = v.wins,
            unlike_pairs = v.unlike,
            score_tried_over_kept = format_args!("{:.3}", v.ratio),
            queued_chunks = queued,
            title_thread_chunks = inline,
            taken_back,
            "deferred lists: translator seats after a trial (LARP_THIN_ELASTIC)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Presents frames of `machine` (the frame time in ms and draws of
    /// frame `i` at `seats`) for `secs` seconds from `at` (µs), returning
    /// the verdicts and the seats each frame ran at.
    fn play(
        g: &mut Governor,
        at: &mut u64,
        drawn: &mut u64,
        secs: f64,
        machine: impl Fn(usize, u64) -> (f64, u64),
    ) -> (Vec<Verdict>, Vec<usize>) {
        let end = *at + (secs * 1e6) as u64;
        let (mut verdicts, mut ran, mut i) = (Vec::new(), Vec::new(), 0);
        while *at < end {
            let seats = g.seats();
            let (ms, draws) = machine(seats, i);
            *at += (ms * 1_000.0) as u64;
            *drawn += draws;
            ran.push(seats);
            verdicts.extend(g.frame(*at, *drawn));
            i += 1;
        }
        (verdicts, ran)
    }

    /// Full, as the six-core machine was: with more than two translators the
    /// frames come long and short in turn.
    fn full(seats: usize, i: u64) -> (f64, u64) {
        if seats > 2 { (if i % 2 == 0 { 34.0 } else { 62.0 }, 9_000) } else { (46.0 + (i % 2) as f64, 9_000) }
    }

    /// Roomy, as the desktop was: every translator fewer costs frame time.
    fn roomy(seats: usize, _: u64) -> (f64, u64) {
        (20.0 + (8 - seats.min(8)) as f64 * 0.4, 7_000)
    }

    fn menu(_: usize, _: u64) -> (f64, u64) {
        (16.0, 11)
    }

    #[test]
    fn every_seat_until_the_first_trial() {
        let mut g = Governor::new(6, 0);
        let (mut at, mut drawn) = (0, 0);
        let (verdicts, ran) = play(&mut g, &mut at, &mut drawn, 4.9, full);
        assert!(verdicts.is_empty());
        assert!(ran.iter().all(|&s| s == 6));
    }

    #[test]
    fn on_the_full_machine_the_seats_halve_until_fewer_gains_nothing() {
        let mut g = Governor::new(6, 0);
        let (mut at, mut drawn) = (0, 0);
        let (verdicts, _) = play(&mut g, &mut at, &mut drawn, 240.0, full);
        // Three still come long and short: six is kept, and the next trial
        // that way looks further down. Two wins every pair. One is no
        // better than two, and nothing above is.
        assert_eq!((verdicts[0].kept, verdicts[0].tried, verdicts[0].now), (6, 3, 6));
        assert_eq!((verdicts[1].kept, verdicts[1].tried, verdicts[1].now), (6, 2, 2));
        assert!(verdicts[1].ratio < 0.9 && verdicts[1].wins == AWAY.pairs, "{:?}", verdicts[1]);
        assert_eq!((verdicts[2].kept, verdicts[2].tried, verdicts[2].now), (2, 1, 2));
        assert!(verdicts[2..].iter().all(|v| v.now == 2), "{verdicts:?}");
        assert!(verdicts[2..].iter().any(|v| v.tried == 6), "{verdicts:?}");
        assert_eq!(g.kept, 2);
    }

    #[test]
    fn trials_that_keep_the_count_look_one_step_further_each_time_and_round_again() {
        let mut g = Governor::new(8, 0);
        let (mut at, mut drawn) = (0, 0);
        let (verdicts, _) = play(&mut g, &mut at, &mut drawn, 300.0, roomy);
        let tried: Vec<usize> = verdicts.iter().map(|v| v.tried).collect();
        assert_eq!(tried[..6], [4, 2, 1, 0, 7, 4]);
        let others = |g: &mut Governor, down: bool, n: usize| -> Vec<usize> {
            g.down = down;
            (0..n)
                .map(|i| {
                    (g.down_kept, g.up_kept) = (i, i);
                    g.other().unwrap()
                })
                .collect()
        };
        let mut g = Governor::new(6, 0);
        assert_eq!(others(&mut g, true, 6), [3, 2, 1, 0, 5, 3]);
        g.kept = 4;
        assert_eq!(others(&mut g, true, 5), [2, 1, 0, 3, 2]);
        assert_eq!(others(&mut g, false, 5), [6, 5, 6, 5, 6]);
        g.kept = 3;
        assert_eq!(others(&mut g, true, 4), [2, 1, 0, 2]);
        g.kept = 1;
        assert_eq!(others(&mut g, true, 2), [0, 0]);
        assert_eq!(others(&mut g, false, 4), [6, 2, 6, 4]);
        g.kept = 0;
        assert_eq!(others(&mut g, true, 4), [6, 1, 6, 3], "from none there is only up");
        let mut g = Governor::new(1, 0);
        assert_eq!(others(&mut g, false, 2), [0, 0], "from all there is only down");
    }

    #[test]
    fn the_best_count_is_found_wherever_it_lies() {
        for most in 1..=8usize {
            for best in 0..=most {
                let mut g = Governor::new(most, 0);
                let (mut at, mut drawn) = (0, 0);
                play(&mut g, &mut at, &mut drawn, 1_200.0, |seats, _| (20.0 + 3.0 * seats.abs_diff(best) as f64, 7_000));
                assert_eq!(g.kept, best, "of {most}");
            }
        }
    }

    #[test]
    fn on_the_roomy_machine_a_trial_ends_with_its_first_pair_and_trials_grow_rare() {
        let mut g = Governor::new(8, 0);
        let (mut at, mut drawn) = (0, 0);
        let (verdicts, ran) = play(&mut g, &mut at, &mut drawn, 300.0, roomy);
        assert!(verdicts.iter().all(|v| v.kept == 8 && v.tried < 8 && v.now == 8 && v.pairs == 1 && v.wins == 0), "{verdicts:?}");
        // 5 s, then 10, 20, 40 and 60 s between trials of 2 s.
        assert_eq!(verdicts.len(), 7);
        let below = ran.iter().filter(|&&s| s != 8).count() as f64 / ran.len() as f64;
        assert!(below < 0.03, "{below}");
        assert_eq!(g.kept, 8);
    }

    #[test]
    fn a_step_away_from_every_seat_that_was_wrong_is_undone_on_the_lower_bar() {
        let mut g = Governor::new(8, 0);
        g.kept = 4;
        let (mut at, mut drawn) = (0, 0);
        let (verdicts, _) = play(&mut g, &mut at, &mut drawn, 60.0, roomy);
        let back = verdicts.iter().find(|v| v.tried == 8).expect("every seat tried within a minute");
        assert_eq!((back.kept, back.now, back.pairs, back.wins), (4, 8, BACK.pairs, BACK.pairs));
        // Every seat is 7% better here.
        assert!(back.ratio > 0.9 && back.ratio < 0.95, "{back:?}");
        assert_eq!(g.kept, 8);
    }

    /// The first trial of eight translators on `machine`: its verdict, the
    /// seats frame by frame, the seconds at four seats and in all.
    fn first_trial(machine: impl Fn(usize, u64) -> (f64, u64)) -> (Verdict, Vec<usize>, f64, f64) {
        let mut g = Governor::new(8, 0);
        let (mut at, mut drawn) = (0, 0);
        play(&mut g, &mut at, &mut drawn, 5.0, &machine);
        let from = at;
        let (mut ran, mut at_four) = (Vec::new(), 0.0);
        loop {
            let seats = g.seats();
            let (ms, draws) = machine(seats, 0);
            at += (ms * 1_000.0) as u64;
            drawn += draws;
            ran.push(seats);
            if seats == 4 {
                at_four += ms / 1_000.0;
            }
            if let Some(v) = g.frame(at, drawn) {
                return (v, ran, at_four, (at - from) as f64 / 1e6);
            }
        }
    }

    #[test]
    fn a_trial_runs_each_pair_at_both_counts_in_an_order_that_is_not_a_pattern() {
        fn gain(seats: usize, _: u64) -> (f64, u64) {
            (20.0 + seats as f64, 7_000)
        }
        let (v, mut ran, at_four, secs) = first_trial(gain);
        assert_eq!((v.tried, v.now, v.pairs, v.wins), (4, 4, AWAY.pairs, AWAY.pairs));
        // Half of the windows at the tried count.
        assert!((secs - 2.0 * AWAY.pairs as f64).abs() < 1.0, "{secs}");
        assert!((at_four - AWAY.pairs as f64).abs() < 0.5, "{at_four}");
        // Taken in turn there would be a run a window; tried, kept, kept,
        // tried gives a run a pair and one.
        ran.dedup();
        assert!(ran.len() < 2 * AWAY.pairs && ran.len() != AWAY.pairs + 1, "{ran:?}");
        let mut order = 1;
        let firsts: Vec<bool> = (0..64).map(|_| flip(&mut order)).collect();
        let tried_first = firsts.iter().filter(|&&f| f).count();
        assert!((20..=44).contains(&tried_first), "{firsts:?}");
        for period in 1..=8 {
            assert!(firsts.iter().zip(&firsts[period..]).any(|(a, b)| a != b), "period {period}");
        }
    }

    #[test]
    fn a_gain_too_small_to_matter_moves_nothing() {
        fn gain(seats: usize, _: u64) -> (f64, u64) {
            (20.0 + seats as f64 * 0.02, 7_000)
        }
        let (v, ..) = first_trial(gain);
        assert_eq!((v.tried, v.now, v.wins), (4, 8, AWAY.pairs));
        assert!(v.ratio > 1.0 - MARGIN && v.ratio < 1.0);
    }

    #[test]
    fn one_pair_may_be_lost_but_not_the_first() {
        // Fewer is better (24 ms a frame at four seats, 42 frames a window),
        // but something else takes a quarter of a second in the windows at
        // four seats that hold its frames numbered `hitches`.
        let trial = |hitches: &'static [u32]| {
            let at_four = std::cell::Cell::new(0);
            first_trial(|seats, _| {
                let ms = 20.0 + seats as f64;
                if seats != 4 {
                    return (ms, 7_000);
                }
                at_four.set(at_four.get() + 1);
                (if hitches.contains(&at_four.get()) { ms + 250.0 } else { ms }, 7_000)
            })
            .0
        };
        // In its first window: the trial is over.
        let v = trial(&[20]);
        assert_eq!((v.now, v.pairs, v.wins), (8, 1, 0), "{v:?}");
        // In its sixth: one pair lost of fourteen, and four seats kept.
        let v = trial(&[230]);
        assert_eq!((v.now, v.pairs, v.wins), (4, AWAY.pairs, AWAY.pairs - 1), "{v:?}");
        // In its sixth and its tenth: over at the second.
        let v = trial(&[230, 430]);
        assert_eq!((v.now, v.wins), (8, v.pairs - 2), "{v:?}");
        assert!(v.pairs < AWAY.pairs, "{v:?}");
    }

    #[test]
    fn returning_to_every_seat_may_lose_one_pair_and_that_the_first() {
        // Every seat is 7% better, but something else takes a quarter of a
        // second in the windows at eight seats (50 frames each) that hold
        // its frames numbered `hitches`.
        let back = |hitches: &'static [u32]| {
            let at_eight = std::cell::Cell::new(0);
            let mut g = Governor::new(8, 0);
            g.kept = 4;
            let (mut at, mut drawn) = (0, 0);
            let (verdicts, _) = play(&mut g, &mut at, &mut drawn, 60.0, |seats, i| {
                let (ms, draws) = roomy(seats, i);
                if seats != 8 {
                    return (ms, draws);
                }
                at_eight.set(at_eight.get() + 1);
                (if hitches.contains(&at_eight.get()) { ms + 250.0 } else { ms }, draws)
            });
            *verdicts.iter().find(|v| v.tried == 8).expect("every seat tried within a minute")
        };
        let v = back(&[25]);
        assert_eq!((v.kept, v.now, v.pairs, v.wins), (4, 8, BACK.pairs, BACK.pairs - 1), "{v:?}");
        // In its first window and its third: over at the second.
        let v = back(&[25, 125]);
        assert_eq!((v.kept, v.now, v.wins), (4, 4, v.pairs - 2), "{v:?}");
        assert!(v.pairs < BACK.pairs, "{v:?}");
    }

    #[test]
    fn a_trial_lost_while_ahead_is_run_again_before_another_count_has_its_turn() {
        // As above: four seats lose their sixth and tenth pairs, and nothing
        // after that.
        let at_four = std::cell::Cell::new(0);
        let mut g = Governor::new(8, 0);
        let (mut at, mut drawn) = (0, 0);
        let (verdicts, _) = play(&mut g, &mut at, &mut drawn, 70.0, |seats, _| {
            let ms = 20.0 + seats as f64;
            if seats != 4 {
                return (ms, 7_000);
            }
            at_four.set(at_four.get() + 1);
            (if [230, 430].contains(&at_four.get()) { ms + 250.0 } else { ms }, 7_000)
        });
        let trials: Vec<_> = verdicts.iter().map(|v| (v.tried, v.now)).collect();
        assert_eq!(trials[..2], [(4, 8), (4, 4)], "{verdicts:?}");
        // A count that is simply worse has had its turn.
        let mut g = Governor::new(8, 0);
        let (mut at, mut drawn) = (0, 0);
        let (verdicts, _) = play(&mut g, &mut at, &mut drawn, 30.0, roomy);
        let trials: Vec<_> = verdicts.iter().map(|v| v.tried).collect();
        assert_eq!(trials[..2], [4, 2]);
    }

    #[test]
    fn a_title_that_keeps_stalling_does_not_hold_a_trial_open() {
        let mut g = Governor::new(8, 0);
        let (mut at, mut drawn) = (0, 0);
        play(&mut g, &mut at, &mut drawn, 5.5, roomy);
        // A frame every 1.2 s for a minute.
        let (verdicts, ran) = play(&mut g, &mut at, &mut drawn, 60.0, |_, _| (1_200.0, 7_000));
        assert!(!verdicts.is_empty());
        assert!(verdicts.iter().all(|v| v.pairs == 0 && v.now == 8 && v.unlike == UNLIKE), "{verdicts:?}");
        let below = ran.iter().filter(|&&s| s != 8).count();
        assert!(below * 2 <= ran.len(), "{ran:?}");
    }

    #[test]
    fn a_view_that_changes_now_and_then_does_not_end_a_trial_that_is_winning() {
        // Fewer is better; one pair in three falls across a change of view
        // and cannot be compared.
        let mut g = Governor::new(8, 0);
        let (mut at, mut drawn) = (0, 0);
        let (verdicts, _) = play(&mut g, &mut at, &mut drawn, 60.0, |seats, i| {
            // 24 and 28 ms a frame: about 77 frames a pair.
            (20.0 + seats as f64, if (i / 77) % 6 == 1 { 3_000 } else { 7_000 })
        });
        let v = verdicts[0];
        assert_eq!((v.tried, v.now, v.pairs), (4, 4, AWAY.pairs), "{v:?}");
        assert!(v.unlike >= 3, "{v:?}");
    }

    #[test]
    fn menus_move_nothing_and_trials_there_come_later_each_time() {
        let mut g = Governor::new(6, 0);
        let (mut at, mut drawn) = (0, 0);
        let (verdicts, _) = play(&mut g, &mut at, &mut drawn, 120.0, menu);
        assert!(verdicts.iter().all(|v| v.pairs == 0 && v.now == 6 && v.tried == 3));
        // Trials of 10 s after 5 s, then 5, 10, 20 and 20 s: the wait
        // before a trial of a count is not grown and no count used up.
        assert_eq!(verdicts.len(), 5);
        // The world begins: a whole trial within a minute, of three still.
        let (verdicts, _) = play(&mut g, &mut at, &mut drawn, 60.0, full);
        let first = verdicts.iter().find(|v| v.pairs != 0).expect("a trial in the world within a minute");
        assert_eq!(first.tried, 3);
        assert_eq!(g.retry_ms, RETRY_MS);
    }

    #[test]
    fn windows_of_unlike_load_are_not_compared() {
        // The camera turns to a heavier view exactly with the kept windows.
        fn turning(seats: usize, _: u64) -> (f64, u64) {
            if seats == 4 { (20.0, 5_000) } else { (30.0, 9_000) }
        }
        let mut g = Governor::new(8, 0);
        let (mut at, mut drawn) = (0, 0);
        let (verdicts, _) = play(&mut g, &mut at, &mut drawn, 16.0, turning);
        assert_eq!(verdicts[0].pairs, 0);
        assert_eq!(verdicts[0].now, 8, "a lighter view is not a faster count");
    }

    #[test]
    fn when_more_translators_become_worth_having_the_seats_return() {
        let mut g = Governor::new(6, 0);
        let (mut at, mut drawn) = (0, 0);
        play(&mut g, &mut at, &mut drawn, 240.0, full);
        assert_eq!(g.kept, 2);
        // Elsewhere in the world the machine has room again.
        fn open(seats: usize, _: u64) -> (f64, u64) {
            (30.0 - seats.min(6) as f64 * 1.5, 6_000)
        }
        let (verdicts, _) = play(&mut g, &mut at, &mut drawn, 300.0, open);
        assert!(verdicts.iter().any(|v| v.tried > v.kept && v.now == v.tried));
        assert_eq!(g.kept, 6);
    }

    #[test]
    fn a_gap_in_the_frames_is_not_a_long_frame() {
        for told in [true, false] {
            let mut g = Governor::new(8, 0);
            let (mut at, mut drawn) = (0, 0);
            play(&mut g, &mut at, &mut drawn, 5.5, roomy);
            // A loading screen in the middle of a trial, told of (pipelines
            // built in bulk) or not (the title held without a frame).
            if told {
                g.gap();
            }
            at += 30_000_000;
            let (verdicts, _) = play(&mut g, &mut at, &mut drawn, 12.0, roomy);
            assert_eq!(verdicts[0].now, 8);
            assert!(verdicts[0].ratio > 1.0 && verdicts[0].ratio < 1.2, "{}", verdicts[0].ratio);
        }
    }

    #[test]
    fn a_load_that_wanders_by_itself_moves_the_seats_in_under_one_trial_in_a_hundred() {
        // Frame times swing a quarter with the view, whatever the seats: one
        // swing as long as a window, one as long as two pairs, one short.
        fn wandering(_: usize, i: u64) -> (f64, u64) {
            let t = i as f64;
            let ms = 20.0 + 2.5 * (t * 0.11).sin() + 1.5 * (t * 0.031).sin() + 1.0 * (t * 0.37).cos();
            (ms, 7_000 + (600.0 * (t * 0.05).sin()) as u64)
        }
        let (mut trials, mut moved) = (0, 0);
        for order in 1..=20u64 {
            let most = if order % 2 == 0 { 6 } else { 8 };
            let mut g = Governor::new(most, 0);
            g.order = order.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let (mut at, mut drawn) = (0, 0);
            let (verdicts, _) = play(&mut g, &mut at, &mut drawn, 1_800.0, wandering);
            trials += verdicts.len();
            // Away from every seat; back to it is no move to count.
            moved += verdicts.iter().filter(|v| v.now != v.kept && v.now != most).count();
        }
        assert!(trials >= 500, "{trials}");
        assert!(moved * 100 < trials, "{moved} of {trials}");
    }

    #[test]
    fn no_translators_nothing_to_try() {
        let mut g = Governor::new(0, 0);
        let (mut at, mut drawn) = (0, 0);
        let (verdicts, ran) = play(&mut g, &mut at, &mut drawn, 30.0, full);
        assert!(verdicts.is_empty());
        assert!(ran.iter().all(|&s| s == 0));
    }
}

