//! Match costs to the full present interval window. The caption samples
//! just one second, and hitch lines only cover the slowest frames.

use super::{
    HITCH_GPU_WAIT, HITCH_PREP, HITCH_PRESENT, HITCH_PSO_WAIT, HITCH_SLOTS, HITCH_THIN_INLINE,
    HITCH_THIN_SLEEP, HITCH_THIN_WAIT,
};

#[derive(Default)]
pub(super) struct Window {
    draws: u64,
    pub(super) dropped: u64,
    pub(super) indirect: u64,
    us: [u64; HITCH_SLOTS],
}

/// The meter already sorted these microsecond intervals for percentiles.
/// Compare to one and two 30 Hz periods without rounding to milliseconds.
fn missed(sorted: &[u32]) -> [usize; 4] {
    [1_000_000 / 30, 40_000, 50_000, 2_000_000 / 30]
        .map(|limit| sorted.len() - sorted.partition_point(|&dt| dt <= limit))
}

impl Window {
    pub(super) fn record(&mut self, draws: u64, samples: [u64; HITCH_SLOTS]) {
        self.draws += draws;
        for (total, sample) in self.us.iter_mut().zip(samples) {
            *total += sample;
        }
    }

    pub(super) fn report(&self, sorted: &[u32]) {
        let [over_30hz, over_40ms, over_50ms, over_2ticks] = missed(sorted);
        // Cumulative timers can overlap. Keep their original units and
        // let the reader weight each full reporting interval by its size.
        tracing::info!(
            frames = sorted.len(),
            draws = self.draws,
            dropped = self.dropped,
            over_30hz, over_40ms, over_50ms, over_2ticks,
            prep_us = self.us[HITCH_PREP],
            present_us = self.us[HITCH_PRESENT],
            thin_wait_us = self.us[HITCH_THIN_WAIT],
            thin_inline_us = self.us[HITCH_THIN_INLINE],
            thin_sleep_us = self.us[HITCH_THIN_SLEEP],
            pso_wait_us = self.us[HITCH_PSO_WAIT],
            gpu_wait_us = self.us[HITCH_GPU_WAIT],
            "frame budget"
        );
    }
}

#[test]
fn counts_strictly_over_budget() {
    assert_eq!(missed(&[]), [0; 4]);
    let times = [33_333, 33_334, 40_000, 40_001, 50_000, 50_001, 66_666, 66_667, u32::MAX];
    assert_eq!(missed(&times), [8, 6, 4, 2]);
}

#[test]
fn windows_keep_wait_components_separate() {
    let mut costs = Window::default();
    let mut samples = [0; HITCH_SLOTS];
    samples[HITCH_THIN_INLINE] = 3;
    samples[HITCH_THIN_WAIT] = 5;
    costs.record(1100, samples);
    costs.record(1200, samples);
    let done = std::mem::take(&mut costs);
    assert_eq!(done.draws, 2300);
    assert_eq!(done.us[HITCH_THIN_WAIT], 10);
    assert_eq!(done.us[HITCH_THIN_INLINE], 6);
    assert_eq!(costs.us, [0; HITCH_SLOTS]);
    assert_eq!(costs.draws, 0);
}
