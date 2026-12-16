//! Prove the original IA views can serve the two exact same-list draws.
//! A recording-time CPU read cannot establish the execution-time indices.
//! For indexed draws require a safe vertex for every representable index.
use super::*;
use crate::draw::{IndexView, VertexView, vertex_input_slots};
use crate::pipeline::host::Input;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::draw) enum Draw {
    Direct([u32; 4]),
    Indexed {
        count: u32,
        instances: u32,
        first: u32,
        base: i32,
        first_instance: u32,
    },
}

impl Draw {
    /// Keep the title and host topology intact. The observed strip starts
    /// a fresh primitive with vertices 3, 4, 5. No strip continuation,
    /// index/restart interpretation or conversion to a triangle list.
    pub(super) fn supported(self, title: u32, host: Option<u32>) -> bool {
        host == Some(title) && match title {
            4 => self.triangle(),
            5 => self == Self::Direct([3, 1, 3, 0]),
            _ => false,
        }
    }

    pub(super) fn triangle(self) -> bool {
        matches!(
            self,
            Self::Direct([3, 1, ..]) | Self::Indexed { count: 3, instances: 1, .. }
        )
    }

    /// # Safety
    /// The open list has the original IA bindings, topology, compatible PSO
    /// and roots. Only the RTV and grading parameters can differ.
    pub(super) unsafe fn issue(self, list: &ID3D12GraphicsCommandList) {
        // SAFETY: the caller preserves the original inputs and exact arguments.
        unsafe {
            match self {
                Self::Direct([count, instances, first, first_instance]) => {
                    list.DrawInstanced(count, instances, first, first_instance)
                }
                Self::Indexed { count, instances, first, base, first_instance } => {
                    list.DrawIndexedInstanced(count, instances, first, base, first_instance)
                }
            }
        }
    }

    fn check(self, capacity: u32, index: Option<(IndexView, u64)>) -> Result<Evidence, &'static str> {
        if !self.triangle() || capacity < 3 {
            return Err("expected a single triangle and at least three vertices");
        }
        let index = match (self, index) {
            (Self::Direct([count, _, first, _]), None) => {
                if first.checked_add(count).is_none_or(|end| end > capacity) {
                    return Err("vertex range outside the bound layout");
                }
                None
            }
            (Self::Indexed { count, first, base, .. }, Some((view, gpu))) => {
                let (width, last) = match view.format {
                    57 => (2u32, u16::MAX as u32), // R16_UINT
                    42 => (4u32, u32::MAX),         // R32_UINT
                    _ => return Err("unsupported index format"),
                };
                if gpu == 0
                    || view.address == 0
                    || !gpu.is_multiple_of(u64::from(width))
                    || !view.address.is_multiple_of(u64::from(width))
                    || !view.size.is_multiple_of(width)
                    || first.checked_add(count).is_none_or(|end| end > view.size / width)
                {
                    return Err("unaligned or out-of-bounds index view");
                }
                // Never infer that a 3-index draw uses indices 0,1,2. Negative
                // bases and R32 cannot be proved against every possible word.
                if u32::try_from(base).ok().and_then(|n| n.checked_add(last))
                    .is_none_or(|n| n >= capacity)
                {
                    return Err("unproven execution-time indexed vertex range");
                }
                Some((view.format, view.size))
            }
            _ => return Err("index binding mismatch"),
        };
        Ok(Evidence { draw: self, capacity, index })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Evidence {
    draw: Draw,
    capacity: u32,
    index: Option<(u32, u32)>,
}

impl Evidence {
    pub(super) fn describe(&self, out: &mut String) -> std::fmt::Result {
        match self.draw {
            Draw::Direct(args) => writeln!(out, "draw_kind=direct\ndraw={args:?}")?,
            Draw::Indexed { count, instances, first, base, first_instance } => {
                writeln!(out, "draw_kind=indexed\ndraw=[{count}, {instances}, {first}, {base}, {first_instance}]")?;
            }
        }
        writeln!(out, "vertex_capacity={}", self.capacity)?;
        if let Some((format, bytes)) = self.index {
            writeln!(out, "index_format={format}\nindex_bytes={bytes}")?;
        }
        Ok(())
    }
}

fn vertex_capacity(
    slots: u32,
    layout: &[Input],
    mut binding: impl FnMut(usize) -> Option<(VertexView, u64)>,
) -> Option<u32> {
    // HostPipeline::inputs keeps per-vertex elements only. A D3D12 input
    // slot has a single classification. Require every slot to be present
    // here so FirstInstance is irrelevant to all input addresses.
    if slots == 0 || layout.is_empty() || layout.len() > 32
        || layout.iter().any(|i| i.per_instance || i.slot >= 32 || slots & (1 << i.slot) == 0)
    {
        return None;
    }
    let mut capacity = u32::MAX;
    for slot in vertex_input_slots(slots) {
        let (view, gpu) = binding(slot)?;
        if view.address == 0 || gpu == 0 || !(1..=2048).contains(&view.stride) {
            return None;
        }
        let mut extent = 0;
        for element in layout.iter().filter(|e| e.slot == slot as u32) {
            let (bytes, 1) = crate::resource::element(element.format)? else { return None };
            let align = bytes.min(4);
            if !view.address.is_multiple_of(align)
                || !gpu.is_multiple_of(align)
                || !u64::from(element.offset).is_multiple_of(align)
                || !u64::from(view.stride).is_multiple_of(align)
            {
                return None;
            }
            extent = extent.max(element.offset.checked_add(u32::try_from(bytes).ok()?)?);
        }
        if extent == 0 || extent > view.stride {
            return None;
        }
        // The last record need not include padding after its final element.
        capacity = capacity.min((view.size.checked_sub(extent)? / view.stride).checked_add(1)?);
    }
    Some(capacity)
}

// This is the particular Arc recorded by State::input_buffers. Its refresh
// or hold on this list already protects the backing store through retirement.
// Never consult a new guest address lookup or map a GPU-written index buffer.
fn bound(
    binding: &(bool, std::sync::Arc<crate::shadow::Shadow>, u64, u64),
    address: u64,
    length: u32,
) -> Option<u64> {
    let (_, shadow, start, size) = binding;
    if address == 0 || length == 0 || address != *start || u64::from(length) != *size {
        return None;
    }
    address.checked_add(*size)?;
    let offset = shadow.offset_in(address)?;
    let end = offset.checked_add(*size)?;
    if end > shadow.span().1 || end > shadow.host_shape().0 {
        return None;
    }
    // SAFETY: the Arc retains the actual D3D12 buffer for this host binding.
    let host = unsafe { shadow.buffer.GetGPUVirtualAddress() };
    let gpu = host.checked_add(offset)?;
    gpu.checked_add(*size)?;
    (host != 0 && host == shadow.gpu(shadow.span().0)).then_some(gpu)
}

pub(super) fn inputs(
    state: &State,
    list: &HostList,
    pipeline: &HostPipeline,
    draw: Draw,
) -> Result<Evidence, &'static str> {
    let refresh = list.refresh_key();
    let seq = crate::descriptor::stage::seq();
    let frame = crate::frame::current();
    if state.input_vertex != Some((refresh, seq, frame, pipeline.slots)) {
        return Err("uncertain vertex binding generation");
    }
    let mut views = state.input_copies.iter().filter(|c| !c.0);
    let capacity = vertex_capacity(pipeline.slots, &pipeline.inputs, |slot| {
        let view = *state.vertex.get(slot)?;
        let gpu = bound(views.next()?, view.address, view.size)?;
        Some((view, gpu))
    }).ok_or("unknown vertex layout, buffer or bounds")?;
    if views.next().is_some() {
        return Err("extra vertex binding");
    }
    let index = if matches!(draw, Draw::Indexed { .. }) {
        if state.input_index != Some((refresh, seq, frame, 0)) {
            return Err("uncertain index binding generation");
        }
        let mut views = state.input_copies.iter().filter(|c| c.0);
        let view = state.index;
        let gpu = views.next().and_then(|v| bound(v, view.address, view.size))
            .ok_or("unknown index buffer")?;
        if views.next().is_some() {
            return Err("extra index binding");
        }
        Some((view, gpu))
    } else {
        None
    };
    draw.check(capacity, index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn indexed(first: u32, base: i32) -> Draw {
        Draw::Indexed { count: 3, instances: 1, first, base, first_instance: u32::MAX }
    }

    fn index() -> IndexView {
        IndexView { address: 4096, size: 14, format: 57 }
    }

    #[test]
    fn offset_strip_requires_the_original_topology_and_complete_vertex_span() {
        let exact = Draw::Direct([3, 1, 3, 0]);
        assert!(exact.supported(5, Some(5)));
        assert!(exact.check(6, None).is_ok());
        assert!(exact.check(5, None).is_err());
        for (title, host) in [(5, None), (5, Some(4)), (4, Some(5)), (6, Some(6))] {
            assert!(!exact.supported(title, host));
        }
        for args in [[3, 1, 0, 0], [3, 1, 3, 1], [3, 2, 3, 0], [4, 1, 3, 0]] {
            assert!(!Draw::Direct(args).supported(5, Some(5)));
        }
        assert!(!indexed(3, 0).supported(5, Some(5)));
        assert!(indexed(3, 0).supported(4, Some(4)));
    }

    #[test]
    fn direct_checks_the_whole_range_and_serializes_real_offsets() {
        let exact = Draw::Direct([3, 1, 19, u32::MAX]);
        let mut header = String::new();
        exact.check(22, None).unwrap().describe(&mut header).unwrap();
        assert_eq!(
            header,
            "draw_kind=direct\ndraw=[3, 1, 19, 4294967295]\nvertex_capacity=22\n"
        );
        assert!(exact.check(21, None).is_err());
        assert!(exact.check(22, Some((index(), 128))).is_err());
        assert!(Draw::Direct([3, 1, u32::MAX, 1]).check(u32::MAX, None).is_err());
        for args in [[0, 1, 0, 0], [6, 1, 0, 0], [3, 0, 0, 0], [3, 2, 0, 0]] {
            assert!(!Draw::Direct(args).triangle());
        }
    }

    #[test]
    fn indexed_requires_every_possible_word_to_fit() {
        let bound = Some((index(), 8192));
        let mut header = String::new();
        indexed(4, 7).check(65543, bound).unwrap().describe(&mut header).unwrap();
        assert_eq!(header, "draw_kind=indexed\ndraw=[3, 1, 4, 7, 4294967295]\n\
            vertex_capacity=65543\nindex_format=57\nindex_bytes=14\n");
        assert!(indexed(4, 7).check(65542, bound).is_err());
        assert!(indexed(4, -1).check(u32::MAX, bound).is_err());
        assert!(indexed(4, 0).check(65536, bound).is_ok());
        assert!(indexed(4, 0).check(65536, None).is_err());
        assert!(indexed(5, 0).check(65536, bound).is_err());
        assert!(indexed(u32::MAX, 0).check(65536, bound).is_err());
        let r32 = Some((IndexView { format: 42, size: 28, ..index() }, 128));
        for base in [0, 1, i32::MAX] {
            assert_eq!(indexed(4, base).check(u32::MAX, r32),
                       Err("unproven execution-time indexed vertex range"));
        }
        for bad in [
            (IndexView { format: 56, ..index() }, 128),
            (IndexView { size: 15, ..index() }, 128),
            (IndexView { address: 1, ..index() }, 128),
            (index(), 129),
        ] {
            assert!(indexed(4, 0).check(u32::MAX, Some(bad)).is_err());
        }
    }

    fn element(slot: u32, offset: u32, format: u32) -> Input {
        Input { slot, offset, format, per_instance: false }
    }

    #[test]
    fn capacity_takes_the_last_element_of_every_slot_and_allows_unpadded_tail() {
        let layout = [element(0, 0, 16), element(0, 12, 41), element(4, 4, 16)];
        let mut views = [
            VertexView { address: 256, stride: 20, size: 20 * 17 + 16 },
            VertexView { address: 512, stride: 32, size: 32 * 12 + 12 },
        ];
        let read = |views: &[VertexView; 2]| vertex_capacity(17, &layout, |slot| {
            Some((views[usize::from(slot == 4)], 4096))
        });
        assert_eq!(read(&views), Some(13));
        views[1].size -= 1;
        assert_eq!(read(&views), Some(12));
        views[1].size = 8192;
        assert_eq!(read(&views), Some(18));
        views[0].size -= 1;
        assert_eq!(read(&views), Some(17));
        views[0].size = 15;
        assert_eq!(read(&views), None);
    }

    #[test]
    fn missing_slot_instance_data_bad_stride_or_unknown_format_fail_closed() {
        let view = VertexView { address: 4096, stride: 16, size: 4096 };
        let binding = |_| Some((view, 256));
        let layout = [element(0, 0, 16)];
        assert_eq!(vertex_capacity(1, &layout, binding), Some(256));
        assert_eq!(vertex_capacity(3, &layout, binding), None);
        assert_eq!(vertex_capacity(1, &layout, |_| None), None);
        assert_eq!(vertex_capacity(1, &layout, |_| Some((view, 257))), None);
        for stride in [0, 4, 15, 4096] {
            assert_eq!(vertex_capacity(1, &layout, |_| Some((VertexView { stride, ..view }, 128))), None);
        }
        for bad in [
            element(0, 0, 0), element(0, 0, 71), element(1, 0, 16), element(32, 0, 16),
            element(0, u32::MAX - 3, 16), element(0, 2, 16),
            Input { per_instance: true, ..element(0, 0, 16) },
        ] {
            assert_eq!(vertex_capacity(1, &[bad], binding), None);
        }
    }
}
