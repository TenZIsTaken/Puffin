//! Isolated D3D12 recording test. Real committed textures and staged SRVs,
//! no title, shader, draw, queue submission or readback. Exercise the actual
//! table-entry path and HostList state rather than injecting reader receipts.

use super::{bucket, enabled};
use crate::descriptor::{self, DecodedRecord, stage};
use crate::draw::{Lasts, State};
use crate::{host, object, resource};
use larp_shader::ResourceType::Srv;
use std::ptr;
use std::sync::Arc;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::core::Interface;

const TARGET: u32 = D3D12_RESOURCE_STATE_RENDER_TARGET.0 as u32;

fn texture() -> (resource::Held, Arc<resource::HostTexture>) {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 32,
        Height: 32,
        DepthOrArraySize: 1,
        MipLevels: 2,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    // The emulated creation ABI uses the D3D12 field layouts. Ask for the
    // pageable interface supported by every resource and transfer our
    // reference to Held so the last Release runs the real resource destructor.
    const {
        assert!(size_of::<resource::HeapProperties>() == size_of::<D3D12_HEAP_PROPERTIES>());
        assert!(size_of::<resource::ResourceDesc>() == size_of::<D3D12_RESOURCE_DESC>());
        assert!(align_of::<resource::HeapProperties>() == align_of::<D3D12_HEAP_PROPERTIES>());
        assert!(align_of::<resource::ResourceDesc>() == align_of::<D3D12_RESOURCE_DESC>());
    }
    let mut this = ptr::null();
    let hr = resource::create_committed(
        ptr::null(),
        ptr::from_ref(&heap).cast(),
        0,
        ptr::from_ref(&desc).cast(),
        0,
        ptr::null(),
        &resource::PAGEABLE_IIDS[0],
        &mut this,
    );
    assert_eq!(hr, object::S_OK);
    let held = resource::held_texture(this as usize).unwrap();
    assert_eq!(object::release(this), 1);
    (
        held,
        resource::host_copy(this).expect("committed host texture"),
    )
}

#[test]
#[ignore = "isolated native Windows D3D12, replay, LARP_TEXTURE_READS=1, --exact"]
fn staged_texture_read_recovery() {
    assert!(std::env::args_os().any(|s| s == "--exact"), "run alone");
    assert!(enabled() && !host::hardware_host_attempted());
    let device = host::offline_host().expect("offline D3D12 hardware");
    assert_eq!(host::submissions(), (0, 0));

    let (a, ca) = texture();
    let id = |c: &resource::HostTexture| c.texture.as_raw() as usize;
    // Keep colliding allocations live so the allocator cannot immediately
    // recycle the same address. A collision deliberately forces a slow read.
    let mut others = Vec::new();
    for _ in 0..16 {
        let candidate = texture();
        let different = bucket(id(&ca)) != bucket(id(&candidate.1));
        others.push(candidate);
        if different {
            break;
        }
    }
    let (b, cb) = others.last().unwrap();
    assert_ne!(bucket(id(&ca)), bucket(id(cb)));

    let mut slots = Box::new([[0u64; 4]; 32]);
    let mut title = descriptor::test_view_heap();
    title.start = slots.as_mut_ptr() as u64;
    let heap = title.host().expect("shader-visible view heap");
    assert!(stage::region_in(&heap.heap));
    let key = ptr::from_ref(&*title) as usize;
    let sources = [(&a, &ca, 0), (&a, &ca, 1), (b, cb, 0)];
    for (i, &(resource, _, mip)) in sources.iter().enumerate() {
        let mut srv = [0u32; 10];
        srv[0] = DXGI_FORMAT_R8G8B8A8_UNORM.0 as u32;
        srv[1] = D3D12_SRV_DIMENSION_TEXTURE2D.0 as u32;
        srv[2] = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
        srv[4] = mip;
        srv[5] = 1;
        descriptor::create_srv(
            ptr::null(),
            resource.get(),
            &srv,
            slots[i].as_mut_ptr() as u64,
        );
    }
    let list = device.new_list().unwrap();
    let mut state = State::default();
    let bind = |s: &mut State, i: usize, read: bool, owed: bool| {
        s.seen.begin(&list, s.live.begin());
        let Some(record @ DecodedRecord::Staged(r)) = descriptor::record_from_words(slots[i])
        else {
            panic!("missing staged record {i}");
        };
        let entry = s
            .list_entry(
                &list,
                Some(i as u32),
                heap,
                key,
                true,
                Srv,
                read,
                None,
                Some(record),
            )
            .unwrap();
        assert_eq!(entry.owed, owed, "SRV {i}, read={read}");
        assert_eq!(entry.lasts, Lasts::Textures);
        let taken = stage::find(&r, &s.live).expect("active staged SRV");
        assert_eq!(taken.index(), entry.word);
        let owner = taken.texture().unwrap().side.copy.as_ref().unwrap();
        assert!(Arc::ptr_eq(owner, sources[i].1));
        let n = stage::numbered(entry.word).unwrap();
        assert!(s.seen.named.test(n));
        assert_eq!(s.seen.texture.test(n), !owed);
        n
    };

    let first = list.uses_key();
    let n = bind(&mut state, 0, false, true);
    assert!(!list.has_gpu_work() && !state.seen.readers.active());
    assert_eq!(list.last_use(&ca), None);
    assert_eq!(bind(&mut state, 0, true, false), n);
    let m = bind(&mut state, 1, true, false);
    assert_ne!(n, m);
    bind(&mut state, 2, true, false);
    let current = |s: &State, slot: usize| {
        let receipt = s
            .seen
            .readers
            .lookup(slot as u32)
            .expect("real read receipt");
        list.texture_marks.current(receipt)
    };
    assert!(current(&state, n) && current(&state, m));
    assert_eq!(bind(&mut state, 0, true, false), n);
    assert_eq!(list.uses_key(), (first.0, first.1 + 2));
    let epoch = list.texture_writes();
    assert!(list.uses(b.get(), cb, TARGET));
    assert_eq!(list.texture_writes(), epoch + 1);
    assert_eq!(bind(&mut state, 0, false, true), n);
    assert_eq!(list.uses_key(), (first.0, first.1 + 3));
    assert!(current(&state, n) && current(&state, m));
    // Direct readiness must recover without falling through to readable().
    assert_eq!(
        state.seen.ready(&list, n, Srv, true, true),
        Some(Lasts::Textures)
    );
    assert_eq!(bind(&mut state, 1, true, false), m);
    assert_eq!(list.last_use(&ca), Some(host::TEXTURE_READ));
    assert_eq!(list.last_use(cb), Some(TARGET));

    assert!(list.uses(a.get(), &ca, TARGET));
    assert!(!current(&state, n) && !current(&state, m));
    // Even a consecutive write which does not change the global class
    // must invalidate the owner's bucket before the early return.
    let mark = list.texture_marks.record(n as u32, id(&ca));
    assert!(!list.uses(a.get(), &ca, TARGET));
    assert!(!list.texture_marks.current(mark));
    assert_eq!(list.texture_writes(), epoch + 2);
    assert_eq!(state.seen.ready(&list, n, Srv, true, true), None);
    assert_eq!(bind(&mut state, 0, false, true), n);
    assert_eq!(list.last_use(&ca), Some(TARGET));
    assert_eq!(bind(&mut state, 0, true, false), n);
    assert!(current(&state, n) && !current(&state, m));
    assert_eq!(list.last_use(&ca), Some(host::TEXTURE_READ));
    assert_eq!(list.uses_key(), (first.0, first.1 + 5));
    list.stated(
        &ca,
        [0, 1, 0, 1, 0, 1],
        D3D12_BARRIER_LAYOUT_RENDER_TARGET.0 as u32,
        true,
    );
    assert!(!current(&state, n));
    bind(&mut state, 2, true, false);
    assert!(list.uses(b.get(), cb, TARGET));
    assert_eq!(state.seen.ready(&list, n, Srv, true, true), None);
    assert_eq!(bind(&mut state, 0, true, false), n);
    assert!(current(&state, n));

    // Reopen the physical list without ending the descriptor lease. Named
    // survives, but no old receipt may satisfy this recording's first use.
    let serial = state.live.serial();
    list.close();
    list.reset();
    assert_ne!(list.id(), first.0);
    state.seen.begin(&list, serial);
    assert!(state.seen.named.test(n) && !state.seen.readers.active());
    assert_eq!(bind(&mut state, 0, false, true), n);
    assert!(!list.has_gpu_work());
    assert_eq!(bind(&mut state, 0, true, false), n);
    assert!(list.has_gpu_work() && current(&state, n));
    list.close();
    state.tables_done();
    state.seen.begin(&list, state.live.begin());
    assert_ne!(state.live.serial(), serial);
    assert!(!state.seen.named.test(n) && !state.seen.readers.active());
    state.clear();
    list.release();
    assert_eq!(host::submissions(), (0, 0));
}
