//! The bounded single-plane profile only. Evidence must be taken at binding
//! and at the actual consumer, never reconstructed from guest addresses.
use super::{Check, Evaluation, Refusal};

pub(super) const RENDER: [u32; 2] = [1712, 960];
pub(super) const OUTPUT: [u32; 2] = [2560, 1440];
const HALF: [u32; 2] = [856, 480];
const BUDGET: u64 = 192 << 20; // Per evaluation, including readback allocation padding.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::dlss) enum Role {
    Albedo,
    NormalGloss,
    Specular,
    Hit,
    Color,
    Depth,
    Motion,
    Exposure,
    GuideDiffuse,
    GuideSpecular,
    GuideNormal,
    GuideHit,
    GuideReactive,
    Scratch,
    Output,
}

impl Role {
    fn written(self) -> bool {
        use Role::*;
        matches!(
            self,
            GuideDiffuse
                | GuideSpecular
                | GuideNormal
                | GuideHit
                | GuideReactive
                | Scratch
                | Output
        )
    }

    // DXGI backing format, effective shader format. No reinterpretation of
    // the typeless sRGB input as linear RGBA. Unknown depth planes fail.
    fn supports(self, size: [u32; 2], format: (u32, u32)) -> bool {
        use Role::*;
        let expected = match self {
            Scratch | Output => OUTPUT,
            Exposure => [1, 1],
            Hit if size == HALF => HALF,
            _ => RENDER,
        };
        size == expected
            && match self {
                Albedo => matches!(format, (27 | 29, 29)),
                NormalGloss | Specular => matches!(format, (27 | 28, 28)),
                Color => matches!(format, (10, 10) | (26, 26)),
                Depth => matches!(format, (39..=41, 41)),
                Motion => matches!(format, (16, 16) | (34, 34)),
                Exposure | Hit => matches!(format, (41, 41) | (54, 54)),
                GuideDiffuse | GuideSpecular | GuideNormal | Scratch | Output => format == (10, 10),
                GuideHit => format == (54, 54),
                GuideReactive => format == (61, 61),
            }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Layout {
    ShaderRead,
    Uav,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::dlss) struct Version {
    // Resource ID includes creation generation. Write generation distinguishes
    // two uses of the same mutable resource, e.g. NGX's scratch texture.
    pub resource: u64,
    pub write: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Texture {
    pub size: [u32; 2],
    pub format: u32,
    pub view: u32,
    pub dimension: u32,
    pub mips: u16,
    pub layers: u16,
    pub planes: u8,
    pub samples: [u32; 2],
    pub subresource: u32,
    pub default_mapping: bool,
    pub uav: bool,
    pub initial: Layout,
    pub restored: Layout,
    // Non-recycled allocation ID plus the physical range within that heap.
    pub heap: u64,
    pub start: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Footprint {
    // One private, dedicated buffer for this checkpoint only.
    pub buffer: u64,
    pub dedicated: bool,
    pub offset: u64,
    pub extent: [u32; 3],
    pub format: u32,
    pub pitch: u32,
    pub capacity: u64,
    pub allocated: u64,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Image {
    pub role: Role,
    pub version: Version,
    pub texture: Texture,
    pub pinned_and_resident: bool,
    pub copy: Footprint,
}

impl Image {
    /// The last row may have no trailing padding. Return the exact length
    /// to retain on the CPU, excluding pitch padding.
    pub(super) fn tight_bytes(&self) -> Check<u64> {
        let t = self.texture;
        let f = self.copy;
        let layout = if matches!(self.role, Role::Scratch | Role::Output) {
            Layout::Uav
        } else {
            Layout::ShaderRead
        };
        if !self.pinned_and_resident
            || t.dimension != 3
            || t.mips != 1
            || t.layers != 1
            || t.planes != 1
            || t.samples != [1, 0]
            || t.subresource != 0
            || !t.default_mapping
            || !self.role.supports(t.size, (t.format, t.view))
            || (self.role.written() && !t.uav)
            || t.initial != layout
            || t.restored != layout
            || t.heap == 0
            || t.start.checked_add(t.bytes).is_none()
        {
            return Err(Refusal::Texture);
        }
        let bytes = match t.format {
            10 | 16 => 8,
            26..=29 | 34 | 39..=41 => 4,
            54 => 2,
            61 => 1,
            _ => return Err(Refusal::Texture),
        };
        // Width and height are restricted to the small fixed sizes above.
        let [w, h] = t.size;
        let row = u64::from(w) * bytes;
        let pitch = row.next_multiple_of(256);
        let padded = pitch * u64::from(h);
        let tight = row * u64::from(h);
        if !f.dedicated
            || f.buffer == 0
            || f.offset != 0
            || f.extent != [w, h, 1]
            || f.format != t.format
            || u64::from(f.pitch) != pitch
            || t.bytes < tight
            || !(padded - pitch + row..=padded).contains(&f.capacity)
            || f.allocated < f.capacity
        {
            return Err(Refusal::Footprint);
        }
        Ok(tight)
    }

    fn overlaps(&self, other: &Self) -> bool {
        let a = self.texture;
        let b = other.texture;
        // Both ranges have already passed checked_add.
        a.heap == b.heap && a.start < b.start + b.bytes && b.start < a.start + a.bytes
    }

    fn conflicts(&self, other: &Self) -> bool {
        self.role == other.role
            || self.version.resource == other.version.resource
            || self.copy.buffer == other.copy.buffer
            || self.copy.buffer == other.version.resource
            || other.copy.buffer == self.version.resource
            || self.overlaps(other)
    }
}

/// Observed NGX parameter resources. The first profile accepts converted,
/// packed RR with the luminance mask and no separate specular motion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ngx {
    pub color: Version,
    pub depth: Version,
    pub motion: Version,
    pub exposure: Option<Version>,
    pub diffuse: Version,
    pub specular: Version,
    pub normals: Version,
    pub roughness: Option<Version>,
    pub hit: Option<Version>,
    pub mask: Option<Version>,
    pub specular_motion: Option<Version>,
    pub output: Version,
}

#[derive(Debug, Clone)]
pub(super) struct Links {
    pub srvs: [Option<Version>; 6],
    pub uavs: [Option<Version>; 5],
    pub ngx: super::parameters::Snapshot,
    pub sharpen: [Version; 2],
}

/// Check the proposed dedicated readbacks before issuing any copy.
/// Repeat against the actual descriptors and producer stamps on admission.
pub(super) fn preflight(images: &[Image], previous: Option<&Evaluation>) -> Check {
    if !(12..=15).contains(&images.len()) {
        return Err(Refusal::Binding);
    }
    let mut remaining = BUDGET;
    for (index, image) in images.iter().enumerate() {
        image.tight_bytes()?;
        remaining = remaining
            .checked_sub(image.copy.allocated)
            .ok_or(Refusal::Budget)?;
        let v = image.version;
        if v.resource == 0
            || v.write == 0
            || v.resource == image.copy.buffer
            || images[..index].iter().any(|i| image.conflicts(i))
        {
            return Err(Refusal::Version);
        }
        if let Some(first) = previous {
            for old in &first.images {
                if old.copy.buffer == image.copy.buffer
                    || old.copy.buffer == v.resource
                    || old.version.resource == image.copy.buffer
                    || (old.version.resource != v.resource && image.overlaps(old))
                    || (old.version.resource == v.resource
                        && (old.role != image.role
                            || old.texture != image.texture
                            || v.write < old.version.write
                            || (image.role.written() && v.write == old.version.write)))
                {
                    return Err(Refusal::Version);
                }
            }
        }
    }
    Ok(())
}

pub(super) fn check(e: &Evaluation, previous: Option<&Evaluation>) -> Check {
    use Role::*;
    preflight(&e.images, previous)?;
    let find = |role| e.images.iter().find(|i| i.role == role);
    let optional = |role| find(role).map(|i| i.version);
    let get = |role| optional(role).ok_or(Refusal::Binding);
    let hit = find(Hit);
    let normal = get(NormalGloss)?;
    let color = get(Color)?;
    let scratch = get(Scratch)?;
    let hit_guide = optional(GuideHit);
    let srvs = [
        Some(get(Albedo)?),
        Some(normal),
        Some(normal),
        Some(get(Specular)?),
        optional(Hit),
        Some(color),
    ];
    let uavs = [
        Some(get(GuideDiffuse)?),
        Some(get(GuideSpecular)?),
        Some(get(GuideNormal)?),
        hit_guide,
        Some(get(GuideReactive)?),
    ];
    let ngx = Ngx {
        color,
        depth: get(Depth)?,
        motion: get(Motion)?,
        exposure: optional(Exposure),
        diffuse: get(GuideDiffuse)?,
        specular: get(GuideSpecular)?,
        normals: get(GuideNormal)?,
        roughness: None,
        hit: hit_guide,
        mask: Some(get(GuideReactive)?),
        specular_motion: None,
        output: scratch,
    };
    if hit.is_some() != hit_guide.is_some()
        || e.links.srvs != srvs
        || e.links.uavs != uavs
        || e.links.ngx.resources != ngx
        || e.links.sharpen != [scratch, get(Output)?]
    {
        return Err(Refusal::Binding);
    }

    // convert::constants and hit_flags for the observed profile. A
    // half-resolution hit reads by shifting each coordinate one bit.
    let flags = 2 | match hit {
        None => 0,
        Some(i) if i.texture.size == HALF => 1 | 4 | 8,
        Some(_) => 1 | 4,
    };
    let w = e.guide_words;
    let view = &w[4..15];
    let valid_camera = match w[3] {
        0 => view.iter().all(|&x| x == 0),
        1 => {
            view.iter().all(|&x| f32::from_bits(x).is_finite())
                && f32::from_bits(w[7]) > 0.0
                && f32::from_bits(w[11]) > 0.0
        }
        _ => false,
    };
    if w[..2] != RENDER || w[2] != 0.5f32.to_bits() || !valid_camera || w[15] != flags {
        return Err(Refusal::Profile);
    }
    Ok(())
}
