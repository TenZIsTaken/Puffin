//! A cache of index programs. Concrete addresses and owner identities are
//! used only to bind the current recording. Neither survives in a program.

pub(super) const WIDTH: usize = 32;
pub(super) const MIN: usize = 8;
const SLOTS: usize = 256;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Access {
    pub owner: usize,
    pub from: usize,
    pub to: usize,
    pub write: bool,
}

/// A missing access is a hard boundary, never a hole in a window. Leave
/// short segments and callbacks to the original executor.
pub(super) fn partition(
    len: usize,
    mut access: impl FnMut(usize) -> Option<Access>,
    mut collect: impl FnMut(usize, &[Access]) -> bool,
) {
    let mut scratch = [Access::default(); WIDTH];
    let mut pos = 0;
    while pos + MIN <= len {
        let start = pos;
        let mut n = 0;
        while n < WIDTH && pos < len {
            let step = access(pos);
            pos += 1;
            let Some(a) = step else { break };
            scratch[n] = a;
            n += 1;
        }
        if n >= MIN && !collect(start, &scratch[..n]) {
            break;
        }
    }
}

#[derive(Clone, Copy, Default, Debug)]
struct Role {
    first: u8,
    low: u8,
    high: u8,
}

#[derive(Clone, Copy)]
pub(super) struct Program {
    roles: [Role; WIDTH],
    writes: u32,
    /// Reads that were not folded into earlier ones plus every declaration.
    active: u32,
    /// The first declaration of each exact (owner, range).
    declarations: u32,
    pub len: u8,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Op {
    /// Read the live owner at first, start at low, end at high.
    Read {
        first: usize,
        low: usize,
        high: usize,
    },
    /// Repeated declarations may still have a pending refresh to flush.
    Declare { index: usize, repeat: bool },
}

impl Program {
    fn compile(input: &[Access]) -> Self {
        let mut p = Self {
            roles: [Role::default(); WIDTH],
            writes: 0,
            active: 0,
            declarations: 0,
            len: input.len() as u8,
        };
        let mut read_start = 0;
        for (i, &a) in input.iter().enumerate() {
            let bit = 1 << i;
            let first = if a.write {
                read_start = i + 1;
                p.writes |= bit;
                p.active |= bit;
                let first = input[..i].iter().position(|&b| b == a).unwrap_or(i);
                if first == i {
                    p.declarations |= bit;
                }
                first
            } else {
                // A declaration can flush the entire pending refresh of its
                // owner. Never move even an unrelated read across that point.
                let first = (read_start..i)
                    .find(|&j| input[j].owner == a.owner)
                    .unwrap_or(i);
                if first == i {
                    p.active |= bit;
                } else {
                    let group = &mut p.roles[first];
                    if a.from < input[group.low as usize].from {
                        group.low = i as u8;
                    }
                    if a.to > input[group.high as usize].to {
                        group.high = i as u8;
                    }
                }
                first
            };
            p.roles[i] = Role {
                first: first as u8,
                low: i as u8,
                high: i as u8,
            };
        }
        p
    }

    /// Prove that each removal remains legal against the live owner graph.
    /// New equalities between formerly independent groups merely leave
    /// additional operations in the stream. Never reuse an old address.
    fn accepts(&self, input: &[Access]) -> bool {
        self.len as usize == input.len()
            && input.iter().enumerate().all(|(i, &a)| {
                if a.write != (self.writes & (1 << i) != 0) {
                    return false;
                }
                let first = self.roles[i].first as usize;
                if a.write {
                    return a == input[first];
                }
                let group = self.roles[first];
                a.owner == input[first].owner
                    && input[group.low as usize].from <= a.from
                    && input[group.high as usize].to >= a.to
            })
    }

    pub fn refresh_savings(&self) -> u32 {
        self.len as u32 - self.active.count_ones()
    }

    pub fn write_savings(&self) -> u32 {
        (self.writes ^ self.declarations).count_ones()
    }

    pub fn ops(&self) -> impl Iterator<Item = Op> + '_ {
        bits(self.active).map(|index| {
            let role = self.roles[index];
            if self.writes & (1 << index) != 0 {
                Op::Declare {
                    index,
                    repeat: role.first as usize != index,
                }
            } else {
                Op::Read {
                    first: index,
                    low: role.low as usize,
                    high: role.high as usize,
                }
            }
        })
    }

    pub fn declared(&self) -> impl Iterator<Item = usize> {
        bits(self.declarations)
    }
}

fn bits(mut mask: u32) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if mask == 0 {
            return None;
        }
        let i = mask.trailing_zeros() as usize;
        mask &= mask - 1;
        Some(i)
    })
}

#[derive(Default)]
pub(super) struct Counts {
    pub frame: u64,
    pub hits: u64,
    pub prior_frame: u64,
    pub compiled: u64,
    pub rejected: u64,
    pub cold: u64,
}

#[derive(Clone, Copy)]
struct Cached {
    key: u64,
    frame: u64,
    negatives: u8,
    candidate: Option<Program>,
}

pub(super) struct Cache {
    // Keep the static TLS footprint small even on threads that never
    // submit work. Allocate the bounded table on the first eligible use.
    slots: Vec<Option<Cached>>,
}

impl Cache {
    pub const fn new() -> Self {
        Self { slots: Vec::new() }
    }

    /// Adjacent and alternate owner equalities help distribute the common
    /// all-refresh shapes. The fingerprint is only an index. A collision
    /// must pass the complete live binding check above.
    pub fn bind(&mut self, input: &[Access], counts: &mut Counts) -> Option<Program> {
        if !(MIN..=WIDTH).contains(&input.len()) {
            return None;
        }
        let mut key = input.len() as u64;
        for (i, a) in input.iter().enumerate() {
            if a.owner == 0 || a.from >= a.to {
                return None;
            }
            let kind = u64::from(a.write)
                | (u64::from(i >= 1 && a.owner == input[i - 1].owner) << 1)
                | (u64::from(i >= 2 && a.owner == input[i - 2].owner) << 2)
                | (u64::from(i >= 1 && *a == input[i - 1]) << 3);
            key = key.wrapping_mul(0x100000001b3) ^ kind;
        }
        if self.slots.is_empty() {
            self.slots.resize(SLOTS, None);
        }
        let slot = &mut self.slots[(key ^ (key >> 32)) as usize & (SLOTS - 1)];
        if let Some(old) = slot
            && old.key == key
        {
            match old.candidate {
                Some(p) if p.accepts(input) => {
                    counts.hits += 1;
                    counts.prior_frame += u64::from(old.frame < counts.frame);
                    return Some(p);
                }
                Some(_) => counts.rejected += 1,
                None => {
                    // A negative hit can only forgo work. Occasionally
                    // re-evaluate so changing owner patterns get another try.
                    counts.cold += 1;
                    old.negatives += 1;
                    if old.negatives < 64 {
                        return None;
                    }
                }
            }
        }
        counts.compiled += 1;
        let p = Program::compile(input);
        let useful = (p.refresh_savings() + p.write_savings() != 0).then_some(p);
        *slot = Some(Cached {
            key,
            frame: counts.frame,
            negatives: 0,
            candidate: useful,
        });
        useful
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(owner: usize, from: usize, to: usize) -> Access {
        Access {
            owner,
            from,
            to,
            write: false,
        }
    }

    fn write(owner: usize, from: usize, to: usize) -> Access {
        Access {
            owner,
            from,
            to,
            write: true,
        }
    }

    /// Independent small model of the three consumers. Pending refreshes
    /// preserve first insertion order including Batch::flush_one's swap.
    #[derive(Default, Debug, PartialEq, Eq)]
    struct Model {
        watch: Vec<Access>,
        pending: Vec<Access>,
        flushes: Vec<Access>,
        declarations: Vec<Access>,
        write_visits: Vec<Access>,
        first_writes: Vec<Access>,
    }

    fn add(ranges: &mut Vec<Access>, a: Access) {
        if let Some(old) = ranges.iter_mut().find(|x| x.owner == a.owner) {
            old.from = old.from.min(a.from);
            old.to = old.to.max(a.to);
        } else {
            ranges.push(a);
        }
    }

    impl Model {
        fn seeded() -> Self {
            let mut m = Self::default();
            for owner in [1, 3, 4] {
                m.apply(read(owner, 11, 12), false);
            }
            m
        }

        fn apply(&mut self, a: Access, repeat: bool) {
            if !a.write {
                add(&mut self.watch, a);
                add(&mut self.pending, a);
            } else {
                if let Some(i) = self.pending.iter().position(|x| x.owner == a.owner) {
                    self.flushes.push(self.pending.swap_remove(i));
                }
                self.write_visits.push(a);
                if repeat {
                    assert!(self.first_writes.contains(&a));
                } else if !self.first_writes.contains(&a) {
                    self.first_writes.push(a);
                }
            }
        }

        fn record(&mut self, a: Access) {
            if a.write && !self.declarations.contains(&a) {
                self.declarations.push(a);
            }
        }
    }

    fn equivalent(program: Program, steps: &[Access]) {
        assert!(program.accepts(steps));
        let mut plain = Model::seeded();
        for &a in steps {
            plain.apply(a, false);
            plain.record(a);
        }
        let mut planned = Model::seeded();
        for op in program.ops() {
            match op {
                Op::Read { first, low, high } => {
                    planned.apply(
                        read(steps[first].owner, steps[low].from, steps[high].to),
                        false,
                    );
                }
                Op::Declare { index, repeat } => planned.apply(steps[index], repeat),
            }
        }
        for i in program.declared() {
            planned.record(steps[i]);
        }
        assert_eq!(plain, planned);
    }

    fn list() -> [Access; MIN] {
        [
            read(1, 20, 24),
            read(2, 4, 7),
            read(1, 4, 9),
            read(1, 12, 16),
            write(1, 16, 19),
            read(1, 17, 20),
            write(2, 4, 10),
            write(1, 16, 19),
        ]
    }

    #[test]
    fn repeats_still_consume_new_refreshes_and_preserve_flush_order() {
        let t = list();
        let p = Program::compile(&t);
        assert_eq!((p.refresh_savings(), p.write_savings()), (2, 1));
        assert_eq!(p.declared().collect::<Vec<_>>(), [4, 6]);
        equivalent(p, &t);
    }

    #[test]
    fn cache_rebinds_live_owners_and_offsets_without_storing_them() {
        let mut cache = Cache::new();
        let mut counters = Counts::default();
        let t = list();
        equivalent(cache.bind(&t, &mut counters).unwrap(), &t);
        let mut changed = t;
        for a in &mut changed {
            a.owner += 100;
            a.from += 8;
            a.to += 17;
        }
        counters.frame += 1;
        equivalent(cache.bind(&changed, &mut counters).unwrap(), &changed);
        assert_eq!(counters.prior_frame, 1);
        assert_eq!((counters.compiled, counters.hits), (1, 1));
        // Same fingerprint, different exact range. Retain the new write.
        changed[7].from += 1;
        let bound = cache.bind(&changed, &mut counters).unwrap();
        assert_eq!(counters.rejected, 1);
        assert_eq!(bound.write_savings(), 0);
        equivalent(bound, &changed);
    }

    #[test]
    fn changed_owner_extrema_kind_or_length_refuse_old_reductions() {
        let t = list();
        let p = Program::compile(&t);
        for (i, a) in [
            (2, read(3, 4, 9)),
            (3, read(1, 2, 16)),
            (3, read(1, 12, 25)),
            (3, write(1, 12, 16)),
            (7, write(1, 16, 20)),
            (7, write(3, 16, 19)),
        ] {
            let mut changed = t;
            changed[i] = a;
            assert!(!p.accepts(&changed));
        }
        assert!(!p.accepts(&t[..MIN - 1]));
    }

    #[test]
    fn zero_invalid_and_unproductive_windows_fall_back() {
        let mut cache = Cache::new();
        let mut c = Counts::default();
        assert!(cache.bind(&[], &mut c).is_none());
        assert!(cache.bind(&[read(1, 1, 1); WIDTH], &mut c).is_none());
        assert!(cache.bind(&[write(0, 1, 8); WIDTH], &mut c).is_none());
        assert!(cache.bind(&[write(1, 1, 8); WIDTH + 1], &mut c).is_none());
        assert!(cache.slots.is_empty());
        let unique: [Access; WIDTH] = std::array::from_fn(|i| read(i + 1, 2, 4));
        for _ in 0..65 {
            assert!(cache.bind(&unique, &mut c).is_none());
        }
        assert_eq!((c.compiled, c.cold), (2, 64));
        assert_eq!(cache.slots.len(), SLOTS);
        assert!(std::mem::size_of::<Option<Cached>>() * SLOTS <= 40 * 1024);
    }

    #[test]
    fn boundaries_leave_short_runs_and_callbacks_for_the_original_executor() {
        let mut windows = Vec::new();
        let next = |i| (!matches!(i, 3 | 12 | 13 | 54)).then_some(read(1, i, i + 4));
        partition(61, next, |start, steps| {
            windows.push((start, steps.len()));
            assert!(
                steps
                    .iter()
                    .enumerate()
                    .all(|(i, &a)| next(start + i) == Some(a))
            );
            true
        });
        assert_eq!(windows, [(4, 8), (14, 32), (46, 8)]);
        let mut visited = 0;
        partition(
            1024,
            |_| Some(write(1, 0, 1)),
            |_, _| {
                visited += 1;
                false
            },
        );
        assert_eq!(visited, 1);
    }

    #[test]
    fn full_width_masks_and_cached_alias_changes_match_reference() {
        let mut cache = Cache::new();
        let mut c = Counts::default();
        let all_writes = [write(3, 1, 5); WIDTH];
        let p = cache.bind(&all_writes, &mut c).unwrap();
        assert_eq!(p.write_savings(), 31);
        equivalent(p, &all_writes);
        let mut seed = 0xe046dd827f1fda43u64;
        let mut pick = |limit| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize % limit
        };
        for _ in 0..4096 {
            let n = MIN + pick(WIDTH - MIN + 1);
            let mut a = [Access::default(); WIDTH];
            for i in 0..n {
                a[i] = if i > 0 && pick(4) == 0 {
                    a[pick(i)]
                } else {
                    let from = pick(16);
                    Access {
                        owner: pick(4) + 1,
                        from,
                        to: from + 1 + pick(16),
                        write: pick(3) == 0,
                    }
                };
            }
            let original = Program::compile(&a[..n]);
            equivalent(original, &a[..n]);
            if let Some(plan) = cache.bind(&a[..n], &mut c) {
                equivalent(plan, &a[..n]);
            }
            let i = pick(n);
            a[i].owner = pick(4) + 1;
            a[i].to += pick(16);
            if original.accepts(&a[..n]) {
                equivalent(original, &a[..n]);
            }
            if let Some(rebound) = cache.bind(&a[..n], &mut c) {
                equivalent(rebound, &a[..n]);
            }
        }
    }
}
