//! No NGX calls. Synthetic tokens are compared for equality only. The
//! literal streams mirror make_feature, set_eval_common and the RR branch.
use super::*;
use Role::*;
use Value::*;
use std::ptr::{null, null_mut, without_provenance_mut};

type Entry = (&'static CStr, Value);

fn map() -> *mut c_void {
    without_provenance_mut(0x1234)
}

fn ptr(role: Role) -> *mut c_void {
    without_provenance_mut(0x10000 + 16 * role as usize)
}

fn resolved(stamp: impl Fn(Role) -> Version) -> [Resolved; 10] {
    [
        Color,
        Scratch,
        Depth,
        Motion,
        Exposure,
        GuideDiffuse,
        GuideSpecular,
        GuideNormal,
        GuideHit,
        GuideReactive,
    ]
    .map(|role| Resolved {
        pointer: ptr(role),
        role,
        version: stamp(role),
    })
}

fn stamp(role: Role) -> Version {
    Version {
        resource: 100 + role as u64,
        write: 8,
    }
}

fn create() -> [Entry; 19] {
    [
        (c"CreationNodeMask", U32(1)),
        (c"VisibilityNodeMask", U32(1)),
        (c"Width", U32(2560)),
        (c"Height", U32(1440)),
        (c"OutWidth", U32(2560)),
        (c"OutHeight", U32(1440)),
        (c"PerfQualityValue", I32(2)),
        (c"DLSS.Feature.Create.Flags", I32(0x4b)),
        (c"DLSS.Enable.Output.Subrects", I32(0)),
        (c"FreeMemOnReleaseFeature", I32(1)),
        (c"DLSS.Denoise.Mode", I32(1)),
        (c"DLSS.Roughness.Mode", I32(1)),
        (c"DLSS.Use.HW.Depth", I32(1)),
        (c"RayReconstruction.Hint.Render.Preset.DLAA", U32(6)),
        (c"RayReconstruction.Hint.Render.Preset.Quality", U32(6)),
        (c"RayReconstruction.Hint.Render.Preset.Balanced", U32(6)),
        (c"RayReconstruction.Hint.Render.Preset.Performance", U32(6)),
        (
            c"RayReconstruction.Hint.Render.Preset.UltraPerformance",
            U32(6),
        ),
        (c"RayReconstruction.Hint.Render.Preset.UltraQuality", U32(6)),
    ]
}

fn evaluate(reset: bool, wtv: Option<&Matrix>, vtc: Option<&Matrix>) -> [Entry; 25] {
    [
        (c"Color", Resource(ptr(Color))),
        (c"Output", Resource(ptr(Scratch))),
        (c"Depth", Resource(ptr(Depth))),
        (c"MotionVectors", Resource(ptr(Motion))),
        (c"ExposureTexture", Resource(ptr(Exposure))),
        (c"Jitter.Offset.X", F32(-0.0)),
        (c"Jitter.Offset.Y", F32(0.125)),
        (c"MV.Scale.X", F32(-1712.0)),
        (c"MV.Scale.Y", F32(1.0)),
        (c"Reset", I32(i32::from(reset))),
        (c"Sharpness", F32(0.0)),
        (c"DLSS.Render.Subrect.Dimensions.Width", U32(1712)),
        (c"DLSS.Render.Subrect.Dimensions.Height", U32(960)),
        (c"DLSS.Pre.Exposure", F32(0.25)),
        (c"DLSS.Exposure.Scale", F32(1.0)),
        (c"FrameTimeDeltaInMsec", F32(16.875)),
        (c"DLSS.Input.DiffuseAlbedo", Resource(ptr(GuideDiffuse))),
        (c"DLSS.Input.SpecularAlbedo", Resource(ptr(GuideSpecular))),
        (c"GBuffer.Normals", Resource(ptr(GuideNormal))),
        (c"GBuffer.Roughness", Resource(null_mut())),
        (c"DLSSD.SpecularHitDistance", Resource(ptr(GuideHit))),
        (
            c"DLSS.Input.Bias.Current.Color.Mask",
            Resource(ptr(GuideReactive)),
        ),
        (c"GBuffer.SpecularMvec", Resource(null_mut())),
        (
            c"WorldToViewMatrix",
            Pointer(wtv.map_or(null(), |m| m.as_ptr().cast())),
        ),
        (
            c"ViewToClipMatrix",
            Pointer(vtc.map_or(null(), |m| m.as_ptr().cast())),
        ),
    ]
}

fn record(entries: &[Entry]) -> Recorder {
    let mut r = Recorder::new(map());
    for &(name, value) in entries {
        r.observe(map(), name, value);
    }
    r
}

pub(in crate::dlss::reconstruction) fn fixture(
    version: impl Fn(Role) -> Version,
    reset: bool,
) -> (Creation, Snapshot) {
    let creation = record(&create()).creation(map(), 13).unwrap();
    let snapshot = record(&evaluate(reset, None, None))
        .evaluation(map(), &resolved(version), None, None)
        .unwrap();
    (creation, snapshot)
}

#[test]
fn captures_effective_values_and_producer_stamps() {
    let (feature, e) = fixture(stamp, true);
    assert_eq!(feature.maximum, [2560, 1440]);
    assert_eq!(feature.presets, [6; 6]);
    assert_eq!(feature.flags, 0x4b);
    assert_eq!(e.jitter, [0x8000_0000, 0x3e00_0000]);
    assert_eq!(e.motion_scale, [(-1712f32).to_bits(), 1f32.to_bits()]);
    assert_eq!(e.reset, 1);
    assert_eq!(e.render, [1712, 960]);
    assert_eq!(e.pre_exposure, 0.25f32.to_bits());
    assert_eq!(e.frame_ms, 16.875f32.to_bits());
    assert_eq!(e.world_to_view, None);
    assert_eq!(e.view_to_clip, None);
    assert_eq!(e.resources.output, stamp(Scratch));
    assert_eq!(e.resources.mask, Some(stamp(GuideReactive)));
    assert_eq!(e.resources.normals, stamp(GuideNormal));
    assert_eq!(e.resources.hit, Some(stamp(GuideHit)));
    assert_eq!(e.resources.roughness, None);
    assert_eq!(e.resources.specular_motion, None);
    assert_eq!(e.matches_call(Some(false), &[0; 16]), Err(Refusal::History));
    assert_eq!(e.matches_call(None, &[0; 16]), Err(Refusal::History));
}

#[test]
fn requires_every_setter_once_in_order_on_the_actual_map() {
    let reject = |entries: &[Entry], finish: fn(Recorder) -> Check| {
        for i in 0..entries.len() {
            let mut bad = entries.to_vec();
            bad.remove(i);
            assert_eq!(finish(record(&bad)), Err(Refusal::Parameters));
            let mut bad = entries.to_vec();
            bad[i].0 = entries[(i + 1) % entries.len()].0;
            assert_eq!(finish(record(&bad)), Err(Refusal::Parameters));
            bad[i].0 = c"unknown";
            assert_eq!(finish(record(&bad)), Err(Refusal::Parameters));
            bad[i] = entries[i];
            bad[i].1 = match entries[i].1 {
                U32(x) => I32(x as i32),
                I32(x) => U32(x as u32),
                F32(x) => U32(x.to_bits()),
                Resource(p) => Pointer(p.cast_const()),
                Pointer(p) => Resource(p.cast_mut()),
            };
            assert_eq!(finish(record(&bad)), Err(Refusal::Parameters));
            bad = entries.to_vec();
            bad.swap(i, (i + 1) % entries.len());
            assert_eq!(finish(record(&bad)), Err(Refusal::Parameters));
            bad = entries.to_vec();
            bad.insert(i, entries[i]);
            assert_eq!(finish(record(&bad)), Err(Refusal::Parameters));
        }
        let mut r = record(&entries[..3]);
        r.observe(ptr(Albedo), entries[3].0, entries[3].1);
        for &(name, value) in &entries[3..] {
            r.observe(map(), name, value);
        }
        assert_eq!(finish(r), Err(Refusal::Parameters));
    };
    reject(&create(), |r| r.creation(map(), 13).map(drop));
    reject(&evaluate(true, None, None), |r| {
        r.evaluation(map(), &resolved(stamp), None, None).map(drop)
    });
    assert!(record(&create()).creation(null_mut(), 13).is_err());
    assert!(record(&create()).creation(ptr(Albedo), 13).is_err());
}

#[test]
fn refuses_unverified_creation_and_invalid_effective_scalars() {
    assert_eq!(record(&create()).creation(map(), 1), Err(Refusal::Profile));
    for i in 0..19 {
        let mut bad = create();
        bad[i].1 = match bad[i].1 {
            U32(_) => U32(u32::MAX),
            I32(_) => I32(-1),
            _ => unreachable!(),
        };
        assert_eq!(
            record(&bad).creation(map(), 13),
            Err(Refusal::Profile),
            "create setter {i}"
        );
    }
    let mut ceiling = create();
    ceiling[2].1 = U32(1712);
    ceiling[3].1 = U32(960);
    assert_eq!(
        record(&ceiling).creation(map(), 13).unwrap().maximum,
        [1712, 960]
    );
    ceiling[2].1 = U32(1711);
    assert_eq!(record(&ceiling).creation(map(), 13), Err(Refusal::Profile));

    for (i, value) in [
        (5, F32(f32::NAN)),
        (6, F32(f32::INFINITY)),
        (7, F32(-0.0)),
        (8, F32(0.0)),
        (9, I32(2)),
        (10, F32(-0.0)),
        (11, U32(2560)),
        (12, U32(959)),
        (13, F32(-1.0)),
        (13, F32(f32::NAN)),
        (14, F32(0.5)),
        (15, F32(0.0)),
        (15, F32(f32::INFINITY)),
    ] {
        let mut bad = evaluate(true, None, None);
        bad[i].1 = value;
        assert_eq!(
            record(&bad).evaluation(map(), &resolved(stamp), None, None),
            Err(Refusal::Parameters),
            "evaluate setter {i}"
        );
    }
}

#[test]
fn resolves_only_exact_role_versions_and_explicit_nulls() {
    let e = evaluate(false, None, None);
    let check = |entries: &[Entry], table: &[Resolved]| {
        record(entries).evaluation(map(), table, None, None)
    };
    let bindings = resolved(stamp);
    for i in [0, 1, 2, 3, 4, 16, 17, 18, 19, 20, 21, 22] {
        let mut bad = e;
        bad[i].1 = Resource(ptr(Output));
        assert_eq!(check(&bad, &bindings), Err(Refusal::Binding));
    }
    let mut swapped = e;
    swapped[16].1 = Resource(ptr(GuideSpecular));
    swapped[17].1 = Resource(ptr(GuideDiffuse));
    assert_eq!(check(&swapped, &bindings), Err(Refusal::Binding));
    let mutations: &[fn(&mut [Resolved; 10])] = &[
        |r| r[0].pointer = null_mut(),
        |r| r[0].pointer = r[1].pointer,
        |r| r[0].role = r[1].role,
        |r| r[0].version.resource = r[1].version.resource,
        |r| r[0].version.write = 0,
        |r| r[0].version.resource = 0,
    ];
    for change in mutations {
        let mut bad = bindings;
        change(&mut bad);
        assert_eq!(check(&e, &bad), Err(Refusal::Version));
    }
    let mut partial = e;
    partial[4].1 = Resource(null_mut());
    partial[20].1 = Resource(null_mut());
    let mut table = bindings.to_vec();
    table.retain(|r| !matches!(r.role, Exposure | GuideHit));
    assert_eq!(check(&partial, &bindings), Err(Refusal::Binding));
    assert_eq!(check(&e, &table), Err(Refusal::Binding));
    let s = check(&partial, &table).unwrap();
    assert_eq!(s.resources.hit, None);
    assert_eq!(s.resources.exposure, None);
    table.push(Resolved {
        pointer: ptr(Output),
        role: Output,
        version: stamp(Output),
    });
    assert_eq!(check(&partial, &table), Err(Refusal::Binding));
}

#[test]
fn checks_matrix_sources_row_order_and_guide_camera() {
    let wtv: Matrix = [
        [0.0, 1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [4.0, -0.0, -2.0, 1.0],
    ];
    let vtc = crate::dlss::view_to_clip([0.1, 1000.0], 1.1, 1712.0 / 960.0, true).unwrap();
    let bindings = resolved(stamp);
    for view in [None, Some(&wtv)] {
        for projection in [None, Some(&vtc)] {
            let entries = evaluate(true, view, projection);
            let s = record(&entries)
                .evaluation(map(), &bindings, view, projection)
                .unwrap();
            assert_eq!(
                s.world_to_view,
                view.map(|m| m.map(|r| r.map(f32::to_bits)))
            );
            assert_eq!(
                s.view_to_clip,
                projection.map(|m| m.map(|r| r.map(f32::to_bits)))
            );
            assert!(s.matches_call(Some(true), &[0; 16]).is_ok());
        }
    }
    let entries = evaluate(true, Some(&wtv), Some(&vtc));
    let check = |w: Option<&Matrix>, v: Option<&Matrix>| {
        record(&entries).evaluation(map(), &bindings, w, v)
    };
    assert_eq!(check(None, Some(&vtc)), Err(Refusal::Parameters));
    assert_eq!(check(Some(&vtc), Some(&wtv)), Err(Refusal::Parameters));
    let same_values = wtv;
    assert_eq!(
        check(Some(&same_values), Some(&vtc)),
        Err(Refusal::Parameters)
    );
    let mut bad = wtv;
    bad[3][1] = f32::INFINITY;
    let entries = evaluate(true, Some(&bad), None);
    assert_eq!(
        record(&entries).evaluation(map(), &bindings, Some(&bad), None),
        Err(Refusal::Parameters)
    );
    let mut bad = vtc;
    bad[2][3] = 1.0;
    let entries = evaluate(true, None, Some(&bad));
    assert_eq!(
        record(&entries).evaluation(map(), &bindings, None, Some(&bad)),
        Err(Refusal::Parameters)
    );
    let snapshot = check(Some(&wtv), Some(&vtc)).unwrap();
    let mut guide = [0; 16];
    guide[3] = 1;
    guide[5] = (-1f32).to_bits();
    guide[7] = 1f32.to_bits();
    guide[8] = 1f32.to_bits();
    guide[11] = 1f32.to_bits();
    guide[14] = 1f32.to_bits();
    assert!(snapshot.matches_call(Some(true), &guide).is_ok());
    assert_eq!(
        fixture(stamp, true).1.matches_call(Some(true), &guide),
        Err(Refusal::Parameters)
    );
    guide.swap(5, 8);
    assert_eq!(
        snapshot.matches_call(Some(true), &guide),
        Err(Refusal::Parameters)
    );
}
