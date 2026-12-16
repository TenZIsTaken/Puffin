//! Windows SDK only. No PSOs, caches or device work. Archive a single,
//! fixed experiment so that rejections cannot silently shrink the cohort.
use super::*;
use emit::validator::Validator;
use std::io::Write;

const PAIRS: [&str; 5] = [
    "4d13d75c51c8ffca+0fb6c60a7fb33330",
    "adc5c689b0552cc2+64ea0f3428db6a24",
    "adc5c689b0552cc2+d3bf7d8dc468a3d7",
    "b7a81f5b96f4ca93+43e24028d4a1faef",
    "b7a81f5b96f4ca93+ee78da6862364ddd",
];

fn mapping(mesh: &str) -> (usize, &[(u8, u32)]) {
    match mesh {
        "4d13d75c51c8ffca" => (9, &[(2, 0), (0, 55), (0, 120), (1, 9)]),
        "adc5c689b0552cc2" => (8, &[(1, 0), (0, 55), (0, 147), (1, 5), (1, 10), (2, 0)]),
        "b7a81f5b96f4ca93" => (8, &[]),
        _ => panic!("unexpected mesh"),
    }
}

#[test]
#[ignore = "five private unlinked MS+PS pairs, fresh output and Windows SDK, no device"]
fn archived_joint_records() {
    for key in [
        "LARP_MESH_FINAL_INDICES",
        "LARP_MESH_SCHEDULE",
        "LARP_MESH_EARLY_COUNTS",
        "LARP_DENSE_USER_DATA",
        "LARP_BOUNDED_STRIDE_LOADS",
        "LARP_PACKED_RECORDS",
        "LARP_TABLE_FORWARD",
        "LARP_MESH_SHARED_PREFIX",
    ] {
        assert!(
            matches!(std::env::var(key).as_deref(), Ok("1" | "report")),
            "{key}"
        );
    }
    assert_eq!(
        std::env::var("LARP_INDEXED_SRVS").as_deref(),
        Ok("adaptive")
    );
    assert!(std::env::var_os("LARP_MESH_REPEAT_FUSE").is_none());
    let list = std::env::var("LARP_TEST_GRAPHICS_PAIRS").unwrap();
    let mut supplied = list.split(',').collect::<Vec<_>>();
    supplied.sort_unstable();
    assert_eq!(supplied.as_slice(), PAIRS);
    let keys = PAIRS.iter().flat_map(|key| key.split('+')).collect();
    let archive = recorded(&keys);
    let dir = std::path::PathBuf::from(std::env::var_os("LARP_TEST_JOINT_DIR").unwrap());
    assert!(dir.is_absolute());
    std::fs::create_dir(&dir).unwrap();
    let mut sdk = Validator::load(Some(&Validator::default_path().unwrap())).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    let heap = emit::heap_view_slot();
    assert_eq!(heap, 1);
    let mut accepted = 0;
    for key in PAIRS {
        let (first, pixel) = key.split_once('+').unwrap();
        let (ms_source, ps_source) = (&archive[first], &archive[pixel]);
        let ms = emit::translate(ms_source).unwrap();
        let ps = emit::translate(ps_source).unwrap();
        assert_eq!((ms.stage, ps.stage), (HwStage::Ms, HwStage::Ps));
        assert!(
            emit::link_mesh(ms_source, &ms.dxil, &ps.dxil, false)
                .unwrap()
                .is_none()
        );
        let (start, entries) = mapping(first);
        let ordinary = ms.user_data_dwords();
        let pixel_words = ps.user_data_dwords();
        assert_eq!(start, ms.user_data.len());
        assert_eq!(ordinary, (start as u32).next_multiple_of(4));
        assert_eq!(ordinary + pixel_words, 20);
        for h in [&ms, &ps] {
            assert!(
                h.user_data
                    .iter()
                    .enumerate()
                    .all(|(i, w)| w.index == i as u32)
            );
        }
        let mut save = |label: &str, blob: &[u8]| {
            // The SDK may sign its argument. Keep the emitter's exact bytes.
            sdk.validate(&mut blob.to_vec()).unwrap();
            let path = dir.join(format!("{first}.{pixel}.{label}.dxil"));
            std::fs::File::create_new(path)
                .unwrap()
                .write_all(blob)
                .unwrap();
        };
        let prefix = verified_packet_prefix(ms_source, &ms).unwrap();
        assert!(prefix == ms.dxil);
        save("ordinary.ms", &prefix);
        save("ordinary.ps", &ps.dxil);
        let mut stale = ms.clone();
        stale.user_data[0].slot ^= 1;
        assert!(emit::project_mesh_tables(ms_source, &stale).is_none());
        if let Some(mesh) = emit::project_mesh_tables(ms_source, &ms) {
            assert!(!entries.is_empty() && mesh.entries.as_slice() == entries);
            assert!(mesh.dxil != ms.dxil);
            // Place the t252 words immediately after the dense MS fields,
            // including in the old tail padding, then align the PS once.
            let offset = mesh.width;
            assert_eq!(offset as usize, (start + entries.len()).next_multiple_of(4));
            assert_eq!(offset, 16);
            assert!(offset > ordinary);
            let suffix = offset + pixel_words;
            let width = (suffix + 2).next_multiple_of(4);
            assert!(width <= 64);
            let mut all = ps.promoted_srvs.clone();
            all.sort_unstable_by_key(|v| v.0);
            let selected = all
                .iter()
                .filter(|v| v.1 == 0 && matches!(v.2, 50 | 55))
                .collect::<Vec<_>>();
            assert_eq!(selected.len(), 2);
            assert_ne!(selected[0].2, selected[1].2);
            let regs = [selected[0].0, selected[1].0];
            assert!(regs[0] < regs[1]);
            let project = |host: &HostShader, at: u32, chosen: &[u8]| {
                emit::project_biased_pixel(ps_source, host, at, false, chosen, heap)
            };
            assert!(project(&ps, offset - 1, &regs).is_none());
            assert!(project(&ps, 64 - pixel_words, &regs).is_none());
            assert!(project(&ps, offset, &[regs[0], regs[0]]).is_none());
            let mut stale = ps.clone();
            stale.user_data[0].slot ^= 1;
            assert!(project(&stale, offset, &regs).is_none());
            let fallback = relocate_pixel(ps_source, &ps, offset).unwrap();
            let joint = project(&ps, offset, &regs).unwrap();
            assert!(joint != fallback && fallback != ps.dxil);
            // A loss of either placement proof selects both ordinary stages.
            // The shared record still starts the PS at the enlarged offset.
            assert!(relocate_pixel(ps_source, &ps, offset).unwrap() == fallback);
            assert!(relocate_pixel(ps_source, &ps, ordinary).unwrap() != fallback);
            save("joint.ms", &mesh.dxil);
            save("fallback.ps", &fallback);
            save("joint.ps", &joint);
            let sources = entries
                .iter()
                .map(|(s, e)| format!("{s}:{e}"))
                .collect::<Vec<_>>()
                .join(",");
            let raw = selected
                .iter()
                .map(|v| format!("{}:{}", v.0, v.3))
                .collect::<Vec<_>>()
                .join(",");
            let selectors = all
                .iter()
                .map(|(r, s, e, n)| format!("{r}:{s}:{e}:{n}"))
                .collect::<Vec<_>>()
                .join(",");
            eprintln!(
                "joint {key} start={start} entries={sources} offset={offset} suffix={suffix} width={width} heap={heap} raw={raw} selectors={selectors}"
            );
            accepted += 1;
        } else {
            assert!(entries.is_empty(), "unexpected mesh rejection {key}");
            eprintln!("joint-refused {key} reason=mesh");
        }
        assert!(REQUEST.get().is_none());
        assert!(emit::translate(ms_source).unwrap() == ms);
        assert!(emit::translate(ps_source).unwrap() == ps);
        assert!(verified_packet_prefix(ms_source, &ms).unwrap() == prefix);
    }
    assert_eq!(accepted, 3);
    eprintln!("joint-summary pairs=5 accepted=3 refused=2");
}
