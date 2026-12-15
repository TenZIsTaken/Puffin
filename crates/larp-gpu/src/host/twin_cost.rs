//! Recording-side counters for LARP_CARD_TIMES=stats. Count the logical
//! payload of each Copy* command once, excluding row padding. Stencil
//! passes through a staging buffer, so it incurs two transfers. Depth
//! plane draws have their own texel counter and are never counted as copies.

use crate::barriers::WHOLE;
use crate::resource::Twin;
use std::sync::Mutex;
use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R8_TYPELESS, DXGI_FORMAT_R16_TYPELESS, DXGI_FORMAT_R32_TYPELESS,
};

#[cfg(test)]
mod device;

#[derive(Default, Debug, PartialEq)]
struct Transfers {
    commands: u64,
    bytes: u64,
}

#[derive(Default)]
struct Totals {
    depth_in: Transfers,
    depth_out: Transfers,
    stencil_in: Transfers,
    stencil_out: Transfers,
    compute_bytes: u64,
    covered: u64,
    covered_bytes: u64,
    trimmed: u64,
    trimmed_bytes: u64,
    paired_out: Transfers,
    plane_draws: u64,
    plane_texels: u64,
    unknown: u64,
}

static TOTALS: Mutex<Option<Totals>> = Mutex::new(None);

fn record(update: impl FnOnce(&mut Totals)) {
    let mut totals = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
    update(totals.get_or_insert_with(Default::default));
}

fn texels(desc: &D3D12_RESOURCE_DESC, [mip, mips, _, slices, _, _]: [u32; 6]) -> u64 {
    let one: u64 = (mip..mip + mips)
        .map(|level| (desc.Width >> level).max(1) * u64::from((desc.Height >> level).max(1)))
        .sum();
    one * u64::from(slices)
}

pub(super) fn draw(depth: &D3D12_RESOURCE_DESC, range: [u32; 6]) {
    let pixels = texels(depth, range);
    record(|t| {
        t.plane_draws += u64::from(range[1]) * u64::from(range[3]);
        t.plane_texels += pixels;
    });
}

/// Input copies run from a depth texture into its UAV twin. Output copies
/// run in the opposite direction. An omitted range means the existing
/// synchronization tracker proved all texels identical.
pub(super) fn copy(
    twin: &Twin,
    shape: [u32; 3],
    requested: [u32; 6],
    selected: Option<[u32; 6]>,
    input: bool,
    compute: bool,
) {
    // SAFETY: the list holds this twin while the copy is considered.
    let desc = unsafe { twin.colour.texture.GetDesc() };
    let stencil = twin.through.is_some();
    let bytes = match (stencil, desc.Format) {
        (false, DXGI_FORMAT_R16_TYPELESS) => 2,
        (false, DXGI_FORMAT_R32_TYPELESS) => 4,
        (true, DXGI_FORMAT_R8_TYPELESS) => 2, // two legs at one byte each
        _ => return record(|t| t.unknown += 1),
    };
    let Some(wanted) = super::plane_range(requested, shape) else {
        return record(|t| t.unknown += 1);
    };
    let original = texels(&desc, wanted) * bytes;
    let Some(selected) = selected else {
        return record(|t| {
            t.covered += 1;
            t.covered_bytes += original;
        });
    };
    let Some(actual) = super::plane_range(selected, shape) else {
        return record(|t| t.unknown += 1);
    };
    let transferred = texels(&desc, actual) * bytes;
    let regions = u64::from(actual[1]) * u64::from(actual[3]);
    let commands = if stencil {
        2 * regions
    } else if selected == WHOLE {
        1
    } else {
        regions
    };
    // Only these output transfers can potentially share the direct-list
    // pass that writes the depth plane. The PSO and device still matter.
    let paired = stencil && twin.plane.is_some() && !compute && !input && actual[4..] == [0, 2];
    record(|t| {
        let destination = match (stencil, input) {
            (true, true) => &mut t.stencil_in,
            (true, false) => &mut t.stencil_out,
            (false, true) => &mut t.depth_in,
            (false, false) => &mut t.depth_out,
        };
        destination.bytes += transferred;
        destination.commands += commands;
        if paired {
            t.paired_out.bytes += transferred;
            t.paired_out.commands += commands;
        }
        if compute {
            t.compute_bytes += transferred;
        }
        if transferred < original {
            t.trimmed += 1;
            t.trimmed_bytes += original - transferred;
        }
    });
}

pub(super) fn report(frames: u64) {
    let t = TOTALS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default();
    tracing::info!(
        frames,
        depth_in = t.depth_in.commands,
        depth_in_bytes = t.depth_in.bytes,
        depth_out = t.depth_out.commands,
        depth_out_bytes = t.depth_out.bytes,
        stencil_in = t.stencil_in.commands,
        stencil_in_bytes = t.stencil_in.bytes,
        stencil_out = t.stencil_out.commands,
        stencil_out_bytes = t.stencil_out.bytes,
        compute_bytes = t.compute_bytes,
        covered = t.covered,
        covered_bytes = t.covered_bytes,
        trimmed = t.trimmed,
        trimmed_bytes = t.trimmed_bytes,
        paired_out = t.paired_out.commands,
        paired_out_bytes = t.paired_out.bytes,
        plane_draws = t.plane_draws,
        plane_texels = t.plane_texels,
        unknown = t.unknown,
        "depth twin recording traffic"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn array_mip_traffic_includes_the_selected_slices_once() {
        let d = D3D12_RESOURCE_DESC {
            Width: 17,
            Height: 7,
            ..Default::default()
        };
        assert_eq!(texels(&d, [0, 1, 2, 3, 0, 2]), 17 * 7 * 3);
        assert_eq!(texels(&d, [1, 4, 0, 2, 1, 1]), 2 * (8 * 3 + 4 + 2 + 1));
    }
}
