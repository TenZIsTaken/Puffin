//! Resolve each selected pixel view in its ordinary order. Both PSOs share
//! one root. Every view must be proven before using any of the offsets.
use super::{Mode, Stage, Write};
use crate::draw::root_pages::Page;
use larp_shader::emit;
use smallvec::SmallVec;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{IUnknown, Interface};

static STATS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
static REFUSALS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(super) fn report() {
    let counts = STATS.each_ref().map(|n| n.swap(0, Relaxed));
    tracing::info!(
        ?counts,
        "raw draw records PSOs, ready, fallback, projected views, omitted changes, PSO changes, resume savings, resume costs"
    );
    let refusals = REFUSALS.each_ref().map(|n| n.swap(0, Relaxed));
    tracing::info!(
        ?refusals,
        "raw record fallback by first failure, heap binding, direct resolution, record proof, page proof"
    );
}

/// Diagnostic-only counterfactual for this graphics root signature. Keep
/// exactly the values that *would* have been set without raw projection.
/// Ordinary setters restore agreement even when the real cache suppressed
/// the call. These values are never used by binding or lifetime management.
#[derive(Default)]
pub(crate) struct Comparison {
    mask: u64,
    previous: Option<Box<[u64; 64]>>,
}
impl Comparison {
    pub(crate) fn reset(&mut self) {
        self.mask = 0;
    }
    pub(crate) fn forget(&mut self, param: u32) {
        if param < 64 {
            self.mask &= !(1u64 << param);
        }
    }
    pub(crate) fn skip(&mut self, param: u32, actual: u64, wanted: u64) -> bool {
        let Some(bit) = 1u64.checked_shl(param) else {
            return false;
        };
        let slot = &mut self.previous.get_or_insert_with(|| Box::new([0; 64]))[param as usize];
        let previous = if self.mask & bit == 0 { actual } else { *slot };
        *slot = wanted;
        self.mask |= bit;
        previous != wanted
    }
    pub(crate) fn resume(&mut self, param: u32, wanted: u64, changed: bool) -> i8 {
        if self.mask == 0 || param >= 64 || self.mask & (1u64 << param) == 0 {
            return 0;
        }
        self.forget(param);
        let ordinary = self.previous.as_ref().unwrap()[param as usize] != wanted;
        i8::from(ordinary) - i8::from(changed)
    }
    // The first write to an unknown slot costs one setter in both streams.
    // Keep the hypothetical ordinary value for the next draw or fallback.
    pub(crate) fn page(&mut self, param: u32, old: Option<u64>, base: u64, gpu: u64) -> i8 {
        if param >= 64 {
            return 0;
        }
        let ordinary = self.skip(param, old.unwrap_or(0), gpu);
        i8::from(ordinary) - i8::from(old != Some(base))
    }
    pub(crate) fn page_savings(&mut self, param: u32, old: Option<u64>, base: u64, gpu: u64) -> u64 {
        match self.page(param, old, base, gpu) {
            1 => 1,
            -1 => {
                STATS[7].fetch_add(1, Relaxed);
                0
            }
            _ => 0,
        }
    }
    #[inline]
    pub(crate) fn setter(&mut self, param: u32, wanted: u64, changed: bool) {
        match self.resume(param, wanted, changed) {
            1 => {
                STATS[6].fetch_add(1, Relaxed);
            }
            -1 => {
                STATS[7].fetch_add(1, Relaxed);
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Selection {
    mask: u16,
    pub(super) biased: bool,
    pub(super) pages: bool,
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
        let biased = matches!(mode, Mode::Biased | Mode::BiasedCommon | Mode::Joint | Mode::Pages);
        if (!biased && !matches!(mode, Mode::Fed | Mode::SlotZero | Mode::Common))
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
        (n >= 2 && widths.iter().sum::<u32>() + n <= 64).then_some(Self {
            mask,
            heap,
            limit,
            biased,
            pages: mode == Mode::Pages,
        })
    }
    fn wanted(mode: Mode, slot: u8, entry: u32) -> bool {
        match mode {
            Mode::Fed | Mode::Biased => true,
            Mode::SlotZero => slot == 0,
            Mode::Common | Mode::BiasedCommon | Mode::Joint | Mode::Pages => {
                slot == 0 && matches!(entry, 50 | 55)
            }
            _ => false,
        }
    }
    pub(super) fn registers(self) -> SmallVec<[u8; 8]> {
        (0..16)
            .filter(|&i| self.mask & (1 << i) != 0)
            .map(|i| emit::PROMOTED_SRV_BASE + i)
            .collect()
    }

    // A root VA can stay physically set through draws where the projected
    // program no longer uses it. A GPU write to that resource followed by
    // fallback to the same VA must not inherit a static-data promise.
    pub(super) fn prepare_root(
        self,
        stage: &Stage,
        params: &mut [D3D12_ROOT_PARAMETER1],
    ) -> Option<()> {
        let mut chosen = 0;
        for &(i, _, _, _, param) in &stage.promoted_srvs {
            let bit = 1u16.checked_shl(i.into())?;
            if self.mask & bit == 0 {
                continue;
            }
            let entry = params.get_mut(param as usize)?;
            if entry.ParameterType != D3D12_ROOT_PARAMETER_TYPE_SRV
                || entry.ShaderVisibility != D3D12_SHADER_VISIBILITY_PIXEL
            {
                return None;
            }
            // SAFETY: checked the active union member immediately above.
            let d = unsafe { &mut entry.Anonymous.Descriptor };
            if d.RegisterSpace != emit::ROOT_CBV_SPACE
                || d.ShaderRegister != u32::from(emit::PROMOTED_SRV_BASE + i)
            {
                return None;
            }
            d.Flags = D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE;
            chosen |= bit;
        }
        (chosen == self.mask).then_some(())
    }
    pub(super) fn current(self) -> bool {
        self.limit == emit::view_heap_limit() && self.heap == emit::heap_view_slot()
    }
}

/// Mesh table data occupies the end of the first block. The pixel
/// block and its raw suffix follow, each with an independent address.
pub(crate) struct Table {
    pub(crate) first: usize,
    pub(crate) entries: Box<[(u8, u32)]>,
    pub(crate) width: u32,
}

impl Table {
    pub(super) fn new(
        first: usize,
        widths: [u32; 2],
        width: u32,
        entries: &[(u8, u32)],
    ) -> Option<Box<Self>> {
        if first < 3
            || first > 64
            || first.next_multiple_of(4) != widths[0] as usize
            || !(1..=6).contains(&entries.len())
            || (first + entries.len()).next_multiple_of(4) != width as usize
            || width > emit::stage_root_cap(larp_shader::HwStage::Ms)
            || widths[1] == 0
            || widths[1] % 4 != 0
            || width.checked_add(widths[1])?.checked_add(2)? > 64
            || entries
                .iter()
                .enumerate()
                .any(|(i, k)| entries[..i].contains(k))
        {
            return None;
        }
        Some(Box::new(Self {
            first,
            entries: entries.into(),
            width,
        }))
    }
}

pub(crate) struct Alternate {
    pub(crate) pso: ID3D12PipelineState,
    pub(crate) unknown: IUnknown,
    selection: Selection,
    pub(crate) table: Option<Box<Table>>,
}
impl Alternate {
    pub(super) fn new(
        selection: Selection,
        pso: ID3D12PipelineState,
        table: Option<Box<Table>>,
    ) -> Option<Self> {
        let unknown = pso.cast().ok()?;
        STATS[0].fetch_add(1, Relaxed);
        Some(Self {
            pso,
            unknown,
            selection,
            table,
        })
    }
    pub(crate) fn pending(&self) -> Pending<'_> {
        Pending {
            alternate: self,
            table_ready: self.table.is_none(),
            seen: 0,
            valid: true,
            refusal: 2,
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
    pub(crate) table_ready: bool,
    seen: u16,
    valid: bool,
    refusal: usize,
    // Original VA for fallback and optional physical base for page mode.
    pub(crate) views: SmallVec<[(u32, u64, u64); 8]>,
    words: [u32; 16],
}
impl Pending<'_> {
    pub(crate) fn pages(&self) -> bool {
        self.alternate.selection.pages
    }
    pub(crate) fn wants(&self, i: u8) -> bool {
        i < 16 && self.alternate.selection.mask & (1 << i) != 0
    }

    pub(crate) fn resolve(
        &mut self,
        i: u8,
        param: u32,
        gpu: u64,
        offset: Option<u32>,
        bias: u32,
        heap_bound: bool,
        page: Option<Page>,
    ) {
        // Preserve each ordinary setter including short, cached, zero and
        // non-FED resolutions. No resolver may run a second time.
        let (base, offset) = if self.pages() {
            let proven = page.and_then(|p| page_offset(p, gpu, bias));
            (page.map_or(0, |p| p.base), proven)
        } else {
            (0, offset)
        };
        self.views.push((param, gpu, base));
        if self.valid && offset.is_none() {
            self.refusal = if self.pages() { 3 } else { usize::from(heap_bound) };
        }
        self.valid &= collect(
            self.alternate.selection.mask,
            &mut self.seen,
            &mut self.words,
            i,
            offset,
        );
        if self.valid && self.alternate.selection.biased {
            let rank = (self.alternate.selection.mask & ((1u16 << i) - 1)).count_ones() as usize;
            // The resolver may encounter the registers out of order.
            self.valid &= include_bias(&mut self.words[rank], bias);
        }
    }

    pub(crate) fn publish(&self, packet: &mut Write<'_>) -> bool {
        let selection = self.alternate.selection;
        let n = selection.mask.count_ones() as usize;
        let valid = self.table_ready
            && self.valid
            && self.seen == selection.mask
            && self.views.len() == n
            && selection.current()
            && packet.suffix(&self.words[..n]);
        if crate::cardzones::draws_by_pipeline() {
            STATS[if valid { 1 } else { 2 }].fetch_add(1, Relaxed);
            if valid {
                STATS[3].fetch_add(n as u64, Relaxed);
            } else {
                REFUSALS[if self.table_ready { self.refusal } else { 2 }].fetch_add(1, Relaxed);
            }
        }
        valid
    }
    pub(crate) fn record(&self, omitted: u64, changed: bool) {
        if !crate::cardzones::draws_by_pipeline() {
            return;
        }
        if omitted != 0 {
            STATS[4].fetch_add(omitted, Relaxed);
        }
        if changed {
            STATS[5].fetch_add(1, Relaxed);
        }
    }
}

fn page_offset(page: Page, gpu: u64, bias: u32) -> Option<u32> {
    let aligned = page.offset.checked_sub(bias)?;
    (page.base != 0 && page.base % 16 == 0 && aligned % 16 == 0
        && matches!(bias, 0 | 4 | 8 | 12)
        && page.base.checked_add(u64::from(aligned)) == Some(gpu)).then_some(aligned)
}

fn include_bias(aligned: &mut u32, bias: u32) -> bool {
    if *aligned % 16 != 0 || !matches!(bias, 0 | 4 | 8 | 12) {
        return false;
    }
    // The checked direct resolution includes the complete visible tail.
    // Alignment also guarantees the low four bits cannot carry.
    *aligned |= bias;
    true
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
    fn repeated_values_alternation_and_resume_match_an_ordinary_setter_stream() {
        let mut d = Comparison::default();
        for encoded in 0..4096u32 {
            d.reset();
            let (mut actual, mut ordinary) = (1u64, 1u64);
            let (mut measured, mut reference) = (0i32, 0i32);
            for i in 0..6 {
                let action = (encoded >> (2 * i)) & 3;
                let value = u64::from(action & 1) + 1;
                let skip = action >= 2;
                let changed = actual != value && !skip;
                reference += i32::from(ordinary != value) - i32::from(changed);
                ordinary = value;
                if skip {
                    measured += i32::from(d.skip(4, actual, value));
                } else {
                    measured += i32::from(d.resume(4, value, changed));
                    actual = value;
                }
                assert_eq!(measured, reference);
            }
        }
        d.reset();
        assert!(d.skip(63, 0, 16));
        d.forget(63);
        assert_eq!(d.resume(63, 16, true), 0);
    }

    #[test]
    fn joint_table_words_cannot_overwrite_inputs_or_escape_the_record() {
        let two = [(0, 11), (0, 4)];
        let table = Table::new(8, [8, 12], 12, &two).unwrap();
        assert_eq!((table.first, table.width), (8, 12));
        assert_eq!(table.entries.as_ref(), &two);
        assert!(Table::new(6, [8, 12], 8, &two).is_some());
        assert!(Table::new(8, [8, 12], 8, &two).is_none());
        assert!(Table::new(6, [12, 12], 8, &two).is_none());
        assert!(Table::new(8, [8, 52], 12, &two).is_none());
        assert!(Table::new(8, [8, 12], 12, &[two[0]; 2]).is_none());
        assert!(Table::new(8, [8, 12], 8, &[]).is_none());
        assert!(Table::new(usize::MAX, [8, 12], 12, &two).is_none());
    }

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
            biased: false,
            pages: false,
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
    fn prebiased_offsets_preserve_the_original_low_bits_once() {
        for top in [0, 16, 0x1_0000, 0xffff_fff0] {
            for bias in 0..=16 {
                let mut word = top;
                let ok = include_bias(&mut word, bias);
                assert_eq!(ok, bias < 16 && bias % 4 == 0);
                assert_eq!(word, if ok { top + bias } else { top });
                if ok && bias != 0 {
                    assert!(!include_bias(&mut word, bias));
                }
            }
        }
    }

    #[test]
    fn page_words_follow_register_order_and_include_the_original_bias_once() {
        let mask = 0x9020;
        let mut seen = 0;
        let mut words = [0; 16];
        for (i, bias, start) in [(15, 12, 48), (5, 4, 0), (12, 8, 32)] {
            let p = Page { base: 256, offset: start + bias };
            let gpu = p.base + u64::from(start);
            assert!(collect(mask, &mut seen, &mut words, i, page_offset(p, gpu, bias)));
            let rank = (mask & ((1 << i) - 1)).count_ones() as usize;
            assert!(include_bias(&mut words[rank], bias));
            assert_eq!(p.base + u64::from(words[rank]), gpu + u64::from(bias));
            assert_eq!(page_offset(p, gpu + 16, bias), None);
            assert_eq!(page_offset(p, gpu, 0), None);
            assert_eq!(page_offset(Page { base: 0, ..p }, start.into(), bias), None);
        }
        assert_eq!(seen, mask);
        assert_eq!(words[..3], [4, 40, 60]);
        assert_eq!(page_offset(Page { base: u64::MAX - 15, offset: 16 }, 0, 0), None);
    }

    #[test]
    fn page_and_ordinary_writes_are_accounted_across_partial_fallback_and_reset() {
        let mut d = Comparison::default();
        for seq in 0..4096u32 {
            d.reset();
            let (mut physical, mut ordinary) = (None, None);
            let (mut expected, mut reported) = (0, 0);
            for step in 0..6 {
                let code = (seq >> (2 * step)) & 3;
                let gpu = [272, 288, 288, 528][code as usize];
                let target = if code == 2 { gpu } else { gpu & !255 };
                let changed = physical != Some(target);
                expected += i32::from(ordinary != Some(gpu)) - i32::from(changed);
                reported += i32::from(if code == 2 {
                    d.resume(1, gpu, changed)
                } else {
                    d.page(1, physical, target, gpu)
                });
                assert_eq!(expected, reported);
                physical = Some(target);
                ordinary = Some(gpu);
            }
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
            packing: None,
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
