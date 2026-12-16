//! One inline graphics root parameter, no list upload and no extra CBV.
//! Compile the destinations once. At record time input words already
//! contain the exact same table, index, shift and zero patches as usual.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Run {
    source: u8,
    target: u8,
    len: u8,
}

pub(super) struct Packing {
    pub(super) width: u32,
    runs: [Box<[Run]>; 2],
    bias: [Option<(u8, u8)>; 2],
}

impl Packing {
    fn new(widths: [u32; 2], width: u32, moves: [&[(u8, u8)]; 2]) -> Option<Self> {
        let ordinary = widths[0].checked_add(widths[1])?;
        if ordinary > 64 || width == 0 || width >= ordinary || width % 4 != 0
            || widths.iter().any(|n| *n == 0 || n % 4 != 0)
        {
            return None;
        }
        let mut used = 0u64;
        let mut result = [Vec::<Run>::new(), Vec::<Run>::new()];
        for (stage, rows) in moves.into_iter().enumerate() {
            let mut prior = None;
            if rows.is_empty() { return None; }
            for &(src, dst) in rows {
                if u32::from(src) >= widths[stage] || u32::from(dst) >= width
                    || prior.is_some_and(|prev| src <= prev) || used & (1 << dst) != 0
                {
                    return None;
                }
                prior = Some(src);
                used |= 1 << dst;
                let runs = &mut result[stage];
                if let Some(last) = runs.last_mut()
                    && src == last.source + last.len && dst == last.target + last.len
                {
                    last.len += 1;
                } else {
                    runs.push(Run { source: src, target: dst, len: 1 });
                }
            }
        }
        if used >> (width - 4) == 0 { return None; }
        Some(Self { width, runs: result.map(Vec::into_boxed_slice), bias: [None; 2] })
    }

    fn install(&mut self, stage: usize, zero: u32, dst: u8, row: u8) -> Option<()> {
        // The shader reader proves that this exact field occurs only as
        // the dynamic row origin. Never patch a sibling stage or padding.
        let maps = self.runs.get(stage)?.iter().any(|r| {
            let Some(i) = dst.checked_sub(r.target) else { return false };
            i < r.len && u32::from(r.source + i) == zero
        });
        if !maps || row == 0 || u32::from(row) >= self.width / 4 || self.bias[stage].is_some() {
            return None;
        }
        self.bias[stage] = Some((dst, row));
        Some(())
    }

    pub(super) fn fill(&self, stage: usize, src: &[u32], target: &mut [u32]) {
        for run in &self.runs[stage] {
            let (i, j, n) = (run.source as usize, run.target as usize, run.len as usize);
            target[j..j+n].copy_from_slice(&src[i..i+n]);
        }
        if let Some((dst, row)) = self.bias[stage] {
            target[usize::from(dst)] = u32::from(row);
        }
    }

    pub(super) fn signature(
        &self, layout: &Layout, params: &[D3D12_ROOT_PARAMETER1],
    ) -> Option<Vec<D3D12_ROOT_PARAMETER1>> {
        // Layout already checked both ordinary b0s and remapped every
        // other parameter in order. Only the joint parameter narrows.
        let mut out = layout.params(params, Mode::Inline)?;
        out[0].Anonymous.Constants.Num32BitValues = self.width;
        let total = root_param_dwords(params).checked_sub(layout.widths.iter().sum())?
            .checked_add(self.width)?;
        (root_param_dwords(&out) == total && total <= emit::ROOT_SIGNATURE_DWORDS).then_some(out)
    }
}

#[derive(Clone)]
pub(super) struct Siblings {
    pub(super) plan: Arc<Packing>,
    pub(super) code: [Dxil; 2],
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub(super) struct Identity {
    relative: bool,
    mode: TranslationMode,
    container: [u8; 32],
    original: [u8; 32],
}

pub(super) struct Slot {
    owners: [Weak<Translated>; 2],
    compiled: OnceLock<Option<Siblings>>,
}

pub(super) fn compile(
    stages: [&Stage; 2], selected: [&[u8]; 2], widths: [u32; 2], relative: bool,
) -> Option<Siblings> {
    let identity = std::array::from_fn(|i| Identity {
        relative,
        mode: stages[i].translated().mode,
        container: *blake3::hash(&stages[i].shader.container).as_bytes(),
        original: *blake3::hash(selected[i]).as_bytes(),
    });
    let make = || {
        let inspect = |i: usize| {
            let stage = stages[i];
            let t = stage.translated();
            t.mode.scoped(|| emit::inspect_inline(&stage.shader.container, &t.host, selected[i]))
        };
        let choose = if relative { emit::pack_inline_relative } else { emit::pack_inline };
        let layout = choose(&inspect(0)?, &inspect(1)?)?;
        if layout.widths() != widths { return None; }
        let mut plan = Packing::new(widths, layout.width(), [layout.moves(0), layout.moves(1)])?;
        for (i, stage) in stages.iter().enumerate() {
            if let Some((dst, row)) = layout.bias(i) {
                if !relative { return None; }
                let mut roots = stage.translated().host.user_data.iter().filter(|w| {
                    w.root == larp_shader::RootType::Other(emit::USER_ZERO) && w.slot == 0 && w.dword == 0
                });
                let zero = roots.next()?.index;
                if roots.next().is_some() { return None; }
                plan.install(i, zero, dst, row)?;
            }
        }
        let plan = Arc::new(plan);
        let sibling = |i: usize| -> Option<Dxil> {
            let stage = stages[i];
            let t = stage.translated();
            let bytes = t.mode.scoped(|| {
                emit::packed_inline_stage(&stage.shader.container, &t.host, selected[i], &layout)
            })?;
            (!bytes.is_empty()).then(|| bytes.into())
        };
        Some(Siblings { plan, code: [sibling(0)?, sibling(1)?] })
    };
    let slot = {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = cache.packed.get(&identity) {
            if (0..2).any(|i| !std::ptr::eq(existing.owners[i].as_ptr(), stages[i].translated())) {
                drop(cache);
                return make();
            }
            existing.clone()
        } else {
            if cache.entries.len() + cache.packed.len() >= KEYS {
                drop(cache);
                return make();
            }
            let slot = Arc::new(Slot {
                owners: stages.map(|s| Arc::downgrade(&s.plan.translation)),
                compiled: OnceLock::new(),
            });
            cache.packed.insert(identity, slot.clone());
            slot
        }
    };
    slot.compiled.get_or_init(|| {
        let pair = make()?;
        let bytes = pair.code.iter().map(|v| v.len()).sum::<usize>();
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if cache.packed.get(&identity).is_some_and(|s| Arc::ptr_eq(s, &slot)) {
            if bytes <= LIMIT - cache.bytes {
                cache.bytes += bytes;
            } else {
                cache.packed.remove(&identity);
            }
        }
        Some(pair)
    }).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_root_is_packed_from_current_values_and_not_from_old_padding() {
        let moves = [&[(0, 4), (1, 5), (4, 0), (5, 1), (7, 7)][..], &[(1, 2), (3, 6)][..]];
        let packing = Packing::new([8, 4], 8, moves).unwrap();
        assert_eq!(packing.runs[0].len(), 3);
        let mut tmp = [0xffff_ffffu32; 66];
        let mut w = Write {
            gpu: 0, target: tmp[1..65].as_mut_ptr().cast(), widths: [8, 4],
            packing: Some(&packing), stage: 0, _list: std::marker::PhantomData,
        };
        assert!(!w.append(&[1, 2]));
        assert!(w.append(&[10,11,12,13,14,15,16,0]));
        assert!(w.append(&[20,21,22,0]));
        assert_eq!(w.finish(), Some(Publication::Inline(&[14,15,21,0,10,11,0,0])));
        assert_eq!(tmp[0], u32::MAX);
        assert!(tmp[9..].iter().all(|&v| v == u32::MAX));
    }

    #[test]
    fn relative_origin_can_only_replace_the_proven_local_bootstrap() {
        let mut p = Packing::new([8, 4], 8,
            [&[(0, 4), (1, 5), (7, 7)], &[(1, 2), (3, 6)]]).unwrap();
        for (i, src, dst, bias) in [(0, 7, 6, 1), (0, 7, 5, 1), (0, 7, 7, 2), (0, 7, 7, 0), (1, 3, 7, 1)] {
            assert_eq!(p.install(i, src, dst, bias), None);
        }
        p.install(1, 3, 6, 1).unwrap();
        assert_eq!(p.install(1, 3, 6, 1), None);
        let mut out = [0; 8];
        p.fill(0, &[3,4,5,6,7,8,9,0], &mut out);
        p.fill(1, &[21,22,23,0], &mut out);
        assert_eq!(out, [0,0,22,0,3,4,1,0]);
    }

    #[test]
    fn reject_duplicate_sources_overlaps_missing_stages_and_incomplete_rows() {
        let ms = &[(0, 0), (1, 1)][..];
        let ps = &[(0, 2), (1, 3)][..];
        for bad in [&[(0, 1)][..], &[(4, 2)], &[(0, 4)], &[(1, 2), (1, 3)], &[]] {
            assert!(Packing::new([4,4], 4, [ms, bad]).is_none());
        }
        for width in [0, 3, 5, 8, 64, u32::MAX] {
            assert!(Packing::new([4,4], width, [ms, ps]).is_none());
        }
        assert!(Packing::new([4,4], 4, [ms, ps]).is_some());
        assert!(Packing::new([4,8], 8, [ms, ps]).is_none());
    }
}
