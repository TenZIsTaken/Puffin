//! Reuse dependency programs across recordings. Only adjacent plain refreshes
//! and GPU declarations are eligible. Every other step is a hard boundary.
//! A compiled window lives in the submitting thread's cache as indices only.
//! The current binding lasts from watch collection through declared_writes.

mod program;

use super::{Ask, Batch, HostList, PLANNED, Step};
use crate::shadow::Shadow;
use program::{Access, Cache, Counts, MIN, Op, Program, WIDTH};
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const MAX_LISTS: usize = 4096;
const MAX_WINDOWS: usize = 1024;
const MAX_STEPS: usize = WIDTH * MAX_WINDOWS;

thread_local! {
    static CACHE: RefCell<Cache> = const { RefCell::new(Cache::new()) };
}

struct Window {
    start: usize,
    program: Program,
}

/// A recording appends steps and HostList::clear changes its ID before
/// reusing storage. The deferred lock is held at binding and each use.
/// No pointer is dereferenced from this stamp or saved across submissions.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    recording: (u64, u64),
    address: usize,
    len: usize,
}

impl Stamp {
    fn of(list: &HostList, steps: &[Step]) -> Self {
        Self {
            recording: list.refresh_key(),
            address: steps.as_ptr() as usize,
            len: steps.len(),
        }
    }
}

struct Binding {
    stamp: Stamp,
    windows: std::ops::Range<usize>,
}

pub(super) struct Submission {
    lists: Vec<Binding>,
    windows: Vec<Window>,
    cache: Counts,
    inputs: usize,
    covered: u64,
    refreshes: u64,
    declarations: u64,
    planned: u64,
}

// Aggregate once per submission, only with the existing submission timers.
static STATS: [AtomicU64; 11] = [const { AtomicU64::new(0) }; 11];

pub(super) fn report() {
    if !crate::programs::selected().dependencies || !crate::submitzones::measuring() {
        return;
    }
    let [
        hits,
        compiled,
        rejected,
        cold,
        covered,
        refreshes,
        declarations,
        planned,
        inputs,
        prior_frame,
        stale,
    ] = STATS.each_ref().map(|n| n.swap(0, Relaxed));
    tracing::info!(
        hits,
        compiled,
        rejected,
        cold,
        covered,
        refreshes,
        declarations,
        planned,
        inputs,
        prior_frame,
        stale,
        "deferred dependency plans"
    );
}

impl Drop for Submission {
    fn drop(&mut self) {
        if crate::submitzones::measuring() {
            let counts = [
                self.cache.hits,
                self.cache.compiled,
                self.cache.rejected,
                self.cache.cold,
                self.covered,
                self.refreshes,
                self.declarations,
                self.planned,
                self.inputs as u64,
                self.cache.prior_frame,
            ];
            for (counter, n) in STATS.iter().zip(counts) {
                if n != 0 {
                    counter.fetch_add(n, Relaxed);
                }
            }
        }
    }
}

fn access(step: &Step) -> Option<Access> {
    let (owner, from, len, write) = match step {
        Step::Refresh(owner, from, len, _) => (owner, *from, *len, false),
        Step::GpuWrite(owner, from, len) => (owner, *from, *len, true),
        _ => return None,
    };
    let to = from.checked_add(len)?;
    let (base, bytes) = owner.span();
    if len == 0 || (from as u64) < base || to as u64 > base.checked_add(bytes)? {
        return None;
    }
    // The deferred lock keeps every Arc in the window alive for this
    // comparison. The cache stores no owner or allocation references.
    Some(Access {
        owner: Arc::as_ptr(owner) as usize,
        from,
        to,
        write,
    })
}

fn card_work(steps: &[Step]) -> bool {
    PLANNED.with(|p| {
        let p = p.borrow();
        !p.is_empty()
            && steps
                .iter()
                .any(|s| p.contains_key(&(s as *const Step as usize)))
    })
}

impl Submission {
    pub fn eligible(lists: usize) -> bool {
        crate::programs::selected().dependencies
            && (1..=MAX_LISTS).contains(&lists)
            && !larp_tracy::fine()
    }

    pub fn new(lists: usize) -> Self {
        Self {
            lists: Vec::with_capacity(lists),
            windows: Vec::new(),
            cache: Counts {
                frame: crate::queue::presented(),
                ..Counts::default()
            },
            inputs: 0,
            covered: 0,
            refreshes: 0,
            declarations: 0,
            planned: 0,
        }
    }

    /// Bind a recording once, while collecting this submission's watch
    /// inputs. Only this phase consults the cross-recording template cache.
    pub fn bind(&mut self, list: &HostList, steps: &[Step]) {
        let begin = self.windows.len();
        self.inputs = self.inputs.saturating_add(steps.len());
        if self.inputs <= MAX_STEPS && steps.len() >= MIN && begin < MAX_WINDOWS {
            CACHE.with_borrow_mut(|cache| {
                program::partition(
                    steps.len(),
                    |i| access(&steps[i]),
                    |start, input| {
                        if card_work(&steps[start..start + input.len()]) {
                            self.planned += 1;
                        } else if let Some(program) = cache.bind(input, &mut self.cache) {
                            self.covered += input.len() as u64;
                            self.refreshes += u64::from(program.refresh_savings());
                            self.declarations += u64::from(program.write_savings());
                            self.windows.push(Window { start, program });
                        }
                        self.windows.len() < MAX_WINDOWS
                    },
                );
            });
        }
        self.lists.push(Binding {
            stamp: Stamp::of(list, steps),
            windows: begin..self.windows.len(),
        });
    }
}

/// Visit every input exactly once, preserving order between plain work and
/// compiled windows. A stale stamp or a newly planned operation takes the
/// ordinary path. The shared program never contains a PLANNED decision.
fn visit(
    submission: Option<&Submission>,
    index: usize,
    list: &HostList,
    steps: &[Step],
    mut f: impl FnMut(&[Step], Option<&Program>),
) {
    let Some((plan, binding)) = submission.and_then(|p| p.lists.get(index).map(|b| (p, b))) else {
        return f(steps, None);
    };
    if binding.windows.is_empty() {
        return f(steps, None);
    }
    if binding.stamp != Stamp::of(list, steps) || larp_tracy::fine() {
        STATS[10].fetch_add(1, Relaxed);
        return f(steps, None);
    }
    let mut pos = 0;
    for window in &plan.windows[binding.windows.clone()] {
        let end = window.start + window.program.len as usize;
        let current = &steps[window.start..end];
        if pos < window.start {
            f(&steps[pos..window.start], None);
        }
        if card_work(current) {
            STATS[10].fetch_add(1, Relaxed);
            f(current, None);
        } else {
            f(current, Some(&window.program));
        }
        pos = end;
    }
    if pos < steps.len() {
        f(&steps[pos..], None);
    }
}

/// Live extrema proved during binding. Every folded range has the same
/// owner. Batch::add and the watch map both already take this envelope.
fn span(
    steps: &[Step],
    first: usize,
    low: usize,
    high: usize,
) -> (&Arc<Shadow>, usize, usize, Ask) {
    let Step::Refresh(owner, _, _, ask) = &steps[first] else {
        unreachable!()
    };
    let Step::Refresh(_, from, _, _) = steps[low] else {
        unreachable!()
    };
    let Step::Refresh(_, last, len, _) = steps[high] else {
        unreachable!()
    };
    (owner, from, last + len, *ask)
}

pub(super) fn watch(
    plan: Option<&Submission>,
    index: usize,
    list: &HostList,
    steps: &[Step],
    mut add: impl FnMut(&Arc<Shadow>, usize, usize),
) {
    visit(plan, index, list, steps, |steps, program| {
        if let Some(p) = program {
            for op in p.ops() {
                if let Op::Read { first, low, high } = op {
                    let (owner, from, to, _) = span(steps, first, low, high);
                    add(owner, from, to);
                }
            }
        } else {
            for step in steps {
                if let Step::Refresh(owner, address, len, _) = step {
                    add(owner, *address, *address + *len);
                }
            }
        }
    });
}

pub(super) fn run(
    plan: Option<&Submission>,
    index: usize,
    list: &HostList,
    steps: &[Step],
    batch: &mut Batch,
    uploads: Option<&[Vec<u8>]>,
) {
    visit(plan, index, list, steps, |steps, program| {
        let Some(p) = program else {
            return list.run_steps(batch, steps, uploads);
        };
        for op in p.ops() {
            match op {
                Op::Read { first, low, high } => {
                    let (owner, from, to, ask) = span(steps, first, low, high);
                    batch.add(owner, from, to - from, ask);
                }
                Op::Declare { index, repeat } => {
                    let Step::GpuWrite(owner, address, len) = &steps[index] else {
                        unreachable!()
                    };
                    // Even an identical declaration can consume a later refresh.
                    if batch.has(owner) {
                        let _phase = crate::vmcalls::enter(crate::vmcalls::Phase::RefreshOne);
                        batch.flush_one(owner);
                    }
                    let _phase = crate::vmcalls::enter(crate::vmcalls::Phase::Declare);
                    if repeat {
                        owner.repeat_declaration();
                    } else {
                        owner.writing(*address, *len);
                    }
                }
            }
        }
    });
}

pub(super) fn declarations(
    plan: Option<&Submission>,
    index: usize,
    list: &HostList,
    steps: &[Step],
    mut add: impl FnMut(&Arc<Shadow>, usize, usize),
) {
    visit(plan, index, list, steps, |steps, program| {
        if let Some(p) = program {
            for i in p.declared() {
                let Step::GpuWrite(owner, address, len) = &steps[i] else {
                    unreachable!()
                };
                add(owner, *address, *len);
            }
        } else {
            for step in steps {
                if let Step::GpuWrite(owner, address, len) = step {
                    add(owner, *address, *len);
                }
            }
        }
    });
}
