//! Copy the exact host subresources visible through a physical SRV. The
//! caller proves current draw use, descriptor stability and separation
//! from every output before recording any plan. A descriptor alone does
//! not prove that a shader read (and its synchronization) is legal.
//!
//! Never transition a source. A predecessor recording can still be
//! unsubmitted, and another queue may concurrently read the same SRV.
//! A locally guessed before/after layout would not preserve those reads.
//! Only an explicit local barrier for each selected title subresource
//! can prove the inline layout. Untouched non-aliased inputs must instead
//! be checked and copied at the head of this recording at submission.
//! Only an actual read-only layout can take this path.

mod inherited;
pub(crate) use inherited::note_split;
pub(super) use inherited::Prelude;

use super::{Copy, HostList, readback};
use crate::descriptor::host::physical::{Lease, Published};
use crate::{barriers, host};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

const MAX_PADDED: u64 = 128 << 20;
const MAX_SLICES: u32 = 64;
const READ: u32 = (D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0
    | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0
    | D3D12_RESOURCE_STATE_COPY_SOURCE.0) as u32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Area {
    View,
    Texel,
}

#[derive(Debug)]
struct Region {
    shape: [u32; 3],
    first: u32,
    step: u32,
    slices: u32,
    extent: [u32; 3],
    byte_width: u32,
    format: i32,
}

impl Region {
    // SRV plane zero. For a volume the depth is part of the footprint,
    // never the array length or a multiplier in the subresource index.
    fn indices(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.slices).map(|n| self.first + n * self.step)
    }
}

fn region(d: &D3D12_RESOURCE_DESC, v: &[u32; 10], area: Area) -> Result<Region, &'static str> {
    let depth = d.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
    let flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET.0
        | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL.0
        | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0;
    let levels = u32::from(d.MipLevels);
    let layers = u32::from(d.DepthOrArraySize);
    let mip = v[4];
    if d.SampleDesc.Count != 1
        || d.SampleDesc.Quality != 0
        || d.Layout != D3D12_TEXTURE_LAYOUT_UNKNOWN
        || d.Flags.0 & !flags != 0
        || (depth && d.Flags != D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)
        || !(1..=16_384).contains(&d.Width)
        || !(1..=16_384).contains(&d.Height)
        || !(1..=2048).contains(&layers)
        || !(1..=15).contains(&levels)
        || mip >= levels
        || (v[5] != 1 && !(v[5] == u32::MAX && mip + 1 == levels))
        || v[2] != D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING
        || v[3] != 0
    {
        return Err("texture shape, flags or mip range");
    }
    let dim = v[1];
    let (start, count, slices, volume) = match d.Dimension {
        D3D12_RESOURCE_DIMENSION_TEXTURE1D
            if dim == D3D12_SRV_DIMENSION_TEXTURE1D.0 as u32
                && d.Height == 1
                && layers == 1
                && v[6..] == [0; 4] =>
        {
            (0, 1, 1, 1)
        }
        D3D12_RESOURCE_DIMENSION_TEXTURE2D
            if dim == D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32 && layers == 1 && v[6..] == [0; 4] =>
        {
            (0, 1, 1, 1)
        }
        D3D12_RESOURCE_DIMENSION_TEXTURE2D
            if dim == D3D12_SRV_DIMENSION_TEXTURE2DARRAY.0 as u32
                && v[8..] == [0; 2]
                && (1..=MAX_SLICES).contains(&v[7])
                && v[6].checked_add(v[7]).is_some_and(|n| n <= layers) =>
        {
            (v[6], v[7], layers, 1)
        }
        D3D12_RESOURCE_DIMENSION_TEXTURE3D
            if dim == D3D12_SRV_DIMENSION_TEXTURE3D.0 as u32
                && d.Width <= 2048
                && d.Height <= 2048
                && !depth
                && v[6..] == [0; 4] =>
        {
            (0, 1, 1, layers)
        }
        _ => return Err("texture dimension, plane, array range or LOD clamp"),
    };
    if area == Area::Texel
        && (dim != D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32
            || mip != 0
            || depth
            || !matches!(
                v[0],
                2 | 6
                    | 10
                    | 11
                    | 13
                    | 16
                    | 24
                    | 26
                    | 28
                    | 29
                    | 31
                    | 34
                    | 35
                    | 37
                    | 49
                    | 51
                    | 67
                    | 87
                    | 88
                    | 91
                    | 93
            ))
    {
        return Err("unsupported vertex texture XY texel");
    }

    // Typed float/snorm/unorm views on a matching typed or typeless
    // backing only. No casts across families, planar video, compression
    // or integer reinterpretation. R32G8X24 plane 0 is four bytes per
    // sample in a linear footprint. The stencil plane is never copied.
    let format = u32::try_from(d.Format.0).map_err(|_| "invalid texture format")?;
    let view = v[0];
    let bytes = match view {
        2 => 16,
        6 => 12,
        10 | 11 | 13 | 16 => 8,
        21 if depth && format == 19 => 4,
        24 | 26 | 28 | 29 | 31 | 34 | 35 | 37 | 41 | 67 | 87 | 88 | 91 | 93 => 4,
        49 | 51 | 54 | 56 | 58 => 2,
        61 | 63 | 65 => 1,
        _ => return Err("unsupported physical texture format"),
    };
    if (format != view && format != crate::resource::family(view))
        || (depth && !matches!((format, view), (19, 21) | (39, 41) | (53, 56)))
    {
        return Err("texture format family or depth mismatch");
    }
    // All factors are bounded above. A selected subresource index is
    // strictly below levels * slices; mip selection clamps each axis.
    Ok(Region {
        shape: [levels, slices, if view == 21 { 2 } else { 1 }],
        first: start * levels + mip,
        step: levels,
        slices: count,
        extent: if area == Area::Texel {
            [1; 3]
        } else {
            [d.Width as u32, d.Height, volume].map(|n| (n >> mip).max(1))
        },
        byte_width: bytes,
        format: d.Format.0,
    })
}

#[derive(Debug, PartialEq, Eq)]
struct Grid {
    row: usize,
    pitch: usize,
    rows: usize,
    padded: u64,
}

fn grid(
    r: &Region,
    fp: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    lines: u32,
    row_size: u64,
    required: u64,
) -> Option<Grid> {
    let f = fp.Footprint;
    let [width, height, depth] = r.extent;
    let row = u64::from(width).checked_mul(u64::from(r.byte_width))?;
    let pitch = u64::from(f.RowPitch);
    let rows = u64::from(height).checked_mul(u64::from(depth))?;
    let padded = pitch.checked_mul(rows)?;
    if fp.Offset != 0
        || [f.Width, f.Height, f.Depth] != r.extent
        || lines != height
        || row_size != row
        || pitch < row
        || f.RowPitch % D3D12_TEXTURE_DATA_PITCH_ALIGNMENT != 0
        || (r.shape[2] == 1 && f.Format.0 != r.format)
        || (r.shape[2] == 2 && !matches!(f.Format.0, 39 | 41))
        || padded > MAX_PADDED
        || required > padded
        || required < padded.checked_sub(pitch)?.checked_add(row)?
    {
        return None;
    }
    Some(Grid {
        row: row as usize,
        pitch: pitch as usize,
        rows: rows as usize,
        padded,
    })
}

// The caller records CopyBefore and CopyAfter global waits around the
// entire group, including these copies. This supplies the copy ordering
// even for an admissible COMMON access. Both possible queue-common and
// generic-read layouts must belong to graphics, not the compute queue.
fn readable_layout(layout: u32) -> bool {
    matches!(layout, 0 | 1 | 18 | 19)
        && barriers::holds(
            layout,
            barriers::ACCESS_SHADER_RESOURCE | barriers::ACCESS_COPY_SOURCE,
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Path {
    Inline,
    Inherited,
}

// A submitted snapshot at recording time is neither a positive nor a
// negative layout witness. Use the last local LayoutAfter for each slice.
// Only a backing with *no* local barriers may use the submission helper.
fn title_path(
    r: &Region,
    entries: &[([u32; 6], u32)],
) -> Result<Path, (u32, Option<u32>)> {
    let [mips, slices, planes] = r.shape;
    let count = mips.checked_mul(slices).and_then(|n| n.checked_mul(planes));
    let Some(count) = count.filter(|&n| n > 0 && r.slices > 0) else {
        return Err((r.first, None));
    };
    for &(range, _) in entries {
        let fits = |at: u32, n: u32, limit: u32| {
            n != 0 && at.checked_add(n).is_some_and(|end| end <= limit)
        };
        let valid = if range[1] == 0 {
            range[0] == u32::MAX || range[0] < count
        } else {
            fits(range[0], range[1], mips)
                && fits(range[2], range[3], slices)
                && fits(range[4], range[5], planes)
        };
        if !valid {
            return Err((r.first, None));
        }
    }
    for sub in r.indices() {
        if sub >= count {
            return Err((sub, None));
        }
        if !entries.is_empty() {
            let last = entries.iter().rev().find_map(|&(range, layout)| {
                barriers::subresource_in_range(r.shape, range, sub).then_some(layout)
            });
            if !last.is_some_and(readable_layout) {
                return Err((sub, last));
            }
        }
    }
    Ok(if entries.is_empty() { Path::Inherited } else { Path::Inline })
}

fn check(list: &HostList, owner: &Lease, r: &Region, input: Option<usize>) -> Result<Path, &'static str> {
    if list.compute || list.queries().open() {
        return Err("texture requires graphics outside queries");
    }
    match owner {
        Lease::Texture(t) => {
            if list.last_use(t) != Some(host::TEXTURE_READ) || t.shape() != r.shape {
                return Err("texture not a current host reader");
            }
            if inherited::split_veto(t) {
                return Err("texture may have a split barrier");
            }
            match t.rest() {
                // HostList::own_use returns the loaded handle to this
                // exact combined state when used via its current SRV.
                Some(READ) => Ok(Path::Inline),
                Some(_) => Err("texture legacy rest cannot prove copy source"),
                None => {
                    let entries = list.capture_local_layouts(t).ok_or("texture barrier identity")?;
                    let path = title_path(r, &entries).map_err(|(sub, layout)| {
                        tracing::warn!(list = list.id(), ?input, sub, ?layout, format = r.format,
                            "fullscreen local texture layout refused");
                        "texture layout cannot prove simultaneous copy read"
                    })?;
                    if path == Path::Inherited {
                        let isolated = crate::poolheap::outside_pool(&t.texture);
                        let untouched = list.capture_inherited_read(t);
                        if !isolated || !untouched || r.indices().any(|sub| t.layout_of(sub).is_none()) {
                            tracing::warn!(list = list.id(), ?input, isolated, untouched, format = r.format,
                                "fullscreen inherited texture prefix refused");
                            return Err("texture prefix cannot prove unchanged read");
                        }
                        tracing::info!(list = list.id(), ?input, slices = r.slices,
                            "fullscreen texture awaiting submitted layout");
                    }
                    Ok(path)
                }
            }
        }
        Lease::Event(e)
            if e.made().is_some()
                && e.rest().0 as u32 == READ
                && e.ready()
                && host::finished() != u64::MAX
                && e.settled() =>
        {
            Ok(Path::Inline)
        }
        Lease::Event(_) => Err("event placement, rest or drain not proven"),
        Lease::Buffer(_) => Err("buffer passed as texture"),
    }
}

struct Part {
    sub: u32,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    grid: Grid,
}

pub(super) struct Plan {
    list: (u64, usize),
    input: Option<usize>,
    path: Path,
    region: Region,
    owner: Lease,
    area: Area,
    parts: Vec<Part>,
    outputs: Vec<Copy>,
    bytes: u64,
}

pub(super) fn plan(list: &HostList, source: &Published, room: u64, input: usize) -> Result<Plan, &'static str> {
    prepare(list, source, Area::View, room, Some(input))
}

/// Vertex contract: the upper-left texel of a single ordinary mip-zero
/// Texture2D. The caller independently checks the vertex program and slot.
pub(super) fn texel(list: &HostList, source: &Published) -> Result<Plan, &'static str> {
    prepare(list, source, Area::Texel, MAX_PADDED, None)
}

fn prepare(
    list: &HostList,
    source: &Published,
    area: Area,
    room: u64,
    input: Option<usize>,
) -> Result<Plan, &'static str> {
    if !crate::descriptor::host::physical::enabled() || source.generation == 0 || source.shift != 0
    {
        return Err("missing physical texture publication");
    }
    let owner = match &source.owner {
        Lease::Texture(t) => Lease::Texture(t.clone()),
        Lease::Event(e) if e.made().is_some() => Lease::Event(e.clone()),
        _ => return Err("missing made texture owner"),
    };
    let texture = owner.resource().ok_or("texture backing unavailable")?;
    // SAFETY: the upgraded publication retains this exact backing.
    let desc = unsafe { texture.GetDesc() };
    let r = region(&desc, &source.view, area)?;
    let path = check(list, &owner, &r, input)?;
    let device = &host::host().ok_or("no device for texture")?.device;
    let query = match area {
        Area::View => desc,
        // One aligned row in a private readback. Only the source has a
        // box; the destination footprint is itself one ordinary texel.
        Area::Texel => D3D12_RESOURCE_DESC {
            Alignment: 0,
            Width: 1,
            Height: 1,
            MipLevels: 1,
            Flags: D3D12_RESOURCE_FLAG_NONE,
            ..desc
        },
    };
    let mut parts = Vec::with_capacity(r.slices as usize);
    let mut bytes = 0u64;
    for sub in r.indices() {
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let (mut rows, mut row, mut required) = (0u32, 0u64, 0u64);
        // SAFETY: exactly one valid subresource, one record per output.
        // The texel-only selection was proved to be subresource zero.
        unsafe {
            device.GetCopyableFootprints(
                &query,
                sub,
                1,
                0,
                Some(&mut footprint),
                Some(&mut rows),
                Some(&mut row),
                Some(&mut required),
            )
        };
        let grid = grid(&r, &footprint, rows, row, required).ok_or("texture copy footprint")?;
        bytes = bytes
            .checked_add(grid.padded)
            .filter(|&sum| sum <= MAX_PADDED.min(room))
            .ok_or("texture copy cap")?;
        parts.push(Part {
            sub,
            footprint,
            grid,
        });
    }
    // No recording until all states, subresources, footprints and the
    // aggregate texture budget were checked and every buffer allocated.
    let mut outputs = Vec::with_capacity(parts.len());
    for part in &parts {
        let g = &part.grid;
        outputs.push(Copy {
            buffer: readback(g.padded).ok_or("texture readback allocation")?,
            row: g.row,
            pitch: g.pitch,
            rows: g.rows,
        });
    }
    Ok(Plan {
        list: (list.id(), list.list.as_raw() as usize),
        input,
        path,
        region: r,
        owner,
        area,
        parts,
        outputs,
        bytes,
    })
}

impl Plan {
    pub(super) fn bytes(&self) -> u64 {
        self.bytes
    }

    // Empty is always a refusal. The caller must reject the entire
    // observation. No texture command is emitted on this path.
    pub(super) fn record(self, list: &HostList, prelude: &mut Prelude) -> Vec<Copy> {
        if self.list != (list.id(), list.list.as_raw() as usize) {
            return Vec::new();
        }
        let Ok(current) = check(list, &self.owner, &self.region, self.input) else {
            return Vec::new();
        };
        if current != self.path {
            return Vec::new();
        }
        if current == Path::Inherited {
            return prelude.retain(list, self);
        }
        let Some(texture) = self.owner.resource().cloned() else {
            return Vec::new();
        };
        // The same recording can execute again after its first fence or
        // after a later input invalidates the inventory. Pin the exact
        // owner and all private buffers until physical recording reset.
        list.hold(Box::new(self.owner));
        for output in &self.outputs {
            list.keep(&output.buffer);
        }
        list.note_gpu_work();
        for (part, output) in self.parts.iter().zip(&self.outputs) {
            record_part(&list.list, &texture, part, &output.buffer, self.area);
        }
        self.outputs
    }
}

fn record_part(
    commands: &ID3D12GraphicsCommandList,
    texture: &ID3D12Resource,
    part: &Part,
    buffer: &ID3D12Resource,
    area: Area,
) {
    let crop = (area == Area::Texel).then_some(D3D12_BOX {
        left: 0,
        top: 0,
        front: 0,
        right: 1,
        bottom: 1,
        back: 1,
    });
    // SAFETY: borrowed COM handles live on the recording. A whole
    // depth subresource has no box and zero destination offsets.
    // Each readback is COPY_DEST and its whole padded footprint
    // fits. No CPU access until the recording's confirmed fence.
    unsafe {
        let src = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(texture),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: part.sub,
            },
        };
        let dst = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(buffer),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: part.footprint,
            },
        };
        commands.CopyTextureRegion(
            &dst,
            0,
            0,
            0,
            &src,
            crop.as_ref().map(std::ptr::from_ref),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};

    fn source(format: i32) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 127,
            Height: 65,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT(format),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        }
    }

    fn view(format: u32, dimension: u32) -> [u32; 10] {
        [
            format,
            dimension,
            D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            0,
            0,
            1,
            0,
            0,
            0,
            0,
        ]
    }

    fn fp(format: i32, [w, h, z]: [u32; 3], pitch: u32) -> D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
        D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: DXGI_FORMAT(format),
                Width: w,
                Height: h,
                Depth: z,
                RowPitch: pitch,
            },
        }
    }

    fn array_read() -> Region {
        let mut d = source(28);
        d.MipLevels = 3;
        d.DepthOrArraySize = 5;
        let mut v = view(28, 5);
        v[4..8].copy_from_slice(&[1, 1, 1, 3]);
        let r = region(&d, &v, Area::View).unwrap();
        assert_eq!(r.indices().collect::<Vec<_>>(), [4, 7, 10]);
        r
    }

    #[test]
    fn only_an_untouched_backing_can_defer_and_partial_local_coverage_refuses() {
        let r = array_read();
        // There is deliberately no submitted layout argument to this
        // proof. Even a currently readable snapshot must be revalidated.
        assert_eq!(title_path(&r, &[]), Ok(Path::Inherited));
        let unrelated = ([5, 0, 0, 0, 0, 0], 1);
        let first_two = ([1, 1, 1, 2, 0, 1], 19);
        let last = ([10, 0, 0, 0, 0, 0], 1);
        assert_eq!(title_path(&r, &[unrelated]), Err((4, None)));
        assert_eq!(title_path(&r, &[first_two]), Err((10, None)));
        assert_eq!(title_path(&r, &[first_two, last, unrelated]), Ok(Path::Inline));
    }

    #[test]
    fn last_local_layout_must_support_both_reads_for_every_slice() {
        let r = array_read();
        let whole = ([u32::MAX, 0, 0, 0, 0, 0], 1);
        let selected = ([1, 1, 1, 3, 0, 1], 19);
        for sub in r.indices() {
            for bad in [2, 4, 6, 8, 21, 24, 25, u32::MAX] {
                let blocked = ([sub, 0, 0, 0, 0, 0], bad);
                assert_eq!(title_path(&r, &[whole, blocked]), Err((sub, Some(bad))));
                assert_eq!(title_path(&r, &[whole, blocked, selected]), Ok(Path::Inline));
            }
        }
        for layout in [0, 1, 18, 19] {
            assert_eq!(title_path(&r, &[(whole.0, layout)]), Ok(Path::Inline));
        }
    }

    #[test]
    fn malformed_local_ranges_never_certify_the_texture() {
        let r = array_read();
        let whole = ([0, 3, 0, 5, 0, 1], 1);
        for bad in [
            [15, 0, 0, 0, 0, 0],
            [1, 3, 1, 3, 0, 1],
            [1, 1, 1, u32::MAX, 0, 1],
            [1, 1, 1, 0, 0, 1],
            [1, 1, 1, 3, 1, 1],
        ] {
            assert!(title_path(&r, &[(bad, 1), whole]).is_err());
        }
    }

    #[test]
    fn dimensions_and_array_subresources_are_taken_from_the_actual_view() {
        let mut d = source(56);
        d.DepthOrArraySize = 32;
        d.MipLevels = 4;
        let mut v = view(56, 5);
        v[7] = 32;
        let full = region(&d, &v, Area::View).unwrap();
        assert_eq!(
            full.indices().collect::<Vec<_>>(),
            (0..128).step_by(4).collect::<Vec<_>>()
        );
        v[4..8].copy_from_slice(&[2, 1, 13, 3]);
        let slice = region(&d, &v, Area::View).unwrap();
        assert_eq!(slice.indices().collect::<Vec<_>>(), [54, 58, 62]);
        assert_eq!(slice.extent, [31, 16, 1]);
        assert_eq!(slice.byte_width, 2);
        for (i, bad) in [
            (4, 4),
            (5, 2),
            (5, u32::MAX),
            (6, u32::MAX),
            (7, 0),
            (7, 20),
            (8, 1),
            (9, 0.5f32.to_bits()),
        ] {
            let mut wrong = v;
            wrong[i] = bad;
            assert!(region(&d, &wrong, Area::View).is_err());
        }
        d.DepthOrArraySize = 128;
        v[7] = 65;
        assert!(region(&d, &v, Area::View).is_err());
        d = source(65);
        d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE1D;
        d.Height = 1;
        let alpha = region(&d, &view(65, 2), Area::View).unwrap();
        assert_eq!(alpha.extent, [127, 1, 1]);
        assert_eq!(alpha.byte_width, 1);
    }

    #[test]
    fn volume_depth_joins_rows_without_padding_or_extra_subresources() {
        let mut d = source(10);
        d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        d.DepthOrArraySize = 7;
        d.MipLevels = 2;
        let mut v = view(10, 8);
        v[4] = 1;
        v[5] = u32::MAX; // one remaining
        let r = region(&d, &v, Area::View).unwrap();
        assert_eq!(r.extent, [63, 32, 3]);
        assert_eq!(r.indices().collect::<Vec<_>>(), [1]);
        let p = fp(10, r.extent, 512);
        let end = 95 * 512 + 504;
        let g = grid(&r, &p, 32, 504, end).unwrap();
        assert_eq!(
            g,
            Grid {
                row: 504,
                pitch: 512,
                rows: 96,
                padded: 96 * 512
            }
        );
        assert_eq!(
            super::super::last_byte(g.row, g.pitch, g.rows, g.padded),
            Some(end as usize)
        );
        for (rows, row, used) in [
            (96, 504, end),
            (32, 512, end),
            (32, 504, end - 1),
            (32, 504, g.padded + 1),
            (32, 504, u64::MAX),
        ] {
            assert!(grid(&r, &p, rows, row, used).is_none());
        }
        let mut wrong = p;
        wrong.Offset = 512;
        assert!(grid(&r, &wrong, 32, 504, end).is_none());
        wrong = p;
        wrong.Footprint.Depth = 1;
        assert!(grid(&r, &wrong, 32, 504, end).is_none());
    }

    #[test]
    fn depth_only_uses_plane_zero_and_the_devices_linear_plane_width() {
        let mut d = source(19);
        d.Flags = D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL;
        let mut v = view(21, 4);
        let r = region(&d, &v, Area::View).unwrap();
        assert_eq!(r.shape, [1, 1, 2]);
        assert_eq!(r.indices().collect::<Vec<_>>(), [0]);
        let f = fp(39, r.extent, 512);
        let g = grid(&r, &f, 65, 508, 64 * 512 + 508).unwrap();
        assert_eq!(g.row, 4 * 127);
        assert!(grid(&r, &fp(60, r.extent, 512), 65, 508, g.padded).is_none());
        assert!(grid(&r, &fp(39, r.extent, 1024), 65, 1016, 65 * 1024).is_none());
        assert!(region(&d, &v, Area::Texel).is_err());
        v[6] = 1;
        assert!(region(&d, &v, Area::View).is_err());
        v[0] = 22;
        assert!(region(&d, &v, Area::View).is_err());
    }

    #[test]
    fn vertex_texel_is_a_single_float_or_normalized_xy_read() {
        for (fmt, width) in [
            (2, 16),
            (16, 8),
            (10, 8),
            (34, 4),
            (49, 2),
            (67, 4),
            (87, 4),
        ] {
            let r = region(&source(fmt), &view(fmt as u32, 4), Area::Texel).unwrap();
            assert_eq!(r.extent, [1; 3]);
            let g = grid(&r, &fp(fmt, [1; 3], 256), 1, width, width).unwrap();
            assert_eq!((g.row, g.pitch, g.rows), (width as usize, 256, 1));
        }
        for fmt in [0, 9, 12, 21, 41, 54, 56, 61, 65, 71] {
            assert!(region(&source(fmt), &view(fmt as u32, 4), Area::Texel).is_err());
        }
        let mut d = source(27);
        let mut v = view(28, 4);
        assert!(region(&d, &v, Area::Texel).is_ok());
        d.MipLevels = 2;
        v[4] = 1;
        assert!(region(&d, &v, Area::Texel).is_err());
        assert!(region(&source(28), &view(34, 4), Area::View).is_err());
    }

    #[test]
    fn rejects_unknown_or_incompatible_reads_and_oversized_footprints() {
        for i in 0..=31 {
            assert_eq!(readable_layout(i), matches!(i, 0 | 1 | 18 | 19));
        }
        assert!(!readable_layout(u32::MAX));
        let mut d = source(2);
        let v = view(2, 4);
        d.SampleDesc.Count = 4;
        assert!(region(&d, &v, Area::View).is_err());
        d.SampleDesc.Count = 1;
        d.Flags = D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE;
        assert!(region(&d, &v, Area::View).is_err());
        d.Flags = D3D12_RESOURCE_FLAG_NONE;
        d.Width = 4096;
        d.Height = 4096;
        let r = region(&d, &v, Area::View).unwrap();
        assert!(grid(&r, &fp(2, r.extent, 65_536), 4096, 65_536, 256 << 20).is_none());
    }
}
