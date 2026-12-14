// SPDX-License-Identifier: GPL-3.0-or-later
//! MetalFX interpolation via D3DMetal's NGX bridge. Adapted from
//! mathiash98/vodka-macos f1fa732, crates/larp-gpu/src/dlssfg/metalfx.rs,
//! based on the direct NGX path in zzoko/larp-macos c97f36cc.
//! The parent owns the command lists, input lifetime, HUD and pacing.
use super::{Inputs, Pictures, View, single};
use crate::dlss::{Map, Params, succeeded};
use std::ffi::c_void;
use windows::Win32::Graphics::Direct3D12::ID3D12GraphicsCommandList;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT;
use windows::core::Interface;

const NGX_FEATURE_FRAME_GENERATION: i32 = 11;

/// NGX's feature and the map it is evaluated with.
pub(super) struct NgxFeature {
    handle: usize,
    params: usize,
}

impl Drop for NgxFeature {
    fn drop(&mut self) {
        let Some(ngx) = crate::dlss::ngx() else {
            return;
        };
        let _held = crate::dlss::lock();
        // SAFETY: a handle and a map from the core; every list of ours that
        // evaluated the feature has run ([`Presenting::retire`], or waited
        // for when frame generation goes off: [`switch`]).
        unsafe {
            let result = (ngx.release)(self.handle as *mut c_void);
            if !succeeded(result) {
                tracing::warn!(
                    result = format_args!("{result:#x}"),
                    "MetalFX frame generation: the feature could not be released"
                );
            }
            (ngx.destroy)(self.params as *mut Params);
        }
    }
}

/// Makes NGX's feature on `list` for pictures of `picture` and inputs of
/// `render`.
pub(super) fn make_ngx(
    list: &ID3D12GraphicsCommandList,
    picture: (u32, u32, i32),
    render: [u32; 2],
) -> Option<NgxFeature> {
    let ngx = crate::dlss::ngx()?;
    let _held = crate::dlss::lock();
    let mut params = std::ptr::null_mut();
    // SAFETY: the export; it writes the map's pointer.
    let result = unsafe { (ngx.allocate)(&mut params) };
    if !succeeded(result) || params.is_null() {
        tracing::error!(
            result = format_args!("{result:#x}"),
            "MetalFX frame generation: no parameter map"
        );
        return None;
    }
    let map = Map {
        params,
        layout: ngx.layout,
    };
    map.set_u32(c"CreationNodeMask", 1);
    map.set_u32(c"VisibilityNodeMask", 1);
    map.set_u32(c"Width", picture.0);
    map.set_u32(c"Height", picture.1);
    map.set_u32(c"DLSSG.BackbufferFormat", picture.2 as u32);
    map.set_u32(c"DLSSG.InternalWidth", render[0]);
    map.set_u32(c"DLSSG.InternalHeight", render[1]);
    map.set_u32(c"DLSSG.DynamicResolution", 0);
    let mut handle = std::ptr::null_mut();
    // SAFETY: an open list of ours, a map of the core's and its out pointer.
    let result = unsafe {
        (ngx.create)(
            list.as_raw(),
            NGX_FEATURE_FRAME_GENERATION,
            params,
            &mut handle,
        )
    };
    if !succeeded(result) || handle.is_null() {
        // SAFETY: a map from `allocate`.
        unsafe { (ngx.destroy)(params) };
        tracing::error!(
            result = format_args!("{result:#x}"),
            picture = format_args!("{}x{} format {}", picture.0, picture.1, picture.2),
            render = format_args!("{}x{}", render[0], render[1]),
            "MetalFX frame generation: the feature could not be made; the title's frames are presented as they are"
        );
        return None;
    }
    tracing::info!(?picture, ?render, "MetalFX 2x interpolator created");
    Some(NgxFeature {
        handle: handle as usize,
        params: params as usize,
    })
}

pub(super) fn interpolate(
    list: &ID3D12GraphicsCommandList,
    feature: &NgxFeature,
    pictures: &Pictures,
    inputs: &Inputs,
    view: &View,
    previous: Option<View>,
    reset: bool,
) -> Result<(), String> {
    let ngx = crate::dlss::ngx().ok_or("MetalFX lost its NGX core")?;
    let earlier = previous.filter(|_| !reset).unwrap_or(*view);
    let clip_to_earlier = single(&view.clip_to_clip_of(&earlier));
    let earlier_to_clip = single(&earlier.clip_to_clip_of(view));
    let map = Map {
        params: feature.params as *mut Params,
        layout: ngx.layout,
    };
    let to_clip = single(&view.to_clip);
    let from_clip = single(&view.from_clip);
    let identity = single(&[
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    let [right, up, forward, at] = view.axes();
    let (width, height) = (
        inputs.render[0].max(1) as f32,
        inputs.render[1].max(1) as f32,
    );
    let scale = |v: f32| if v == 0.0 { 1.0 } else { v };
    let _held = crate::dlss::lock();
    map.set_resource(c"DLSSG.Backbuffer", pictures.kept.as_raw());
    map.set_resource(c"DLSSG.MVecs", inputs.copies.vectors.as_raw());
    map.set_resource(c"DLSSG.Depth", inputs.copies.depth.as_raw());
    map.set_resource(c"DLSSG.HUDLess", std::ptr::null_mut());
    map.set_resource(c"DLSSG.UI", std::ptr::null_mut());
    map.set_resource(c"DLSSG.UIAlpha", std::ptr::null_mut());
    map.set_resource(c"DLSSG.BidirectionalDistortionField", std::ptr::null_mut());
    map.set_resource(c"DLSSG.OutputInterpolated", pictures.generated[0].as_raw());
    map.set_resource(c"DLSSG.OutputReal", std::ptr::null_mut());
    map.set_resource(c"DLSSG.OutputDisableInterpolation", std::ptr::null_mut());
    map.set_u32(c"DLSSG.MultiFrameCount", 1);
    map.set_u32(c"DLSSG.MultiFrameIndex", 1);
    map.set_pointer(c"DLSSG.CameraViewToClip", to_clip.as_ptr().cast());
    map.set_pointer(c"DLSSG.ClipToCameraView", from_clip.as_ptr().cast());
    map.set_pointer(c"DLSSG.ClipToLensClip", identity.as_ptr().cast());
    map.set_pointer(c"DLSSG.ClipToPrevClip", clip_to_earlier.as_ptr().cast());
    map.set_pointer(c"DLSSG.PrevClipToClip", earlier_to_clip.as_ptr().cast());
    // The upscaler's jitter is in render pixels; in clip space as the title
    // gives it to its shaders: twice it, with y down, over the size.
    map.set_f32(c"DLSSG.JitterOffsetX", 2.0 * inputs.jitter[0] / width);
    map.set_f32(c"DLSSG.JitterOffsetY", -2.0 * inputs.jitter[1] / height);
    map.set_f32(c"DLSSG.MvecScaleX", scale(inputs.vectors_scale[0]));
    map.set_f32(c"DLSSG.MvecScaleY", scale(inputs.vectors_scale[1]));
    map.set_f32(c"DLSSG.CameraPinholeOffsetX", 0.0);
    map.set_f32(c"DLSSG.CameraPinholeOffsetY", 0.0);
    for (names, v) in [
        (
            [
                c"DLSSG.CameraPosX",
                c"DLSSG.CameraPosY",
                c"DLSSG.CameraPosZ",
            ],
            at,
        ),
        (
            [c"DLSSG.CameraUpX", c"DLSSG.CameraUpY", c"DLSSG.CameraUpZ"],
            up,
        ),
        (
            [
                c"DLSSG.CameraRightX",
                c"DLSSG.CameraRightY",
                c"DLSSG.CameraRightZ",
            ],
            right,
        ),
        (
            [
                c"DLSSG.CameraFwdX",
                c"DLSSG.CameraFwdY",
                c"DLSSG.CameraFwdZ",
            ],
            forward,
        ),
    ] {
        for (name, value) in names.into_iter().zip(v) {
            map.set_f32(name, value);
        }
    }
    map.set_f32(c"DLSSG.CameraNear", view.near);
    map.set_f32(c"DLSSG.CameraFar", view.far);
    map.set_f32(c"DLSSG.CameraFOV", view.fov);
    map.set_f32(c"DLSSG.CameraAspectRatio", view.aspect);
    map.set_u32(
        c"DLSSG.ColorBuffersHDR",
        u32::from(pictures.made_for.2 == DXGI_FORMAT_R16G16B16A16_FLOAT.0),
    );
    map.set_u32(c"DLSSG.DepthInverted", u32::from(inputs.depth_inverted));
    map.set_u32(c"DLSSG.CameraMotionIncluded", 1);
    map.set_u32(c"DLSSG.Reset", u32::from(reset));
    map.set_u32(c"DLSSG.NotRenderingGameFrames", 0);
    map.set_u32(c"DLSSG.OrthoProjection", 0);
    map.set_u32(c"DLSSG.MvecDilated", 0);
    map.set_u32(c"DLSSG.MvecJittered", u32::from(inputs.vectors_jittered));
    map.set_u32(c"DLSSG.MenuDetectionEnabled", 0);
    // The title's textures may be larger than the part a frame uses.
    for (base, size, used) in [
        (
            [c"DLSSG.MVecsSubrectBaseX", c"DLSSG.MVecsSubrectBaseY"],
            [c"DLSSG.MVecsSubrectWidth", c"DLSSG.MVecsSubrectHeight"],
            inputs.vectors_size,
        ),
        (
            [c"DLSSG.DepthSubrectBaseX", c"DLSSG.DepthSubrectBaseY"],
            [c"DLSSG.DepthSubrectWidth", c"DLSSG.DepthSubrectHeight"],
            inputs.render,
        ),
    ] {
        map.set_u32(base[0], 0);
        map.set_u32(base[1], 0);
        map.set_u32(size[0], used[0]);
        map.set_u32(size[1], used[1]);
    }
    // SAFETY: an open list of ours, a live feature and its map; the
    // matrices the map points to live until the call returns.
    let result = unsafe {
        (ngx.evaluate)(
            list.as_raw(),
            feature.handle as *const c_void,
            map.params,
            std::ptr::null(),
        )
    };
    if succeeded(result) {
        Ok(())
    } else {
        Err(format!("MetalFX evaluation failed ({result:#x})"))
    }
}

// D3DMetal 4.0b4 advertises interpolation in both modes. Only Metal 4
// produced valid midpoints in the synthetic moving-edge readback test.
pub(super) fn available() -> Result<u32, String> {
    if std::env::var("D3DM_MTL4").as_deref() != Ok("1") {
        return Err("MetalFX frame generation requires Metal 4".into());
    }
    if super::CAMERA_SOURCE.get().is_none() {
        return Err(super::NO_CAMERA_HOOK.into());
    }
    crate::dlss::ngx()
        .filter(|ngx| ngx.metalfx_fg)
        .map(|_| 1)
        .ok_or_else(|| "D3DMetal did not offer MetalFX interpolation".into())
}

// Up to three calls after a reset returned the current image in the
// bidirectional edge probe. Seed history while showing only real frames.
#[derive(Default)]
pub(super) struct History(u8);

impl History {
    pub(super) fn has_midpoint(&mut self, reset: bool) -> bool {
        if reset {
            self.0 = 0;
        }
        let ready = self.0 >= 3;
        self.0 = self.0.saturating_add(1);
        ready
    }
}

fn fits(size: [u32; 2], available: [u64; 2]) -> bool {
    size.into_iter()
        .zip(available)
        .all(|(used, full)| used != 0 && u64::from(used) <= full)
}

pub(super) fn valid_inputs(inputs: &Inputs, picture: [u32; 2]) -> bool {
    let [depth, vectors] = &inputs.copies.made_for;
    fits(inputs.render, picture.map(u64::from))
        && fits(inputs.render, [depth.Width, u64::from(depth.Height)])
        && fits(
            inputs.vectors_size,
            [vectors.Width, u64::from(vectors.Height)],
        )
        && inputs
            .vectors_scale
            .iter()
            .chain(&inputs.jitter)
            .all(|v| v.is_finite())
}

// Separate counters for the one-second meter. The diagnostics counters
// have a different sampling period and count queued evaluations, not
// successful presentations. The pacer can present just after the sample.
use std::sync::{
    Once,
    atomic::{AtomicU64, Ordering::Relaxed},
};

static REAL: AtomicU64 = AtomicU64::new(0);
static GENERATED: AtomicU64 = AtomicU64::new(0);
static PRESENT_ERRORS: AtomicU64 = AtomicU64::new(0);
pub(super) static WARMUP: AtomicU64 = AtomicU64::new(0);
pub(super) static FAILED: AtomicU64 = AtomicU64::new(0);
pub(super) static NO_INPUTS: AtomicU64 = AtomicU64::new(0);
pub(super) static NO_CAMERA: AtomicU64 = AtomicU64::new(0);

pub(crate) fn presented(generated: bool, ok: bool) {
    if !crate::dlss::metalfx_requested() {
        return;
    }
    if !ok {
        PRESENT_ERRORS.fetch_add(1, Relaxed);
    } else if generated {
        GENERATED.fetch_add(1, Relaxed);
        static FIRST: Once = Once::new();
        FIRST.call_once(|| tracing::info!("MetalFX generated frame presented"));
    } else {
        REAL.fetch_add(1, Relaxed);
    }
}

pub(crate) fn report(game_frames: u32, seconds: f64) {
    if !crate::dlss::metalfx_requested() {
        return;
    }
    let real_presents = REAL.swap(0, Relaxed);
    let generated_presents = GENERATED.swap(0, Relaxed);
    tracing::info!(
        game_frames,
        seconds,
        game_fps = f64::from(game_frames) / seconds,
        real_presents,
        generated_presents,
        present_fps = (real_presents + generated_presents) as f64 / seconds,
        evaluation_failures = FAILED.swap(0, Relaxed),
        warmup_frames = WARMUP.swap(0, Relaxed),
        present_errors = PRESENT_ERRORS.swap(0, Relaxed),
        no_inputs = NO_INPUTS.swap(0, Relaxed),
        no_camera = NO_CAMERA.swap(0, Relaxed),
        active = super::running() == Some(super::Generator::Dlss),
        "MetalFX frame pacing"
    );
}

#[cfg(test)]
mod tests {
    use super::{History, fits};

    #[test]
    fn metalfx_never_presents_history_seeds_after_an_interruption() {
        let mut history = History::default();
        for _ in 0..3 {
            assert!(!history.has_midpoint(true));
            assert!(!history.has_midpoint(false));
            assert!(!history.has_midpoint(false));
            assert!(history.has_midpoint(false));
            for _ in 0..300 {
                assert!(history.has_midpoint(false));
            }
        }
    }

    #[test]
    fn metalfx_only_reads_valid_subrects() {
        assert!(fits([1280, 720], [1280, 720]));
        assert!(fits([1280, 720], [1920, 1080]));
        assert!(!fits([0, 720], [1280, 720]));
        assert!(!fits([1280, 0], [1280, 720]));
        assert!(!fits([1920, 720], [1280, 720]));
        assert!(!fits([1280, 736], [1280, 720]));
    }
}
