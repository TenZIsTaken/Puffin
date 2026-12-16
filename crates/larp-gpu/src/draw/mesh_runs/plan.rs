//! Only private, contiguous rows are assembled. No GPU references or
//! unredacted root values leave the translating thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pair(pub [u8; 16], pub [u8; 16]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Cut {
    Chunk,
    Barrier,
    Query,
    Fixed,
    Indirect,
    Other,
    Unsupported,
    Abandoned,
    Missing,
    NoBatch,
    Unresolved,
    Preparation,
    Identity,
    Hazard,
    Extent,
    View,
    Constants,
    Table,
    Layout,
}

pub(super) const REASONS: usize = Cut::Layout as usize + 1;

#[derive(Default)]
pub(super) struct Totals {
    pub calls: u64,
    pub accepted: u64,
    pub other_ops: u64,
    pub indirect_ops: u64,
    pub indirect: super::indirect::Counts,
    pub groups: u64,
    pub discarded: [u64; REASONS],
    pub ended: [u64; REASONS],
    pub families: Vec<(Pair, Profile)>,
}

#[derive(Default)]
pub(super) struct Profile {
    pub rows: u64,
    pub groups: u64,
    pub attempts: u64,
    pub setters: u64,
    pub changed: u64,
    pub packets: [u64; 3],
    pub words: u64,
    pub singles: u64,
    pub runs: [u64; 10],
    pub weighted: [u64; 10],
    pub tails: [[u64; 4]; 10],
    pub longest: u64,
}

impl Totals {
    pub fn profile(&mut self, pair: Pair) -> &mut Profile {
        let i = self
            .families
            .iter()
            .position(|p| p.0 == pair)
            .unwrap_or_else(|| {
                self.families.push((pair, Profile::default()));
                self.families.len() - 1
            });
        &mut self.families[i].1
    }

    pub fn merge(&mut self, part: &Self) {
        self.calls += part.calls;
        self.accepted += part.accepted;
        self.other_ops += part.other_ops;
        self.indirect_ops += part.indirect_ops;
        self.indirect.merge(&part.indirect);
        self.groups += part.groups;
        for i in 0..REASONS {
            self.discarded[i] += part.discarded[i];
            self.ended[i] += part.ended[i];
        }
        for &(pair, ref s) in &part.families {
            let d = self.profile(pair);
            d.rows += s.rows;
            d.groups += s.groups;
            d.attempts += s.attempts;
            d.setters += s.setters;
            d.changed += s.changed;
            d.singles += s.singles;
            d.words += s.words;
            d.longest = d.longest.max(s.longest);
            for i in 0..3 {
                d.packets[i] += s.packets[i];
            }
            for i in 0..10 {
                d.runs[i] += s.runs[i];
                d.weighted[i] += s.weighted[i];
                for k in 0..4 {
                    d.tails[i][k] += s.tails[i][k];
                }
            }
        }
    }
}

pub(super) struct Run {
    width: usize,
    capacity: usize,
    next: usize,
    rows: u64,
    words: [u32; 64],
}

impl Run {
    pub fn new(width: usize, capacity: usize) -> Option<Self> {
        ((2..=4).contains(&capacity) && (8..=64 / capacity).contains(&width) && width % 4 == 0)
            .then_some(Self {
                width,
                capacity,
                next: 0,
                rows: 0,
                words: [0; 64],
            })
    }

    pub fn push(&mut self, row: &[u32], stats: &mut Profile) {
        let at = self.next * self.width;
        self.words[at..at + self.width].copy_from_slice(row);
        self.rows += 1;
        self.next += 1;
        if self.next == self.capacity {
            self.flush(stats);
        }
    }

    fn flush(&mut self, stats: &mut Profile) {
        if self.next == 1 {
            stats.singles += 1;
        } else if self.next >= 2 {
            stats.packets[self.next - 2] += 1;
            stats.words += (self.capacity * self.width) as u64;
            // Unused rows are never read. Initialize them nonetheless
            // for deterministic publication of the full root parameter.
            self.words[self.next * self.width..self.capacity * self.width].fill(0);
        }
        self.next = 0;
    }

    pub fn close(mut self, stats: &mut Profile) {
        self.flush(stats);
        let bin = match self.rows {
            0 => return,
            1..=4 => self.rows as usize - 1,
            5..=7 => 4,
            8..=15 => 5,
            16..=31 => 6,
            32..=63 => 7,
            64..=127 => 8,
            _ => 9,
        };
        stats.runs[bin] += 1;
        stats.weighted[bin] += self.rows;
        stats.tails[bin][(self.rows % self.capacity as u64) as usize] += 1;
        stats.longest = stats.longest.max(self.rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_truncated_rows_or_carry_over_across_tail_or_boundary() {
        for k in 2..=4 {
            for width in 0..=68 {
                let shape = (8..=32).contains(&width) && width % 4 == 0 && width * k <= 64;
                assert_eq!(Run::new(width, k).is_some(), shape);
                if !shape {
                    continue;
                }
                for count in 1..=137 {
                    let mut stats = Profile::default();
                    let mut run = Run::new(width, k).unwrap();
                    for row in 0..count {
                        run.push(&[row as u32 + 1; 64][..width], &mut stats);
                        let used = row % k + 1;
                        for (i, actual) in run.words[..used * width].chunks_exact(width).enumerate()
                        {
                            assert_eq!(actual, &[((row / k) * k + i + 1) as u32; 64][..width]);
                        }
                    }
                    run.flush(&mut stats);
                    if count % k >= 2 {
                        assert!(
                            run.words[width * (count % k)..width * k]
                                .iter()
                                .all(|&x| x == 0)
                        );
                    }
                    run.close(&mut stats);
                    assert_eq!(stats.singles, u64::from(count % k == 1));
                    let dispatches = stats.packets.iter().sum::<u64>();
                    assert_eq!(dispatches + stats.singles, count.div_ceil(k) as u64);
                    assert_eq!(stats.words, dispatches * (k * width) as u64);
                    let rows: u64 = stats
                        .packets
                        .iter()
                        .enumerate()
                        .map(|(i, n)| n * (i + 2) as u64)
                        .sum();
                    assert_eq!(rows + stats.singles, count as u64);
                    assert_eq!(stats.weighted.iter().sum::<u64>(), count as u64);
                    assert_eq!(stats.runs.iter().sum::<u64>(), 1);
                }
            }
        }
        for k in [0, 1, 5, usize::MAX] {
            assert!(Run::new(8, k).is_none());
        }
    }

    #[test]
    fn chunk_merge_preserves_families_and_separate_runs() {
        let mut total = Totals::default();
        let mut part = Totals::default();
        for key in [2, 3, 2] {
            let profile = part.profile(Pair([1; 16], [key; 16]));
            let mut run = Run::new(8, 4).unwrap();
            for _ in 0..key {
                run.push(&[0; 8], profile);
            }
            run.close(profile);
        }
        total.merge(&part);
        total.merge(&part);
        assert_eq!(total.families.len(), 2);
        assert_eq!(total.families[0].1.packets, [4, 0, 0]);
        assert_eq!(total.families[1].1.packets, [0, 2, 0]);
        assert_eq!(total.families[0].1.longest, 2);
        assert_eq!(total.families[0].1.tails[1], [0, 0, 4, 0]);
        assert_eq!(total.families[1].1.tails[2], [0, 0, 0, 2]);
    }
}
