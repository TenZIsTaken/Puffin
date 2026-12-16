//! Nonblocking metadata census of the explicit high-water heaps. No heap
//! or resource reference crosses this interface. The short-lived numeric
//! identity is the value already cached by Hosted::heap. Never log it.

use super::{ALLOCATOR, BLOCK_STREAMING, c_void};

pub(crate) const UNIT: u64 = 1 << 16;
const MAX_PAGES: usize = 256;
const MAX_UNITS: usize = 1024;

#[repr(C)]
struct Row {
    identity: u64,
    serial: u32,
    units: u16,
    used: u16,
    spans: [u16; MAX_UNITS],
}

const _: () = assert!(std::mem::size_of::<Row>() == 2064);

unsafe extern "C" {
    fn larp_d3d12ma_water_survey(
        heaps: *mut c_void,
        rows: *mut Row,
        capacity: u32,
        revision: *mut u64,
        count: *mut u32,
    ) -> u32;
    fn larp_d3d12ma_water_watch(
        heaps: *mut c_void,
        revision: u64,
        serial: u32,
        identity: u64,
        units: u32,
        used: u32,
        totals: *mut u64,
    ) -> u32;
}

pub(crate) struct Page {
    pub identity: u64,
    pub serial: u32,
    pub units: u16,
    pub used: u16,
    // Descending piece sizes and address-ordered contiguous gap sizes.
    pub widths: Vec<u16>,
    gaps: Vec<u16>,
}

impl Row {
    fn decode(&self) -> Option<Page> {
        let end = self.units as usize;
        if self.identity == 0
            || self.serial == 0
            || !(1..=MAX_UNITS).contains(&end)
            || self.used > self.units
        {
            return None;
        }
        let (mut widths, mut gaps) = (Vec::new(), Vec::new());
        let (mut at, mut gap, mut sum) = (0, 0, 0usize);
        while at < end {
            let w = self.spans[at] as usize;
            if w == 0 {
                gap += 1;
                at += 1;
                continue;
            }
            if w > 256 || at + w > end || self.spans[at + 1..at + w].iter().any(|&v| v != 0) {
                return None;
            }
            if gap > 0 {
                gaps.push(gap);
                gap = 0;
            }
            widths.push(w as u16);
            sum += w;
            at += w;
        }
        if gap > 0 {
            gaps.push(gap);
        }
        if sum != self.used as usize || self.spans[end..].iter().any(|&v| v != 0) {
            return None;
        }
        widths.sort_unstable_by(|a, b| b.cmp(a));
        Some(Page {
            identity: self.identity,
            serial: self.serial,
            units: self.units,
            used: self.used,
            widths,
            gaps,
        })
    }
}

pub(crate) struct Census {
    pub pages: Vec<Page>,
    pub revision: u64,
    pub spare: bool,
}

impl Census {
    fn from_rows(rows: &[Row], revision: u64) -> Option<Self> {
        if rows.len() > MAX_PAGES || revision == u64::MAX {
            return None;
        }
        let mut pages = Vec::with_capacity(rows.len());
        let (mut last, mut spare, mut units) = (0, false, 0u64);
        for row in rows {
            let page = row.decode()?;
            if page.serial <= last || pages.iter().any(|p: &Page| p.identity == page.identity) {
                return None;
            }
            last = page.serial;
            units += u64::from(page.units);
            if page.used == 0 {
                if spare {
                    return None;
                }
                spare = true;
            }
            pages.push(page);
        }
        (units * UNIT <= 4096 << 20).then_some(Self {
            pages,
            revision,
            spare,
        })
    }

    // Geometry only. Independent receiver inventory for each proposal,
    // never an assertion that two proposals would fit simultaneously.
    // src remains fully occupied until all its old leases retire.
    pub(crate) fn fits(&self, src: &Page) -> bool {
        if !self.spare
            || src.used == 0
            || src.used * 2 > src.units
            || src.used > 512
            || src.widths.len() > 48
        {
            return false;
        }
        let mut gaps: Vec<_> = self
            .pages
            .iter()
            .filter(|p| {
                p.used * 2 > p.units
                    && p.used > src.used
                    && u32::from(p.used) * u32::from(src.units)
                        > u32::from(src.used) * u32::from(p.units)
            })
            .flat_map(|p| p.gaps.iter().copied())
            .collect();
        for &width in &src.widths {
            let Some(gap) = gaps.iter_mut().find(|g| **g >= width) else {
                return false;
            };
            *gap -= width;
        }
        true
    }
}

fn active() -> Option<*mut c_void> {
    let a = ALLOCATOR.get()?.as_ref()?;
    (a.high_water && a.block == BLOCK_STREAMING).then_some(a.raw)
}

pub(crate) fn snapshot() -> Option<Census> {
    // SAFETY: active returns a process-lifetime allocator.
    unsafe { snapshot_raw(active()?) }
}

/// # Safety
/// The allocator must be live until the snapshot is complete.
pub(super) unsafe fn snapshot_raw(raw: *mut c_void) -> Option<Census> {
    let mut rows = Vec::<Row>::new();
    rows.try_reserve_exact(MAX_PAGES).ok()?;
    let (mut revision, mut count) = (0, 0);
    // SAFETY: caller holds the allocator, writable outputs and capacity
    // for MAX_PAGES complete Row values. No Rust lock is held here.
    let ok = unsafe {
        larp_d3d12ma_water_survey(
            raw,
            rows.as_mut_ptr(),
            MAX_PAGES as u32,
            &mut revision,
            &mut count,
        )
    };
    if ok != 1 || count as usize > MAX_PAGES {
        return None;
    }
    // SAFETY: success initializes all fields of each of the first count rows.
    unsafe { rows.set_len(count as usize) };
    Census::from_rows(&rows, revision)
}

pub(crate) fn unchanged(snapshot: &Census) -> bool {
    let Some(raw) = active() else { return false };
    let (mut revision, mut count) = (0, 0);
    // SAFETY: null rows requests only the counters under the same try-lock.
    let ok = unsafe {
        larp_d3d12ma_water_survey(raw, std::ptr::null_mut(), 0, &mut revision, &mut count)
    };
    ok == 1 && revision == snapshot.revision && count as usize == snapshot.pages.len()
}

/// Mark a verified, cold-only forecast. Caller holds the exclusive
/// store lock and leaves all original owners intact. A claim after
/// this point cancels attribution, without changing placement policy.
pub(crate) fn watch(snapshot: &Census, page: &Page) -> bool {
    let Some(raw) = active() else { return false };
    // SAFETY: active is process-lifetime.
    unsafe { watch_raw(raw, snapshot, page) }
}

/// # Safety
/// The allocator responsible for this census must remain live.
pub(super) unsafe fn watch_raw(raw: *mut c_void, snapshot: &Census, page: &Page) -> bool {
    if !snapshot.spare || page.used == 0 || !snapshot.pages.iter().any(|p| std::ptr::eq(p, page)) {
        return false;
    }
    // SAFETY: caller owns the allocator. The allocator only compares
    // identity as a number, and a nonzero serial takes no output buffer.
    unsafe {
        larp_d3d12ma_water_watch(
            raw,
            snapshot.revision,
            page.serial,
            page.identity,
            u32::from(page.units),
            u32::from(page.used),
            std::ptr::null_mut(),
        ) == 1
    }
}

/// Pairs of cumulative (pages, capacity) for accepted, claimed again,
/// retained empty and disposed. Pending COM retirement is the residual.
pub(crate) fn outcomes() -> Option<[u64; 8]> {
    let raw = active()?;
    // SAFETY: active is process-lifetime.
    unsafe { outcomes_raw(raw) }
}

/// # Safety
/// The allocator must remain live until the read completes.
pub(super) unsafe fn outcomes_raw(raw: *mut c_void) -> Option<[u64; 8]> {
    let mut totals = [0u64; 8];
    // SAFETY: serial zero requests eight UINT64s from a live allocator.
    let ok = unsafe { larp_d3d12ma_water_watch(raw, 0, 0, 0, 0, 0, totals.as_mut_ptr()) };
    (ok == 1).then_some(totals)
}

#[cfg(test)]
pub(crate) fn fixture(serial: u32, units: u16, pieces: &[(usize, u16)]) -> Page {
    let mut row = Row {
        identity: u64::from(serial),
        serial,
        units,
        used: 0,
        spans: [0; MAX_UNITS],
    };
    for &(start, width) in pieces {
        row.used += width;
        row.spans[start] = width;
    }
    row.decode().expect("valid test placement")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(serial: u32, units: u16, spans: &[(usize, u16)]) -> Row {
        let mut result = Row {
            identity: u64::from(serial),
            serial,
            units,
            used: 0,
            spans: [0; MAX_UNITS],
        };
        for &(at, n) in spans {
            result.used += n;
            result.spans[at] = n;
        }
        result
    }

    #[test]
    fn no_spare_fragmented_and_dense_but_smaller_pages_refused() {
        let mut rows = vec![
            row(1, 64, &[(0, 3), (40, 5)]),
            row(2, 32, &[(0, 9), (14, 6), (23, 9)]),
        ];
        let check = |rows: &[Row]| {
            let c = Census::from_rows(rows, 10).unwrap();
            c.fits(&c.pages[0])
        };
        assert!(!check(&rows));
        rows.push(row(3, 16, &[]));
        assert!(check(&rows));
        rows[1] = row(2, 32, &[(0, 9), (13, 6), (23, 9)]);
        assert!(!check(&rows));
        rows[1] = row(2, 13, &[(0, 8)]);
        rows.push(row(4, 13, &[(0, 8)]));
        assert!(!check(&rows));
    }

    #[test]
    fn malformed_occupancy_or_ambiguous_heap_identity_never_passes() {
        let invalid = |rows: &[Row]| assert!(Census::from_rows(rows, 9).is_none());
        invalid(&[row(1, 4, &[(3, 2)])]);
        invalid(&[row(1, 8, &[(0, 5), (3, 1)])]);
        invalid(&[row(1, 8, &[(8, 1)])]);
        invalid(&[row(1, 8, &[]), row(2, 8, &[])]);
        invalid(&[row(2, 8, &[(0, 1)]), row(1, 8, &[])]);
        invalid(&[
            row(1, 8, &[(0, 1)]),
            Row {
                identity: 1,
                ..row(2, 8, &[])
            },
        ]);
        invalid(&[Row {
            used: 2,
            ..row(1, 8, &[(0, 1)])
        }]);
    }
}
