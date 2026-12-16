//! Resolve each selected pixel view in its ordinary order. Both PSOs share
//! one root. Every view must be proven before using any of the offsets.
use super::{Mode, Stage, Write};
use larp_shader::emit;
use smallvec::SmallVec;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{IUnknown, Interface};

static STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

pub(super) fn report() {
    let counts = STATS.each_ref().map(|n| n.swap(0, Relaxed));
    if counts != [0; 6] {
        tracing::info!(
            ?counts,
            "raw draw records PSOs, ready, fallback, projected views, omitted changed setters, PSO switches"
        );
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Selection {
    mask: u16,
    pub(super) heap: u32,
    limit: u32,
}

impl Selection {
    pub(super) fn new(
        mode: Mode,
        stage: &Stage,
        flags: D3D12_ROOT_SIGNATURE_FLAGS,
        widths: [u32; 2],
    ) -> Option<Self> {
        if !matches!(mode, Mode::Fed | Mode::SlotZero | Mode::Common)
            || !flags.contains(D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED)
        {
            return None;
        }
        let heap = emit::heap_view_slot();
        let limit = emit::view_heap_limit();
        if heap == 0 || heap >= limit {
            return None;
        }
        let mut mask = 0u16;
        for &(i, slot, entry, bound, param) in &stage.promoted_srvs {
            if !Self::wanted(mode, slot, entry) {
                continue;
            }
            let register = i.checked_add(emit::PROMOTED_SRV_BASE)?;
            let bit = 1u16.checked_shl(i.into())?;
            if mask & bit != 0
                || param == 0
                || !(16..=65536).contains(&bound)
                || !stage
                    .translated()
                    .host
                    .promoted_srvs
                    .contains(&(register, slot, entry, bound))
            {
                return None;
            }
            mask |= bit;
        }
        let n = mask.count_ones();
        (n >= 2 && widths.iter().sum::<u32>() + n <= 64).then_some(Self { mask, heap, limit })
    }
    fn wanted(mode: Mode, slot: u8, entry: u32) -> bool {
        match mode {
            Mode::Fed => true,
            Mode::SlotZero => slot == 0,
            Mode::Common => slot == 0 && matches!(entry, 50 | 55),
            _ => false,
        }
    }
    pub(super) fn registers(self) -> SmallVec<[u8; 8]> {
        (0..16)
            .filter(|&i| self.mask & (1 << i) != 0)
            .map(|i| emit::PROMOTED_SRV_BASE + i)
            .collect()
    }
    pub(super) fn current(self) -> bool {
        self.limit == emit::view_heap_limit() && self.heap == emit::heap_view_slot()
    }
}

pub(crate) struct Alternate {
    pub(crate) pso: ID3D12PipelineState,
    pub(crate) unknown: IUnknown,
    selection: Selection,
}
impl Alternate {
    pub(super) fn new(selection: Selection, pso: ID3D12PipelineState) -> Option<Self> {
        let unknown = pso.cast().ok()?;
        STATS[0].fetch_add(1, Relaxed);
        Some(Self {
            pso,
            unknown,
            selection,
        })
    }
    pub(crate) fn pending(&self) -> Pending<'_> {
        Pending {
            alternate: self,
            seen: 0,
            valid: true,
            views: SmallVec::new(),
            words: [0; 16],
        }
    }
    #[cfg(test)]
    pub(crate) fn count(&self) -> u32 {
        self.selection.mask.count_ones()
    }
}

pub(crate) struct Pending<'a> {
    pub(crate) alternate: &'a Alternate,
    seen: u16,
    valid: bool,
    pub(crate) views: SmallVec<[(u32, u64); 8]>,
    words: [u32; 16],
}
impl Pending<'_> {
    pub(crate) fn wants(&self, i: u8) -> bool {
        i < 16 && self.alternate.selection.mask & (1 << i) != 0
    }

    pub(crate) fn resolve(&mut self, i: u8, param: u32, gpu: u64, offset: Option<u32>) {
        // Preserve each ordinary setter including short, cached, zero and
        // non-FED resolutions. No resolver may run a second time.
        self.views.push((param, gpu));
        self.valid &= collect(
            self.alternate.selection.mask,
            &mut self.seen,
            &mut self.words,
            i,
            offset,
        );
    }

    pub(crate) fn publish(&self, packet: &mut Write<'_>) -> bool {
        let selection = self.alternate.selection;
        let n = selection.mask.count_ones() as usize;
        let valid = self.valid
            && self.seen == selection.mask
            && self.views.len() == n
            && selection.current()
            && packet.suffix(&self.words[..n]);
        STATS[if valid { 1 } else { 2 }].fetch_add(1, Relaxed);
        if valid {
            STATS[3].fetch_add(n as u64, Relaxed);
        }
        valid
    }
    pub(crate) fn record(&self, omitted: u64, changed: bool) {
        if omitted != 0 {
            STATS[4].fetch_add(omitted, Relaxed);
        }
        if changed {
            STATS[5].fetch_add(1, Relaxed);
        }
    }
}

fn collect(mask: u16, seen: &mut u16, words: &mut [u32; 16], i: u8, offset: Option<u32>) -> bool {
    let Some(bit) = 1u16.checked_shl(i.into()) else {
        return false;
    };
    let Some(offset) = offset else { return false };
    if offset % 16 != 0 || mask & bit == 0 || *seen & bit != 0 {
        return false;
    }
    words[(mask & (bit - 1)).count_ones() as usize] = offset;
    *seen |= bit;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_in_resolver_order_but_published_by_register() {
        let mut words = [u32::MAX; 16];
        let mask = 0x8092;
        let mut seen = 0;
        for (i, v) in [(15, 32), (4, 0), (7, 96), (1, 48)] {
            assert!(collect(mask, &mut seen, &mut words, i, Some(v)));
        }
        assert_eq!(seen, mask);
        assert_eq!(words[..4], [48, 0, 96, 32]);
        let selection = Selection {
            mask,
            heap: 10,
            limit: 11,
        };
        assert_eq!(&selection.registers()[..], &[129, 132, 135, 143]);
        let old = words;
        for (i, v) in [
            (4, Some(32)),
            (3, Some(12)),
            (3, None),
            (16, Some(0)),
            (12, Some(0)),
        ] {
            assert!(!collect(mask, &mut seen, &mut words, i, v));
            assert_eq!(words, old);
        }
    }

    #[test]
    fn any_failed_view_prevents_the_complete_mask() {
        for rejected in 0..16 {
            let mut words = [0; 16];
            let mut seen = 0;
            for i in 0..16 {
                let v = (i != rejected).then_some(16);
                assert_eq!(
                    collect(u16::MAX, &mut seen, &mut words, i, v),
                    i != rejected
                );
            }
            assert_ne!(seen, u16::MAX);
            assert!(!collect(u16::MAX, &mut seen, &mut words, rejected, Some(4)));
        }
    }

    #[test]
    fn common_selectors_require_the_matching_table() {
        for i in 0..100 {
            assert_eq!(Selection::wanted(Mode::Common, 0, i), matches!(i, 50 | 55));
            assert!(!Selection::wanted(Mode::Common, 1, i));
            assert!(!Selection::wanted(Mode::SlotZero, 1, i));
            assert!(Selection::wanted(Mode::SlotZero, 0, i));
            assert!(Selection::wanted(Mode::Fed, 1, i));
            assert!(!Selection::wanted(Mode::Fixed, 0, i));
        }
    }

    #[test]
    fn suffix_requires_complete_cbv_blocks_and_never_touches_a_guard() {
        let mut data = [0xccu32; 66];
        let mut write = Write {
            target: data[1..].as_mut_ptr().cast(),
            widths: [12, 48],
            stage: 0,
            gpu: 256,
            _list: std::marker::PhantomData,
        };
        assert!(!write.suffix(&[1, 2, 3, 4]));
        assert!(write.append(&[11; 12]));
        assert!(!write.suffix(&[1]));
        assert!(write.append(&[22; 48]));
        assert!(!write.suffix(&[1, 2, 3, 4, 5]));
        assert!(write.suffix(&[1, 2, 3, 4]));
        assert_eq!(data[0], 0xcc);
        assert_eq!(data[1..13], [11; 12]);
        assert_eq!(data[13..61], [22; 48]);
        assert_eq!(data[61..], [1, 2, 3, 4, 0xcc]);
        write.gpu = 0;
        assert!(!write.suffix(&[5]));
    }
}

impl Write<'_> {
    fn suffix(&mut self, values: &[u32]) -> bool {
        let at = self.widths.iter().sum::<u32>() as usize;
        if self.stage != 2 || self.gpu == 0 || values.is_empty() || at + values.len() > 64 {
            return false;
        }
        // SAFETY: two initialized blocks precede this disjoint suffix on the
        // same live 256-byte WC reservation. No CPU readback of mapped bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(
                values.as_ptr().cast::<u8>(),
                self.target.add(at * 4),
                values.len() * 4,
            )
        };
        true
    }
}
