//! Move a read to the immediately preceding command-list boundary only
//! with two independent witnesses. The recording prefix must leave the
//! entire backing alone. At actual submission, the selected subresources
//! must have a layout which admits both reads and *no writes*. No layout
//! change is issued. Concurrent readers keep their original access rights.

use super::{Area, Copy, HostList, Part, Plan, host, readable_layout, record_part};
use crate::resource::HostTexture;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

// A layout alone cannot distinguish a half-complete split. Keep only a
// bounded, monotonic negative filter for the lifetime of this opt-in probe.
// Hash collisions and recycled COM addresses can only refuse a capture.
// No retained title references, pointer dereferences or lock ordering.
struct Splits(Box<[AtomicU64]>);
static SPLITS: OnceLock<Splits> = OnceLock::new();

impl Splits {
    fn new() -> Self {
        Self((0..4096).map(|_| AtomicU64::new(0)).collect())
    }

    fn slot(&self, identity: usize) -> (&AtomicU64, u64) {
        let hash = (identity as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 46;
        (&self.0[hash as usize >> 6], 1u64 << (hash & 63))
    }

    fn mark(&self, identity: usize) {
        let (word, mask) = self.slot(identity);
        word.fetch_or(mask, Ordering::Release);
    }

    fn veto(&self, identity: usize) -> bool {
        let (word, mask) = self.slot(identity);
        word.load(Ordering::Acquire) & mask != 0
    }
}

pub(crate) fn note_split(t: &HostTexture) {
    SPLITS.get_or_init(Splits::new).mark(t.texture.as_raw() as usize);
}

pub(super) fn split_veto(t: &HostTexture) -> bool {
    SPLITS.get().is_some_and(|seen| seen.veto(t.texture.as_raw() as usize))
}

struct Request {
    list: (u64, usize),
    input: Option<usize>,
    owner: Arc<HostTexture>,
    parts: Vec<Part>,
    buffers: Vec<ID3D12Resource>,
    area: Area,
}

fn immutable(layout: Option<u32>) -> bool {
    // COMMON could cover writes, even via an untracked indexed view.
    // Read-only is required over the entire moved interval, not merely
    // at the edges. Compute-queue-specific layouts are ineligible.
    layout.is_some_and(|v| matches!(v, 1 | 19) && readable_layout(v))
}

fn refused_slice(
    subs: impl Iterator<Item = u32>,
    mut layout: impl FnMut(u32) -> Option<u32>,
) -> Option<(u32, Option<u32>)> {
    subs.map(|sub| (sub, layout(sub))).find(|&(_, value)| !immutable(value))
}

#[derive(Default)]
enum Decision {
    #[default]
    Pending,
    Failed(&'static str),
    Attached(ID3D12CommandList, ID3D12CommandAllocator),
}

#[derive(Default)]
pub(in crate::draw::fullscreen_capture) struct Prelude {
    reads: Vec<Request>,
    decision: Decision,
}

impl Prelude {
    pub(super) fn retain(&mut self, list: &HostList, plan: Plan) -> Vec<Copy> {
        let crate::descriptor::host::physical::Lease::Texture(owner) = plan.owner else {
            return Vec::new();
        };
        // Recheck the recording witness even if the submitted layout
        // changed to an admissible value since the original observation.
        if owner.rest().is_some()
            || !crate::poolheap::outside_pool(&owner.texture)
            || !list.capture_inherited_read(&owner)
            || self.reads.len() >= 24
            || plan.parts.is_empty()
            || plan.parts.len() != plan.outputs.len()
        {
            return Vec::new();
        }
        self.reads.push(Request {
            list: plan.list,
            input: plan.input,
            owner,
            parts: plan.parts,
            buffers: plan.outputs.iter().map(|out| out.buffer.clone()).collect(),
            area: plan.area,
        });
        plan.outputs
    }

    pub(in crate::draw::fullscreen_capture) fn failure(&self) -> Option<&'static str> {
        if self.reads.is_empty() {
            return None;
        }
        match &self.decision {
            Decision::Pending => Some("texture prelude not submitted"),
            Decision::Failed(reason) => Some(*reason),
            Decision::Attached(..) => None,
        }
    }

    /// Only the first actual submission may attach the list. Its COM
    /// resources, allocator and destinations remain in Pending through
    /// the recording's fence. A re-submit never runs this helper again.
    pub(in crate::draw::fullscreen_capture) fn attach(
        &mut self,
        list: &HostList,
    ) -> Option<ID3D12CommandList> {
        if self.reads.is_empty() || !matches!(self.decision, Decision::Pending) {
            return None;
        }
        let mut count = 0;
        let identity = (list.id(), list.list.as_raw() as usize);
        for read in &self.reads {
            if list.compute
                || read.list != identity
                || read.owner.rest().is_some()
                || split_veto(&read.owner)
                || !crate::poolheap::outside_pool(&read.owner.texture)
            {
                self.decision = Decision::Failed("texture prelude source identity");
                return None;
            }
            // The host submission lock excludes any other submitter.
            // Earlier lists (even folded ones) have applied their
            // layouts. This list's own entries have not yet run.
            if let Some((sub, layout)) = refused_slice(
                read.parts.iter().map(|part| part.sub),
                |sub| read.owner.layout_of(sub),
            ) {
                tracing::warn!(list = list.id(), input = ?read.input, sub, ?layout,
                    "fullscreen inherited texture not in read-only layout");
                self.decision = Decision::Failed("submitted texture layout not read-only");
                return None;
            }
            count += read.parts.len();
        }
        let Some((commands, allocator)) = record(&self.reads) else {
            self.decision = Decision::Failed("texture prelude could not record");
            return None;
        };
        tracing::info!(list = list.id(), inputs = self.reads.len(), subresources = count,
            "fullscreen inherited reads before title list");
        self.decision = Decision::Attached(commands, allocator);
        match &self.decision {
            Decision::Attached(commands, _allocator) => Some(commands.clone()),
            _ => None,
        }
    }
}

fn record(reads: &[Request]) -> Option<(ID3D12CommandList, ID3D12CommandAllocator)> {
    let device = &host::host()?.device;
    let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
    // SAFETY: fresh direct allocator, never reset or shared. A failure
    // abandons this diagnostic only. The caller owns the objects through
    // the original recording's normal completion fence.
    let allocator: ID3D12CommandAllocator = unsafe { device.CreateCommandAllocator(kind) }.ok()?;
    let cmd: ID3D12GraphicsCommandList =
        unsafe { device.CreateCommandList(0, kind, &allocator, None) }.ok()?;
    let enhanced: ID3D12GraphicsCommandList7 = cmd.cast().ok()?;
    // Full global barriers order writes by preceding lists and all later
    // work on this queue. The title already names each source as an SRV.
    // The extra commands neither write it nor alter its layout, so the
    // existing cross-queue read dependencies continue to suffice.
    crate::barriers::sync_on(&enhanced);
    for read in reads {
        for (part, buffer) in read.parts.iter().zip(&read.buffers) {
            record_part(&cmd, &read.owner.texture, part, buffer, read.area);
        }
    }
    crate::barriers::sync_on(&enhanced);
    // SAFETY: only the submitter owns this open recording.
    unsafe { cmd.Close() }.ok()?;
    Some((cmd.cast().ok()?, allocator))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_layout_excludes_copy_writable_and_srv_only_even_on_direct() {
        for layout in 0..=32 {
            assert_eq!(immutable(Some(layout)), matches!(layout, 1 | 19));
        }
        assert!(!immutable(None));
        assert!(!immutable(Some(u32::MAX)));
        for layout in [0, 18] {
            assert!(readable_layout(layout));
            assert!(!immutable(Some(layout)));
        }
    }

    #[test]
    fn inherited_array_requires_every_selected_subresource() {
        let subs = [2, 5, 8, 11];
        let mut layouts = [None; 12];
        for sub in subs {
            layouts[sub as usize] = Some(if sub % 2 == 0 { 1 } else { 19 });
        }
        assert_eq!(refused_slice(subs.into_iter(), |sub| layouts[sub as usize]), None);
        for sub in subs {
            for bad in [None, Some(3), Some(21), Some(0), Some(25)] {
                let mut changed = layouts;
                changed[sub as usize] = bad;
                assert_eq!(
                    refused_slice(subs.into_iter(), |i| changed[i as usize]),
                    Some((sub, bad)),
                );
            }
        }
    }

    #[test]
    fn split_history_cannot_reopen_a_resource_on_repeat_or_reuse() {
        let splits = Splits::new();
        assert!(!splits.veto(0));
        for key in (0..4096).map(|n| n * 256) {
            splits.mark(key);
            splits.mark(key);
        }
        for key in (0..4096).map(|n| n * 256) {
            assert!(splits.veto(key));
        }
        // Marking another resource never evicts an earlier veto.
        splits.mark(usize::MAX);
        assert!(splits.veto(0));
        assert!(splits.veto(usize::MAX));
    }
}
