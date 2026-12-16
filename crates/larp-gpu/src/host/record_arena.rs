//! Dedicated CBVs for recorded direct mesh draws. Each recording owns
//! whole pages, even across repeated execution and partial/abandoned writes.
//! Pool::Bind already includes these committed resources. The counts below
//! describe that subset and reservations, never extra bytes to add to it.
//!
//! Do not take ordinary scratch, create descriptor views, read WC memory or
//! allow deferred fills. These CBVs are written once during recording.

use super::{DIRTY_RECORDS, HostList, ID3D12Resource, Mutex, OnceLock, Pool, host, name};

const RECORD: usize = 256;
const PAGE: usize = 64 << 10;
const TOTAL_PAGES: usize = (16 << 20) / PAGE;
const SPARE_PAGES: usize = (4 << 20) / PAGE;
const LIST_PAGES: usize = (4 << 20) / PAGE;

struct Page<T> {
    _owner: T,
    gpu: u64,
    cpu: usize,
}

impl<T> Page<T> {
    fn new(owner: T, gpu: u64, cpu: usize) -> Option<Self> {
        if gpu == 0 || cpu == 0 || gpu % RECORD as u64 != 0 || cpu % RECORD != 0 {
            return None;
        }
        gpu.checked_add(PAGE as u64)?;
        cpu.checked_add(PAGE)?;
        Some(Self {
            _owner: owner,
            gpu,
            cpu,
        })
    }
}

fn make() -> Option<Page<ID3D12Resource>> {
    let host = host()?;
    let (buffer, ptr) = host.card_mapped_buffer(Pool::Bind, PAGE as u64)?;
    name(&buffer, || "mesh draw records".to_owned());
    // SAFETY: a live, persistently mapped, committed buffer of PAGE bytes.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    Page::new(buffer, gpu, ptr as usize)
}

#[derive(Default, Clone, Copy, Debug)]
struct Counts {
    charged: usize,
    peak: usize,
    making: usize,
    retiring: usize,
    created: u64,
    reused: u64,
    freed: u64,
    at_limit: u64,
    under_pressure: u64,
    make_failed: u64,
    list_full: u64,
    storage_failed: u64,
}

struct State<T> {
    spare: Vec<Page<T>>,
    counts: Counts,
}

struct Bank<T> {
    state: Mutex<State<T>>,
    limit: usize,
    keep: usize,
}

// Creation runs without the pool lock. A failure (including unwind) must
// release the provisional charge before another list can spend that slot.
struct Reservation<'a, T> {
    bank: &'a Bank<T>,
    made: bool,
}

impl<T> Drop for Reservation<'_, T> {
    fn drop(&mut self) {
        let mut s = self.bank.lock();
        s.counts.making -= 1;
        if self.made {
            s.counts.created += 1;
        } else {
            s.counts.charged -= 1;
            s.counts.make_failed += 1;
        }
    }
}

impl<T> Bank<T> {
    fn new(limit: usize, keep: usize) -> Self {
        Self {
            state: Mutex::new(State {
                spare: Vec::new(),
                counts: Counts::default(),
            }),
            limit,
            keep,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn take(&self, pressure: bool, create: impl FnOnce() -> Option<Page<T>>) -> Option<Page<T>> {
        let mut s = self.lock();
        if pressure {
            s.counts.under_pressure += 1;
            drop(s);
            self.recycle(&mut Vec::new(), true);
            return None;
        }
        if let Some(page) = s.spare.pop() {
            s.counts.reused += 1;
            return Some(page);
        }
        if s.counts.charged >= self.limit {
            s.counts.at_limit += 1;
            return None;
        }
        s.counts.charged += 1;
        s.counts.peak = s.counts.peak.max(s.counts.charged);
        s.counts.making += 1;
        drop(s);
        let mut reservation = Reservation {
            bank: self,
            made: false,
        };
        let page = create()?;
        reservation.made = true;
        Some(page)
    }

    fn recycle(&self, pages: &mut Vec<Page<T>>, pressure: bool) {
        let mut s = self.lock();
        let stale = if pressure {
            std::mem::take(&mut s.spare)
        } else {
            let n = self.keep.saturating_sub(s.spare.len()).min(pages.len());
            if n > 0 && s.spare.try_reserve(n).is_ok() {
                s.spare.extend(pages.drain(pages.len() - n..));
            }
            Vec::new()
        };
        let n = pages.len() + stale.len();
        if n == 0 {
            return;
        }
        // Keep the full charge while the driver's final Release runs.
        s.counts.retiring += n;
        drop(s);
        pages.clear();
        drop(stale);
        let mut s = self.lock();
        s.counts.retiring -= n;
        s.counts.charged -= n;
        s.counts.freed += n as u64;
    }
}

struct Recording<T> {
    pages: Vec<Page<T>>,
    next: usize,
    refused: bool,
}

impl<T> Default for Recording<T> {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            next: PAGE,
            refused: false,
        }
    }
}

impl<T> Recording<T> {
    fn cut(
        &mut self,
        bank: &Bank<T>,
        pressure: impl FnOnce() -> bool,
        create: impl FnOnce() -> Option<Page<T>>,
    ) -> Option<(u64, *mut u8)> {
        if self.next == PAGE {
            // Failures stick only until clear, to avoid a per-draw driver
            // retry or global lock under pressure.
            if self.refused {
                return None;
            }
            self.refused = true;
            if self.pages.len() >= LIST_PAGES {
                bank.lock().counts.list_full += 1;
                return None;
            }
            if self.pages.try_reserve(1).is_err() {
                bank.lock().counts.storage_failed += 1;
                return None;
            }
            self.pages.push(bank.take(pressure(), create)?);
            self.next = 0;
            self.refused = false;
        }
        let page = self.pages.last()?;
        let at = self.next;
        self.next += RECORD;
        // Both bases and the entire PAGE range were checked at creation.
        Some((page.gpu + at as u64, (page.cpu + at) as *mut u8))
    }

    fn clear(&mut self, bank: &Bank<T>, pressure: bool) {
        self.next = PAGE;
        self.refused = false;
        if !self.pages.is_empty() {
            bank.recycle(&mut self.pages, pressure);
        }
    }
}

static BANK: OnceLock<Bank<ID3D12Resource>> = OnceLock::new();

fn pressure() -> bool {
    crate::cardmem::pressure_level() != 0
}

#[derive(Default)]
pub(super) struct Arena(Recording<ID3D12Resource>);

impl Arena {
    pub(super) fn clear(&mut self) {
        if (self.0.refused || !self.0.pages.is_empty())
            && let Some(bank) = BANK.get()
        {
            self.0.clear(bank, pressure());
        }
    }
}

impl Drop for Arena {
    fn drop(&mut self) {
        self.clear();
    }
}

impl HostList {
    /// A disjoint write-only 256-byte CBV slice, valid until list reset or
    /// release after the last execution. As for scratch_view, the recording
    /// call keeps the list alive and excludes clear while writing. Initialize
    /// every shader-readable byte before binding. Never keep the CPU pointer
    /// after recording, even if this draw ends up using ordinary bindings.
    pub(crate) fn record_cut(&self) -> Option<(u64, *mut u8)> {
        if self.compute {
            return None;
        }
        self.mark_dirty(DIRTY_RECORDS);
        let mut arena = self.records.lock().ok()?;
        let bank = BANK.get_or_init(|| Bank::new(TOTAL_PAGES, SPARE_PAGES));
        arena.0.cut(bank, pressure, make)
    }
}

pub(super) fn report() {
    let Some(bank) = BANK.get() else { return };
    let (pages, idle) = {
        let s = bank.lock();
        (s.counts, s.spare.len())
    };
    tracing::info!(
        page_bytes = PAGE,
        limit_bytes = TOTAL_PAGES * PAGE,
        idle_bytes = idle * PAGE,
        held_bytes = (pages.charged - pages.making - pages.retiring - idle) * PAGE,
        peak_charged_bytes = pages.peak * PAGE,
        ?pages,
        "draw record page totals including tentative reservations (LARP_DRAW_RECORDS)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(id: usize) -> Option<Page<()>> {
        Page::new((), (id * PAGE) as u64, id * PAGE)
    }

    #[test]
    fn page_validation_covers_both_ranges() {
        assert!(fake(1).is_some());
        let top = !(RECORD - 1);
        for (gpu, cpu) in [
            (0, PAGE),
            (PAGE, 0),
            (PAGE + 1, PAGE),
            (PAGE, PAGE + 1),
            (PAGE, top),
        ] {
            assert!(Page::new((), gpu as u64, cpu).is_none());
        }
        assert!(Page::new((), !(RECORD as u64 - 1), PAGE).is_none());
    }

    #[test]
    fn writes_full_records_exactly_and_keeps_old_pages() {
        #[repr(align(256))]
        struct Data([u8; 2 * PAGE + 2 * RECORD]);
        let mut data = Data([0x5a; 2 * PAGE + 2 * RECORD]);
        let start = data.0.as_mut_ptr() as usize + RECORD;
        let bank = Bank::new(2, 1);
        let mut recording = Recording::default();
        let mut made = 0;
        for i in 0..=PAGE / RECORD {
            let (gpu, ptr) = recording
                .cut(
                    &bank,
                    || false,
                    || {
                        let base = made * PAGE;
                        made += 1;
                        Page::new((), (PAGE + base) as u64, start + base)
                    },
                )
                .unwrap();
            assert_eq!(gpu as usize, PAGE + i * RECORD);
            assert_eq!(ptr as usize, start + i * RECORD);
            // SAFETY: the independently checked address is in the aligned
            // data array, still live and never moved during these writes.
            unsafe { ptr.write_bytes(i as u8, RECORD) };
        }
        assert_eq!(made, 2);
        assert_eq!(recording.pages.len(), 2);
        assert_eq!(bank.lock().counts.charged, 2);
        let initialized = &data.0[RECORD..PAGE + 2 * RECORD];
        for (i, record) in initialized.chunks_exact(RECORD).enumerate() {
            assert!(record.iter().all(|&b| b == i as u8));
        }
        assert!(
            data.0[..RECORD]
                .iter()
                .chain(&data.0[PAGE + 2 * RECORD..])
                .all(|&b| b == 0x5a)
        );
        recording.clear(&bank, false);
        let state = bank.lock();
        assert_eq!(state.counts.charged, 1);
        assert_eq!(state.counts.freed, 1);
        assert_eq!(state.spare.len(), 1);
    }

    #[test]
    fn no_reuse_before_clear_and_no_global_lock_on_hit() {
        let bank = Bank::new(1, 1);
        let mut a = Recording::default();
        let mut b = Recording::default();
        let first = a.cut(&bank, || false, || fake(1)).unwrap();
        assert!(b.cut(&bank, || false, || unreachable!()).is_none());
        // Even an abandoned partial record remains owned. While the page
        // has room no further pressure sample or allocation can occur.
        let next = a.cut(&bank, || unreachable!(), || unreachable!()).unwrap();
        assert_eq!(first.0 + RECORD as u64, next.0);
        a.clear(&bank, false);
        assert!(b.cut(&bank, || unreachable!(), || unreachable!()).is_none());
        b.clear(&bank, false);
        assert_eq!(first, b.cut(&bank, || false, || unreachable!()).unwrap());
        let s = bank.lock();
        assert_eq!(s.counts.at_limit, 1);
        assert_eq!(s.counts.created, 1);
        assert_eq!(s.counts.reused, 1);
        assert!(s.spare.is_empty());
    }

    #[test]
    fn allocation_in_progress_charges_the_limit_and_failure_rolls_back() {
        let bank = Bank::<()>::new(1, 0);
        assert!(
            bank.take(false, || {
                let s = bank.state.try_lock().unwrap();
                assert_eq!(s.counts.making, 1);
                assert_eq!(s.counts.charged, 1);
                drop(s);
                assert!(bank.take(false, || unreachable!()).is_none());
                None
            })
            .is_none()
        );
        let s = bank.lock();
        assert_eq!(s.counts.charged, 0);
        assert_eq!(s.counts.making, 0);
        assert_eq!(s.counts.make_failed, 1);
        drop(s);
        let mut pages = vec![bank.take(false, || fake(1)).unwrap()];
        bank.recycle(&mut pages, false);
        assert_eq!(bank.lock().counts.charged, 0);
    }

    #[test]
    fn releasing_resource_runs_outside_lock_and_still_blocks_reallocation() {
        use std::rc::Rc;
        struct Release(Box<dyn Fn()>);
        impl Drop for Release {
            fn drop(&mut self) {
                (self.0)()
            }
        }
        let bank = Rc::new(Bank::<Release>::new(1, 0));
        let owner = Rc::downgrade(&bank);
        let page = bank
            .take(false, || {
                let release = Release(Box::new(move || {
                    let bank = owner.upgrade().unwrap();
                    let s = bank.state.try_lock().unwrap();
                    assert_eq!(s.counts.retiring, 1);
                    assert_eq!(s.counts.charged, 1);
                    drop(s);
                    assert!(bank.take(false, || unreachable!()).is_none());
                }));
                Page::new(release, PAGE as u64, PAGE)
            })
            .unwrap();
        bank.recycle(&mut vec![page], false);
        let s = bank.lock();
        assert_eq!(s.counts.at_limit, 1);
        assert_eq!(s.counts.charged, 0);
        assert_eq!(s.counts.retiring, 0);
        assert_eq!(s.counts.freed, 1);
    }

    #[test]
    fn pressure_only_reclaims_unused_pages() {
        let bank = Bank::new(2, 2);
        let mut a = Recording::default();
        let mut b = Recording::default();
        let first = a.cut(&bank, || false, || fake(1)).unwrap();
        b.cut(&bank, || false, || fake(2)).unwrap();
        b.clear(&bank, false);
        assert_eq!(bank.lock().spare.len(), 1);
        assert!(b.cut(&bank, || true, || unreachable!()).is_none());
        let s = bank.lock();
        assert!(s.spare.is_empty());
        assert_eq!(s.counts.charged, 1);
        assert_eq!(s.counts.under_pressure, 1);
        drop(s);
        assert_eq!(a.pages[0].gpu, first.0);
        a.clear(&bank, true);
        assert_eq!(bank.lock().counts.charged, 0);
    }

    #[test]
    fn one_list_cannot_spend_every_page() {
        let bank = Bank::new(TOTAL_PAGES, SPARE_PAGES);
        let mut a = Recording::default();
        let mut b = Recording::default();
        for i in 0..LIST_PAGES * PAGE / RECORD {
            a.cut(&bank, || false, || fake(i * RECORD / PAGE + 1))
                .unwrap();
        }
        assert!(a.cut(&bank, || false, || unreachable!()).is_none());
        assert_eq!(bank.lock().counts.list_full, 1);
        assert!(b.cut(&bank, || false, || fake(LIST_PAGES + 1)).is_some());
        assert_eq!(bank.lock().counts.peak, LIST_PAGES + 1);
        a.clear(&bank, true);
        b.clear(&bank, true);
        assert_eq!(bank.lock().counts.charged, 0);
    }
}
