//! CPU-only fixtures use dimensions from the lab profile. They contain no
//! title data, live pointers, GPU allocations or assumed-ready fences.
use super::images::{Footprint, Layout, Role, Texture, Version};
use super::*;
use Role::*;
use std::cell::Cell;
use std::rc::Rc;

fn evaluation(second: bool) -> Evaluation {
    let n = u64::from(second);
    let stamp = |role: Role| Version {
        resource: 1 + role as u64,
        write: 10 + n,
    };
    let mut images = Vec::new();
    for (role, format, view, texel) in [
        (Albedo, 27, 29, 4),
        (NormalGloss, 28, 28, 4),
        (Specular, 28, 28, 4),
        (Hit, 54, 54, 2),
        (Color, 10, 10, 8),
        (Depth, 39, 41, 4),
        (Motion, 34, 34, 4),
        (Exposure, 41, 41, 4),
        (GuideDiffuse, 10, 10, 8),
        (GuideSpecular, 10, 10, 8),
        (GuideNormal, 10, 10, 8),
        (GuideHit, 54, 54, 2),
        (GuideReactive, 61, 61, 1),
        (Scratch, 10, 10, 8),
        (Output, 10, 10, 8),
    ] {
        let size: [u32; 2] = match role {
            Scratch | Output => [2560, 1440],
            Exposure => [1, 1],
            Hit => [856, 480],
            _ => [1712, 960],
        };
        let layout = if matches!(role, Scratch | Output) {
            Layout::Uav
        } else {
            Layout::ShaderRead
        };
        let row = size[0] * texel;
        let pitch = row.next_multiple_of(256);
        let capacity = u64::from(pitch) * u64::from(size[1] - 1) + u64::from(row);
        let allocated = capacity.next_multiple_of(65536);
        images.push(Image {
            role,
            version: stamp(role),
            pinned_and_resident: true,
            texture: Texture {
                size,
                format,
                view,
                dimension: 3,
                mips: 1,
                layers: 1,
                planes: 1,
                samples: [1, 0],
                subresource: 0,
                default_mapping: true,
                uav: true,
                initial: layout,
                restored: layout,
                heap: stamp(role).resource,
                start: 0,
                bytes: allocated,
            },
            copy: Footprint {
                buffer: 100 * (n + 1) + role as u64,
                dedicated: true,
                offset: 0,
                extent: [size[0], size[1], 1],
                format,
                pitch,
                capacity,
                allocated,
            },
        });
    }
    let mut guide_words = [0; 16];
    guide_words[..3].copy_from_slice(&[1712, 960, 0.5f32.to_bits()]);
    guide_words[15] = 15;
    let (creation, ngx) = parameters::tests::fixture(stamp, !second);
    let links = Links {
        srvs: [Albedo, NormalGloss, NormalGloss, Specular, Hit, Color].map(|r| Some(stamp(r))),
        uavs: [
            GuideDiffuse,
            GuideSpecular,
            GuideNormal,
            GuideHit,
            GuideReactive,
        ]
        .map(|r| Some(stamp(r))),
        ngx,
        sharpen: [stamp(Scratch), stamp(Output)],
    };
    Evaluation {
        feature: Feature {
            context: 3,
            instance: 9,
            identity: [42; 32],
            creation,
        },
        dispatch: 250 + n,
        attempt: 800 + n,
        prior: if second {
            Prior::SuccessfulRr
        } else {
            Prior::SuccessfulSr
        },
        rr_reset: Some(!second),
        created_feature: false,
        list: 17 + n,
        present: 1000 + n,
        gbuffer_frame: 999 + n,
        no_intervening_work_or_queries: true,
        original_hdr_rcas: true,
        guide_words,
        sharpen_words: [2560, 1440, 0.2f32.to_bits(), 0],
        links,
        images,
    }
}

fn image(e: &mut Evaluation, role: Role) -> &mut Image {
    e.images.iter_mut().find(|i| i.role == role).unwrap()
}

#[test]
fn reconstruction_rejects_lost_or_unproven_history() {
    let mut first = evaluation(false);
    let second = evaluation(true);
    first.check(None).unwrap();
    second.check(Some(&first)).unwrap();
    assert!(second.check(None).is_err());
    assert!(first.check(Some(&second)).is_err());
    let changes: &[fn(&mut Evaluation)] = &[
        |e| e.prior = Prior::Unknown,
        |e| e.feature.instance += 1,
        |e| e.feature.context += 1,
        |e| e.feature.identity[0] ^= 1,
        |e| e.feature.creation.flags ^= 1,
        |e| e.feature.creation.presets[2] = 13,
        |e| e.feature.creation.roughness = 0,
        |e| e.feature.creation.maximum[0] -= 1,
        |e| e.links.ngx.reset = 1,
        |e| e.links.ngx.frame_ms = f32::NAN.to_bits(),
        |e| e.links.ngx.render[0] -= 1,
        |e| e.created_feature = true,
        |e| e.dispatch += 1,
        |e| e.attempt += 1,
        |e| e.rr_reset = None,
        |e| e.rr_reset = Some(true),
        |e| e.list = 17,
        |e| e.present -= 2,
        |e| e.gbuffer_frame = e.present + 1,
        |e| e.gbuffer_frame = e.present - 5,
        |e| e.no_intervening_work_or_queries = false,
        |e| e.original_hdr_rcas = false,
        |e| e.sharpen_words[2] ^= 1,
        |e| e.guide_words[15] ^= 8,
        |e| e.guide_words[3] = 1,
    ];
    for (n, change) in changes.iter().enumerate() {
        let mut bad = second.clone();
        change(&mut bad);
        assert!(bad.check(Some(&first)).is_err(), "history mutation {n}");
    }
    first.dispatch = u64::MAX;
    assert_eq!(second.check(Some(&first)), Err(Refusal::History));
    first.rr_reset = Some(false);
    assert_eq!(first.check(None), Err(Refusal::History));
}

#[test]
fn reconstruction_requires_real_links_including_optional_views() {
    let full = evaluation(false);
    let changes: &[fn(&mut Evaluation)] = &[
        |e| e.links.srvs.swap(1, 3),
        |e| e.links.srvs[2] = None,
        |e| e.links.uavs.swap(0, 1),
        |e| e.links.ngx.resources.diffuse.write += 1,
        |e| e.links.ngx.resources.roughness = Some(e.links.ngx.resources.normals),
        |e| e.links.ngx.resources.mask = None,
        |e| e.links.ngx.resources.hit = None,
        |e| e.links.ngx.resources.specular_motion = Some(e.links.ngx.resources.motion),
        |e| e.links.ngx.resources.output = e.links.sharpen[1],
        |e| e.links.sharpen[0].write -= 1,
        |e| e.links.sharpen.swap(0, 1),
        |e| e.images.retain(|i| i.role != Output),
    ];
    for (n, change) in changes.iter().enumerate() {
        let mut bad = full.clone();
        change(&mut bad);
        assert!(bad.check(None).is_err(), "binding mutation {n}");
    }
    let mut minimal = full;
    minimal
        .images
        .retain(|i| !matches!(i.role, Hit | GuideHit | Exposure));
    minimal.links.ngx.resources.exposure = None;
    minimal.links.ngx.resources.hit = None;
    minimal.links.srvs[4] = None;
    minimal.links.uavs[3] = None;
    minimal.guide_words[15] = 2;
    minimal.check(None).unwrap();
}

#[test]
fn reconstruction_checks_footprints_capacity_and_real_allocation_ranges() {
    let mut full = evaluation(false);
    let target = image(&mut full, Output);
    assert_eq!(target.tight_bytes().unwrap(), 29_491_200);
    let changes: &[fn(&mut Image)] = &[
        |i| i.copy.buffer = 0,
        |i| i.copy.dedicated = false,
        |i| i.copy.offset = 512,
        |i| i.copy.pitch += 256,
        |i| i.copy.extent[1] -= 1,
        |i| i.copy.format = 28,
        |i| i.copy.capacity -= 1,
        |i| i.copy.allocated = i.copy.capacity - 1,
        |i| i.pinned_and_resident = false,
        |i| i.texture.start = u64::MAX,
        |i| i.texture.bytes = 1,
        |i| i.texture.dimension = 4,
        |i| i.texture.mips += 1,
        |i| i.texture.layers += 1,
        |i| i.texture.samples[0] = 2,
        |i| i.texture.subresource = 1,
        |i| i.texture.default_mapping = false,
        |i| i.texture.size[0] = u32::MAX,
        |i| i.texture.view = 28,
        |i| i.texture.restored = Layout::ShaderRead,
        |i| i.texture.uav = false,
    ];
    for (n, change) in changes.iter().enumerate() {
        let mut bad = *target;
        change(&mut bad);
        assert!(bad.tight_bytes().is_err(), "footprint mutation {n}");
    }
    let albedo = image(&mut full, Albedo);
    albedo.texture.view = 28;
    assert_eq!(albedo.tight_bytes(), Err(Refusal::Texture));
    albedo.texture.view = 29;
    let depth = image(&mut full, Depth);
    depth.texture.planes = 2;
    assert_eq!(depth.tight_bytes(), Err(Refusal::Texture));
    depth.texture.planes = 1;
    let reactive = image(&mut full, GuideReactive);
    assert_eq!(reactive.tight_bytes().unwrap(), 1712 * 960);
    reactive.copy.capacity -= 1;
    assert_eq!(reactive.tight_bytes(), Err(Refusal::Footprint));
    reactive.copy.capacity = u64::from(reactive.copy.pitch) * 960;
    full.check(None).unwrap();
    image(&mut full, Output).copy.allocated = u64::MAX;
    assert_eq!(full.check(None), Err(Refusal::Budget));
}

#[test]
fn reconstruction_rejects_aliases_and_reused_producer_versions() {
    let mut first = evaluation(false);
    let a = *image(&mut first, Scratch);
    let b = image(&mut first, Output);
    b.texture.heap = a.texture.heap;
    b.texture.start = a.texture.bytes - 1;
    assert_eq!(first.check(None), Err(Refusal::Version));
    image(&mut first, Output).texture.start += 1;
    first.check(None).unwrap();

    let first = evaluation(false);
    let mut next = evaluation(true);
    let old = first.images.iter().find(|i| i.role == Scratch).unwrap();
    image(&mut next, Scratch).version = old.version;
    next.links.ngx.resources.output = old.version;
    next.links.sharpen[0] = old.version;
    assert_eq!(next.check(Some(&first)), Err(Refusal::Version));
    let mut next = evaluation(true);
    image(&mut next, Scratch).copy.buffer = old.copy.buffer;
    assert_eq!(next.check(Some(&first)), Err(Refusal::Version));
    let mut next = evaluation(true);
    // A fresh logical resource on the same physical range still needs
    // alias evidence, absent from this first compact profile.
    let version = Version {
        resource: 500,
        write: 1,
    };
    image(&mut next, Scratch).version = version;
    next.links.ngx.resources.output = version;
    next.links.sharpen[0] = version;
    assert_eq!(next.check(Some(&first)), Err(Refusal::Version));
}

fn sent(fence: u64) -> Submission {
    Submission {
        queue: 0,
        serial: fence,
        position: 0,
        fence,
    }
}

struct Reader(Rc<Cell<u8>>);

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}

fn pair(drops: &Rc<Cell<u8>>) -> Pair<Reader, u64> {
    let mut p = Pair::new();
    for second in [false, true] {
        p.admit(evaluation(second), Reader(drops.clone())).unwrap();
    }
    p
}

#[test]
fn reconstruction_fence_releases_readers_but_only_retirement_publishes() {
    let drops = Rc::new(Cell::new(0));
    let mut p = pair(&drops);
    p.submitted(17, sent(40)).unwrap();
    p.submitted(18, sent(42)).unwrap();
    assert!(!p.landed(17, 0, 39, |_, _| panic!("early map")).unwrap());
    assert_eq!(drops.get(), 0);
    // A later observed fence can retire first. The known GPU order wins.
    assert!(p.landed(18, 0, 42, |e, _| Some(e.attempt)).unwrap());
    assert_eq!(drops.get(), 1);
    assert!(p.retired(18).unwrap().is_none());
    assert!(p.landed(17, 0, 43, |e, _| Some(e.attempt)).unwrap());
    assert_eq!(drops.get(), 2);
    let clip = p.retired(17).unwrap().unwrap();
    assert_eq!(clip[0].evaluation.list, 17);
    assert_eq!(clip[1].submission.fence, 42);
    assert_eq!([clip[0].cpu, clip[1].cpu], [800, 801]);
    assert_eq!(p.retired(17).unwrap_err(), Refusal::Closed);
}

#[test]
fn reconstruction_accepts_proven_batch_order_and_retired_first_frame() {
    for same_batch in [true, false] {
        let mut p = Pair::new();
        p.admit(evaluation(false), ()).unwrap();
        p.submitted(17, sent(1)).unwrap();
        let mark = if same_batch {
            Submission {
                position: 1,
                ..sent(1)
            }
        } else {
            p.landed(17, 0, 1, |_, _| Some(())).unwrap();
            assert!(p.retired(17).unwrap().is_none());
            sent(2)
        };
        p.admit(evaluation(true), ()).unwrap();
        p.submitted(18, mark).unwrap();
        if same_batch {
            p.landed(17, 0, 1, |_, _| Some(())).unwrap();
            assert!(p.retired(17).unwrap().is_none());
        }
        p.landed(18, 0, mark.fence, |_, _| Some(())).unwrap();
        assert!(p.retired(18).unwrap().is_some());
    }
}

#[test]
fn reconstruction_abandon_or_repeat_invalidates_without_early_release() {
    let drops = Rc::new(Cell::new(0));
    let mut p = pair(&drops);
    p.submitted(17, sent(5)).unwrap();
    assert_eq!(p.retired(18).unwrap_err(), Refusal::Abandoned);
    assert_eq!(drops.get(), 1);
    assert_eq!(
        p.landed(17, 0, 5, |_, _| panic!("invalid clip")),
        Err(Refusal::Abandoned)
    );
    assert_eq!(drops.get(), 2);

    let mut p = pair(&drops);
    p.submitted(17, sent(5)).unwrap();
    assert_eq!(p.submitted(17, sent(8)), Err(Refusal::QueueOrder));
    assert!(p.landed(17, 0, 5, |_, _| panic!()).is_err());
    assert_eq!(drops.get(), 2);
    assert!(p.landed(17, 0, 8, |_, _| panic!()).is_err());
    assert_eq!(drops.get(), 3);
    assert!(p.retired(18).is_err());
    assert_eq!(drops.get(), 4);

    let mut p = pair(&drops);
    p.submitted(17, sent(5)).unwrap();
    p.landed(17, 0, 5, |_, _| Some(9)).unwrap();
    assert!(p.submitted(17, sent(6)).is_err());
    assert!(p.landed(17, 0, 6, |_, _| panic!()).is_err());
    assert!(p.retired(17).is_err());
}

#[test]
fn reconstruction_rejects_forged_completion_or_submission_order() {
    let drops = Rc::new(Cell::new(0));
    for mark in [
        sent(4),
        sent(5),
        Submission {
            queue: 1,
            ..sent(6)
        },
        Submission {
            serial: 5,
            position: 1,
            ..sent(6)
        },
        sent(u64::MAX),
    ] {
        let mut p = pair(&drops);
        p.submitted(17, sent(5)).unwrap();
        assert_eq!(p.submitted(18, mark), Err(Refusal::QueueOrder));
    }
    let mut p = pair(&drops);
    assert_eq!(p.submitted(18, sent(8)), Err(Refusal::QueueOrder));
    for (queue, value) in [(1, 5), (0, u64::MAX)] {
        let mut p = pair(&drops);
        p.submitted(17, sent(5)).unwrap();
        assert_eq!(
            p.landed(17, queue, value, |_, _| panic!()),
            Err(Refusal::Completion)
        );
    }
    let mut p = pair(&drops);
    p.submitted(17, sent(5)).unwrap();
    assert_eq!(p.retired(17).unwrap_err(), Refusal::Completion);
    let mut p = pair(&drops);
    p.submitted(17, sent(5)).unwrap();
    assert_eq!(p.landed(17, 0, 5, |_, _| None), Err(Refusal::Readback));
}

#[test]
fn reconstruction_rejects_late_batch_join_and_drains_a_wrong_queue() {
    let drops = Rc::new(Cell::new(0));
    let mut p = pair(&drops);
    p.submitted(17, sent(7)).unwrap();
    p.landed(17, 0, 7, |_, _| Some(4)).unwrap();
    assert_eq!(
        p.submitted(
            18,
            Submission {
                position: 1,
                ..sent(7)
            }
        ),
        Err(Refusal::QueueOrder)
    );
    assert!(p.landed(18, 0, 7, |_, _| panic!()).is_err());
    assert_eq!(drops.get(), 2);
    let mut p = pair(&drops);
    p.submitted(17, sent(7)).unwrap();
    assert_eq!(
        p.submitted(
            17,
            Submission {
                queue: 1,
                ..sent(3)
            }
        ),
        Err(Refusal::QueueOrder)
    );
    assert!(p.landed(17, 0, 7, |_, _| panic!()).is_err());
    assert_eq!(drops.get(), 2);
    assert!(p.landed(17, 1, 3, |_, _| panic!()).is_err());
    assert_eq!(drops.get(), 3);
}
