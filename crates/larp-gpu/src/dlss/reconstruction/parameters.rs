//! Exact setter receipts for the converted, packed RR path in dlss.rs.
//! Start with the first setter, including on reuse of an existing map.
//! Observe the same arguments passed to Map. Seal immediately at the call,
//! while the resources and matrix storage are live under the NGX lock. Never
//! query a foreign vtable, dereference a raw pointer, or change a setter here.
//! The resulting Creation and Snapshot contain no transient addresses.
use std::ffi::{CStr, c_void};

use super::images::{Ngx, OUTPUT, RENDER};
pub(in crate::dlss) use super::images::{Role, Version};
use super::{Check, Refusal};

type Matrix = [[f32; 4]; 4];
type MatrixBits = [[u32; 4]; 4];

#[derive(Clone, Copy)]
pub(in crate::dlss) enum Value {
    U32(u32),
    I32(i32),
    F32(f32),
    Resource(*mut c_void),
    Pointer(*const c_void),
}

/// Exactly the non-null resources observed at NGX. Use the actual held
/// objects and write generations at this command, including NGX's pending
/// write to Scratch. The earlier guide inputs are checked separately.
#[derive(Clone, Copy)]
pub(in crate::dlss) struct Resolved {
    pub pointer: *mut c_void,
    pub role: Role,
    pub version: Version,
}

/// Bounded by the longer of make_feature and the full RR evaluation.
/// Key names in both paths are static C literals. Failure only invalidates
/// the receipt. It must never interrupt forwarding setters or evaluation.
pub(in crate::dlss) struct Recorder {
    map: *mut c_void,
    entries: [Option<(&'static CStr, Value)>; 25],
    used: usize,
}

impl Recorder {
    pub(in crate::dlss) fn new(map: *mut c_void) -> Self {
        Self {
            map,
            entries: [None; 25],
            used: 0,
        }
    }

    pub(in crate::dlss) fn observe(&mut self, map: *mut c_void, name: &'static CStr, value: Value) {
        if self.map != map || self.used == self.entries.len() {
            self.map = std::ptr::null_mut(); // sticky failure, including extra setters
            return;
        }
        self.entries[self.used] = Some((name, value));
        self.used += 1;
    }

    fn fields(self, map: *mut c_void, count: usize) -> Check<Fields> {
        if map.is_null() || map != self.map || self.used != count {
            return Err(Refusal::Parameters);
        }
        Ok(Fields(self.entries.into_iter()))
    }

    pub(in crate::dlss) fn creation(self, map: *mut c_void, feature_id: i32) -> Check<Creation> {
        let mut f = self.fields(map, 19)?;
        let result = Creation {
            feature_id,
            nodes: [f.u32(c"CreationNodeMask")?, f.u32(c"VisibilityNodeMask")?],
            maximum: [f.u32(c"Width")?, f.u32(c"Height")?],
            output: [f.u32(c"OutWidth")?, f.u32(c"OutHeight")?],
            quality: f.i32(c"PerfQualityValue")?,
            flags: f.i32(c"DLSS.Feature.Create.Flags")?,
            output_subrects: f.i32(c"DLSS.Enable.Output.Subrects")?,
            free_on_release: f.i32(c"FreeMemOnReleaseFeature")?,
            denoise: f.i32(c"DLSS.Denoise.Mode")?,
            roughness: f.i32(c"DLSS.Roughness.Mode")?,
            hw_depth: f.i32(c"DLSS.Use.HW.Depth")?,
            presets: [
                f.u32(c"RayReconstruction.Hint.Render.Preset.DLAA")?,
                f.u32(c"RayReconstruction.Hint.Render.Preset.Quality")?,
                f.u32(c"RayReconstruction.Hint.Render.Preset.Balanced")?,
                f.u32(c"RayReconstruction.Hint.Render.Preset.Performance")?,
                f.u32(c"RayReconstruction.Hint.Render.Preset.UltraPerformance")?,
                f.u32(c"RayReconstruction.Hint.Render.Preset.UltraQuality")?,
            ],
        };
        result.check()?;
        Ok(result)
    }

    pub(in crate::dlss) fn evaluation(
        self,
        map: *mut c_void,
        resolved: &[Resolved],
        world_to_view: Option<&Matrix>,
        view_to_clip: Option<&Matrix>,
    ) -> Check<Snapshot> {
        use Role::*;
        let mut f = self.fields(map, 25)?;
        // Eight required resources, plus optional exposure and hit distance.
        if !(8..=10).contains(&resolved.len()) {
            return Err(Refusal::Binding);
        }
        for (i, r) in resolved.iter().enumerate() {
            if r.pointer.is_null()
                || r.pointer == map
                || r.version.resource == 0
                || r.version.write == 0
                || resolved[..i].iter().any(|other| {
                    r.pointer == other.pointer
                        || r.role == other.role
                        || r.version.resource == other.version.resource
                })
            {
                return Err(Refusal::Version);
            }
        }
        let binding = |role, ptr: *mut c_void| match resolved.iter().find(|r| r.role == role) {
            Some(r) if r.pointer == ptr => Ok(Some(r.version)),
            None if ptr.is_null() => Ok(None),
            _ => Err(Refusal::Binding),
        };
        let required = |role, ptr| binding(role, ptr)?.ok_or(Refusal::Binding);
        let color = required(Color, f.resource(c"Color")?)?;
        let output = required(Scratch, f.resource(c"Output")?)?;
        let depth = required(Depth, f.resource(c"Depth")?)?;
        let motion = required(Motion, f.resource(c"MotionVectors")?)?;
        let exposure = binding(Exposure, f.resource(c"ExposureTexture")?)?;
        let jitter = [f.bits(c"Jitter.Offset.X")?, f.bits(c"Jitter.Offset.Y")?];
        let motion_scale = [f.bits(c"MV.Scale.X")?, f.bits(c"MV.Scale.Y")?];
        let reset = f.i32(c"Reset")?;
        let sharpness = f.bits(c"Sharpness")?;
        let render = [
            f.u32(c"DLSS.Render.Subrect.Dimensions.Width")?,
            f.u32(c"DLSS.Render.Subrect.Dimensions.Height")?,
        ];
        let pre_exposure = f.bits(c"DLSS.Pre.Exposure")?;
        let exposure_scale = f.bits(c"DLSS.Exposure.Scale")?;
        let frame_ms = f.bits(c"FrameTimeDeltaInMsec")?;
        let diffuse = required(GuideDiffuse, f.resource(c"DLSS.Input.DiffuseAlbedo")?)?;
        let specular = required(GuideSpecular, f.resource(c"DLSS.Input.SpecularAlbedo")?)?;
        let normals = required(GuideNormal, f.resource(c"GBuffer.Normals")?)?;
        f.absent(c"GBuffer.Roughness")?;
        let hit = binding(GuideHit, f.resource(c"DLSSD.SpecularHitDistance")?)?;
        let mask = required(
            GuideReactive,
            f.resource(c"DLSS.Input.Bias.Current.Color.Mask")?,
        )?;
        f.absent(c"GBuffer.SpecularMvec")?;
        if resolved.len() != 8 + usize::from(hit.is_some()) + usize::from(exposure.is_some()) {
            return Err(Refusal::Binding);
        }
        let result = Snapshot {
            resources: Ngx {
                color,
                depth,
                motion,
                exposure,
                diffuse,
                specular,
                normals,
                roughness: None,
                hit,
                mask: Some(mask),
                specular_motion: None,
                output,
            },
            jitter,
            motion_scale,
            reset,
            sharpness,
            render,
            pre_exposure,
            exposure_scale,
            frame_ms,
            world_to_view: f.matrix(c"WorldToViewMatrix", world_to_view)?,
            view_to_clip: f.matrix(c"ViewToClipMatrix", view_to_clip)?,
        };
        result.check()?;
        Ok(result)
    }
}

// Consume every name and overload in exact setter order. Missing, extra,
// duplicated and unknown keys all invalidate the receipt. In particular,
// explicit null on a reused map is different from an omitted setter.
struct Fields(std::array::IntoIter<Option<(&'static CStr, Value)>, 25>);

impl Fields {
    fn take(&mut self, name: &CStr) -> Check<Value> {
        match self.0.next().flatten() {
            Some((key, value)) if key == name => Ok(value),
            _ => Err(Refusal::Parameters),
        }
    }

    fn u32(&mut self, name: &CStr) -> Check<u32> {
        match self.take(name)? {
            Value::U32(x) => Ok(x),
            _ => Err(Refusal::Parameters),
        }
    }

    fn i32(&mut self, name: &CStr) -> Check<i32> {
        match self.take(name)? {
            Value::I32(x) => Ok(x),
            _ => Err(Refusal::Parameters),
        }
    }

    fn bits(&mut self, name: &CStr) -> Check<u32> {
        match self.take(name)? {
            Value::F32(x) => Ok(x.to_bits()),
            _ => Err(Refusal::Parameters),
        }
    }

    fn resource(&mut self, name: &CStr) -> Check<*mut c_void> {
        match self.take(name)? {
            Value::Resource(x) => Ok(x),
            _ => Err(Refusal::Parameters),
        }
    }

    fn absent(&mut self, name: &CStr) -> Check {
        if !self.resource(name)?.is_null() {
            return Err(Refusal::Binding);
        }
        Ok(())
    }

    fn matrix(&mut self, name: &CStr, source: Option<&Matrix>) -> Check<Option<MatrixBits>> {
        let Value::Pointer(pointer) = self.take(name)? else {
            return Err(Refusal::Parameters);
        };
        match source {
            Some(m) if m.as_ptr().cast::<c_void>() == pointer => {
                Ok(Some(m.map(|row| row.map(f32::to_bits))))
            }
            None if pointer.is_null() => Ok(None),
            _ => Err(Refusal::Parameters),
        }
    }
}

/// Creation parameters of the successful RR feature. The resolution ceiling
/// can be larger than the active subrectangle. Keep both across the pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::dlss) struct Creation {
    pub(super) feature_id: i32,
    pub(super) nodes: [u32; 2],
    pub(super) maximum: [u32; 2],
    pub(super) output: [u32; 2],
    pub(super) quality: i32,
    pub(super) flags: i32,
    pub(super) output_subrects: i32,
    pub(super) free_on_release: i32,
    pub(super) denoise: i32,
    pub(super) roughness: i32,
    pub(super) hw_depth: i32,
    pub(super) presets: [u32; 6],
}

impl Creation {
    pub(super) fn check(&self) -> Check {
        if self.feature_id != 13
            || self.nodes != [1, 1]
            || !(0..2).all(|i| (RENDER[i]..=OUTPUT[i]).contains(&self.maximum[i]))
            || self.output != OUTPUT
            || self.quality != 2
            || self.flags != 0x4b // HDR, low-res motion, inverted depth, auto-exposure
            || self.output_subrects != 0
            || self.free_on_release != 1
            || self.denoise != 1
            || self.roughness != 1
            || self.hw_depth != 1
            || self.presets != [6; 6]
        {
            return Err(Refusal::Profile);
        }
        Ok(())
    }
}

/// Effective values passed to NGX. All floats, including jitter and the
/// native row-major matrices, are represented by their exact IEEE bits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::dlss) struct Snapshot {
    pub(super) resources: Ngx,
    pub(super) jitter: [u32; 2],
    pub(super) motion_scale: [u32; 2],
    pub(super) reset: i32,
    pub(super) sharpness: u32,
    pub(super) render: [u32; 2],
    pub(super) pre_exposure: u32,
    pub(super) exposure_scale: u32,
    pub(super) frame_ms: u32,
    pub(super) world_to_view: Option<MatrixBits>,
    pub(super) view_to_clip: Option<MatrixBits>,
}

impl Snapshot {
    fn check(&self) -> Check {
        if !self.jitter.iter().all(|&x| f32::from_bits(x).is_finite())
            || !self.motion_scale.iter().all(|&x| {
                let scale = f32::from_bits(x);
                scale.is_finite() && scale != 0.0
            })
            || !matches!(self.reset, 0 | 1)
            || self.sharpness != 0
            || self.render != RENDER
            || ![self.pre_exposure, self.frame_ms].into_iter().all(|x| {
                let v = f32::from_bits(x);
                v.is_finite() && v > 0.0
            })
            || self.exposure_scale != 1f32.to_bits()
        {
            return Err(Refusal::Parameters);
        }
        if let Some(bits) = self.world_to_view {
            // rr::View::of_constants accepts a row-vector rotation with
            // this dot-product tolerance. Translation occupies the last row.
            let m = bits.map(|row| row.map(f32::from_bits));
            if !m.iter().flatten().all(|v| v.is_finite())
                || m[3][3] != 1.0
                || !(0..3).all(|i| {
                    m[i][3] == 0.0
                        && (0..3).all(|j| {
                            let dot = m[i][0] * m[j][0] + m[i][1] * m[j][1] + m[i][2] * m[j][2];
                            (dot - f32::from(u8::from(i == j))).abs() < 1e-3
                        })
                })
            {
                return Err(Refusal::Parameters);
            }
        }
        if let Some(bits) = self.view_to_clip {
            // dlss::view_to_clip on the required inverted-depth profile.
            let scales = [bits[0][0], bits[1][1], bits[2][2], bits[3][2]];
            if !scales.into_iter().all(|x| {
                let v = f32::from_bits(x);
                v.is_finite() && v > 0.0
            }) || bits
                != [
                    [scales[0], 0, 0, 0],
                    [0, scales[1], 0, 0],
                    [0, 0, scales[2], (-1f32).to_bits()],
                    [0, 0, scales[3], 0],
                ]
            {
                return Err(Refusal::Parameters);
            }
        }
        Ok(())
    }

    pub(super) fn matches_call(&self, reset: Option<bool>, guide: &[u32; 16]) -> Check {
        self.check()?;
        if reset != Some(self.reset == 1) {
            return Err(Refusal::History);
        }
        // convert::constants only uses the inverse when both camera scales
        // are positive. An NGX view without a converter camera is legal.
        if guide[3] == 1 {
            let m = self.world_to_view.ok_or(Refusal::Parameters)?;
            if !(0..3).all(|i| {
                (0..3).all(|j| {
                    (f32::from_bits(m[i][j]) - f32::from_bits(guide[4 + 4 * j + i])).abs() < 1e-4
                })
            }) {
                return Err(Refusal::Parameters);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests;
