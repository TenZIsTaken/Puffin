//! For the graphics queue, partition only the unsent part of each gap.
//! Use the CPU counter paired with the queue timestamp at the existing
//! calibration. These durations measure wall-clock overlap only.

use super::{Sending, Sum};
use crate::list::thin_gaps;
use std::cell::Cell;
use std::num::NonZeroU16;
use std::sync::OnceLock;
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

#[derive(Clone, Copy)]
struct Call {
    entered: u64,
    thin_start: u64,
    thin_end: u64,
    immediate: bool,
}

thread_local! {
    // Only top-level ExecuteCommandLists on its caller's thread. Reentry
    // invalidates the outer sample because send ownership is ambiguous.
    static CURRENT: Cell<Option<Call>> = const { Cell::new(None) };
}

fn counter() -> u64 {
    let mut tick = 0;
    // SAFETY: a valid out pointer.
    if unsafe { QueryPerformanceCounter(&mut tick) } == 0 || tick < 0 {
        return 0;
    }
    tick as u64
}

pub(crate) fn begin() {
    if thin_gaps::enabled() {
        thin_gaps::clear();
    }
    let entered = counter();
    CURRENT.set(Some(Call { entered, thin_start: entered, thin_end: entered, immediate: false }));
}

pub(crate) fn thin<R>(f: impl FnOnce() -> R) -> R {
    let thin_start = counter();
    let out = f();
    let thin_end = counter();
    if thin_gaps::enabled() {
        thin_gaps::seal();
    }
    // Read the context after the call. A recursive call may have cleared it.
    CURRENT.set(CURRENT.get().map(|c| Call { thin_start, thin_end, ..c }));
    out
}

pub(crate) fn immediate() {
    CURRENT.set(CURRENT.get().map(|c| Call { immediate: true, ..c }));
}

pub(crate) fn cancel() {
    CURRENT.set(None);
    if thin_gaps::enabled() {
        thin_gaps::clear();
    }
}

pub(super) fn at_send(cpu: u64) -> Option<Ages> {
    let call = CURRENT.get().filter(|c| c.immediate)?;
    static FREQUENCY: OnceLock<u64> = OnceLock::new();
    let hz = *FREQUENCY.get_or_init(|| {
        let mut hz = 0;
        // SAFETY: a valid out pointer.
        if unsafe { QueryPerformanceFrequency(&mut hz) } == 0 || hz <= 0 {
            return 0;
        }
        hz as u64
    });
    Ages::from_call(call, cpu, hz)
}

// Three 16 us ages fit the unused space in Sending, including the Option
// tag. A call longer than the representation permits goes to "other".
const UNITS_PER_SECOND: u128 = 62_500;

#[derive(Clone, Copy)]
pub(super) struct Ages {
    entered_plus_one: NonZeroU16,
    thin_start: u16,
    thin_end: u16,
}

impl Ages {
    fn from_call(call: Call, cpu: u64, cpu_hz: u64) -> Option<Self> {
        if cpu_hz == 0 || call.entered == 0 || call.entered > call.thin_start || call.thin_start > call.thin_end {
            return None;
        }
        let hz = u128::from(cpu_hz);
        let age = |at: u64| -> Option<u16> {
            let scaled = u128::from(cpu.checked_sub(at)?) * UNITS_PER_SECOND;
            u16::try_from((scaled + hz / 2) / hz).ok()
        };
        Some(Self {
            entered_plus_one: NonZeroU16::new(age(call.entered)?.checked_add(1)?)?,
            thin_start: age(call.thin_start)?,
            thin_end: age(call.thin_end)?,
        })
    }

    // Both conversions round to nearest, ties upward. Clip each boundary
    // to the gap before differencing, so the pieces sum exactly in ticks.
    fn split(self, ticks: u64, clock: u64, hz: u64) -> Option<[u64; 4]> {
        if hz == 0 {
            return None;
        }
        let age = |units: u16| -> Option<u64> {
            let scaled = u128::from(units) * u128::from(hz);
            let ticks = u64::try_from((scaled + UNITS_PER_SECOND / 2) / UNITS_PER_SECOND).ok()?;
            (ticks <= clock).then_some(ticks)
        };
        let during = age(self.entered_plus_one.get() - 1)?.min(ticks);
        let thin = age(self.thin_start)?.min(ticks) - age(self.thin_end)?.min(ticks);
        Some([ticks - during, thin, during - thin, 0])
    }
}

#[derive(Default)]
pub(super) struct Totals {
    detail: thin_gaps::Totals,
    ticks: [u64; 4],
    other: u64,
    longest: [u64; 4],
    after: String,
}

impl Totals {
    pub(super) fn add(&mut self, ticks: u64, cut: u64, sent: Sending, hz: u64, after: &str) {
        // A clock later than the first GPU timestamp has been clamped.
        // Keep the original gap but decline to project the CPU phases.
        let parts = sent.ages
            .filter(|_| sent.clock == cut)
            .and_then(|a| a.split(ticks, sent.clock, hz))
            .unwrap_or([0, 0, 0, ticks]);
        for (sum, amount) in self.ticks.iter_mut().zip(parts) {
            *sum += amount;
        }
        self.other += u64::from(parts[3] != 0);
        if parts[1] != 0 && thin_gaps::enabled() {
            self.detail.add(sent.submission, parts[1], hz);
        }
        if ticks > self.longest.iter().sum::<u64>() {
            self.longest = parts;
            self.after.clear();
            self.after.extend(after.chars().take(96));
        }
    }

    pub(super) fn report(&self, unsent: Sum, hz: u64, frames: f64) {
        debug_assert_eq!(self.ticks.iter().sum::<u64>(), unsent.ticks);
        if thin_gaps::enabled() {
            self.detail.report(frames);
        }
        let ms = |ticks: u64| ticks as f64 * 1e3 / hz as f64;
        let [before, thin, rest, other] = self.ticks.map(|t| ms(t) / frames);
        let [max_before, max_thin, max_rest, max_other] = self.longest.map(ms);
        tracing::info!(
            frames = frames as u64,
            gaps = unsent.stretches,
            other_gaps = self.other,
            unsent_ms = format_args!("{:.4}", ms(unsent.ticks) / frames),
            before_execute_ms = format_args!("{before:.4}"),
            thin_ms = format_args!("{thin:.4}"),
            rest_execute_ms = format_args!("{rest:.4}"),
            other_ms = format_args!("{other:.4}"),
            longest_ms = format_args!("{:.4}", ms(unsent.longest)),
            longest_before_ms = format_args!("{max_before:.4}"),
            longest_thin_ms = format_args!("{max_thin:.4}"),
            longest_rest_ms = format_args!("{max_rest:.4}"),
            longest_other_ms = format_args!("{max_other:.4}"),
            longest_after = self.after.as_str(),
            "graphics queue unsent intervals (LARP_CARD_TIMES)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // At 1 MHz QPC, the call started 160 us ago and thin occupied
    // [128 us ago, 48 us ago]. The GPU timestamps here run at 2 MHz.
    fn call() -> Call {
        Call { entered: 840, thin_start: 872, thin_end: 952, immediate: true }
    }

    fn sample() -> Sending {
        Sending {
            submission: 1, clock: 20_000, behind: 0,
            ages: Ages::from_call(call(), 1000, 1_000_000),
        }
    }

    #[test]
    fn clip_before_differencing_and_conserve_every_gpu_tick() {
        let ages = sample().ages.unwrap();
        let parts = |ticks| ages.split(ticks, 20_000, 2_000_000).unwrap();
        assert_eq!(parts(0), [0, 0, 0, 0]);
        assert_eq!(parts(80), [0, 0, 80, 0]);
        assert_eq!(parts(200), [0, 104, 96, 0]);
        assert_eq!(parts(300), [0, 160, 140, 0]);
        assert_eq!(parts(420), [100, 160, 160, 0]);
        for hz in [1, 31_250, 999_983, 2_000_000, 2_500_000_000] {
            for gap in 0..=500 {
                let ticks = ages.split(gap, 10_000_000, hz).unwrap();
                assert_eq!(ticks.iter().sum::<u64>(), gap);
            }
        }
    }

    #[test]
    fn a_half_unit_rounds_up_at_both_clocks_and_no_thin_costs_zero() {
        let call = |entered| Call { entered, thin_start: entered, thin_end: entered, immediate: true };
        let split = |entry| {
            Ages::from_call(call(entry), 100, 1_000_000).unwrap().split(4, 4, 31_250).unwrap()
        };
        assert_eq!(split(93), [4, 0, 0, 0]); // 7 us rounds to 0
        assert_eq!(split(92), [3, 0, 1, 0]); // 8 us to 16 us, then half a GPU tick to 1
        assert_eq!(split(60), [2, 0, 2, 0]); // 40 us to 48 us, then 1.5 ticks to 2
        assert!(Ages::from_call(call(1), 65_535, 62_500).is_some());
        assert!(Ages::from_call(call(1), 65_536, 62_500).is_none());
    }

    #[test]
    fn invalid_clocks_are_never_projected() {
        assert!(Ages::from_call(call(), 1000, 0).is_none());
        assert!(Ages::from_call(call(), 951, 1_000_000).is_none());
        assert!(Ages::from_call(Call { entered: 0, ..call() }, 1000, 1_000_000).is_none());
        assert!(Ages::from_call(Call { thin_start: 800, ..call() }, 1000, 1_000_000).is_none());
        assert!(Ages::from_call(Call { thin_end: 870, ..call() }, 1000, 1_000_000).is_none());
        assert!(Ages::from_call(call(), u64::MAX, 1).is_none());
        let ages = sample().ages.unwrap();
        assert!(ages.split(40, 80, 2_000_000).is_none());
        assert!(ages.split(40, 80, 0).is_none());
    }

    #[test]
    fn count_other_without_changing_the_total_or_the_longest_marker() {
        let mut totals = Totals::default();
        let sent = sample();
        totals.add(420, sent.clock, sent, 2_000_000, "draw");
        totals.add(60, sent.clock, Sending { ages: None, ..sent }, 2_000_000, "helper");
        totals.add(80, sent.clock - 1, sent, 2_000_000, "clamped");
        totals.add(20, sent.clock, sent, 0, "frequency missing");
        assert_eq!(totals.ticks, [100, 160, 160, 160]);
        assert_eq!(totals.other, 3);
        assert_eq!(totals.longest, [100, 160, 160, 0]);
        assert_eq!(totals.after, "draw");
    }

    #[test]
    fn exclude_sent_inside_and_unknown_intervals_from_the_partition() {
        use crate::cardzones::{Span, Spans, between_spans};
        let span = |start, end, sent| Span { start, end, sent, last: "draw".into() };
        let mut spans = Spans {
            reach: 19_580,
            last: "present".into(),
            submission: 5,
            spans: vec![
                span(20_400, 20_500, Sending { submission: 2, ..Sending::default() }),
                span(20_200, 20_300, sample()),
                span(20_050, 20_150, sample()),
            ],
        };
        let gaps = between_spans(crate::queues::GRAPHICS, 2_000_000, &mut spans);
        assert_eq!(gaps.all.ticks, 620);
        assert_eq!(gaps.unknown.ticks, 100);
        assert_eq!(gaps.inside.ticks, 50);
        assert_eq!(gaps.sent.ticks, 50);
        assert_eq!(gaps.unsent.ticks, 420);
        assert_eq!(gaps.phases.ticks, [100, 160, 160, 0]);
        assert_eq!(gaps.phases.after, "present");
        assert!(spans.spans.is_empty());
        assert_eq!(spans.reach, 20_500);
    }

    #[test]
    fn recursion_cancels_the_outer_send_and_does_not_leak_across_threads() {
        CURRENT.set(Some(Call { immediate: false, ..call() }));
        assert!(at_send(1000).is_none());
        immediate();
        assert!(std::thread::spawn(|| CURRENT.get().is_none()).join().unwrap());
        thin(cancel);
        immediate();
        assert!(CURRENT.get().is_none());
        assert!(at_send(1000).is_none());
    }
}
