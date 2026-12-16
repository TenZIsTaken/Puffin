use super::*;

const HALF: usize = 4096;

// A real volume layout with an inert texture. Opening it through hand_out
// would ask for a device and start the texture creation worker.
fn open_volume() -> u64 {
    let key = [4, 0, 0, 0, 64, 0, 64, 32, 28, 1, 0, 0x109, 0, 0];
    let shape = crate::texevents::handle_shape(&key, 0).unwrap();
    let change = Change {
        id: 0,
        first: 0,
        new: (0, shape.layout().desc.mips),
        shape: Some(shape),
        hosted: Some(Hosted::for_compaction_test(0)),
        open: 0,
        issued: false,
        done: BTreeSet::new(),
        name: None,
        checked_at: 0,
        found: false,
        found_hashes: None,
        hashes: Hashes::new(),
    };
    let r = Record {
        range: Range {
            kind: Kind::InPlace,
            texinfo: 0,
            class: 0,
            desc: key,
            first: 0,
            size: (2 * HALF) as u64,
            cpu_read: true,
            shifted: false,
            content: None,
        },
        key,
        shown: None,
        shown_name: None,
        shown_whole: false,
        shown_hashes: None,
        target: 0,
        changes: VecDeque::from([change]),
        next_change: 1,
        cpu_slices: BTreeMap::new(),
        cpu_image: None,
        loaded: None,
    };
    with_mips(|m| insert(m, r))
}

fn assert_half_pending(handle: u64, at: usize) {
    assert!(reads_pending(handle));
    with_mips(|m| {
        let b = &m.buffers[&at];
        assert_eq!(b.handle, handle);
        assert!(b.failed);
        assert_eq!(b.covered, HALF);
        assert_eq!(b.landed, BTreeMap::from([(HALF, 2 * HALF)]));
        let r = mip_record(m, handle).unwrap();
        assert_eq!(r.changes.len(), 1);
        let c = &r.changes[0];
        assert!(c.issued && c.done.is_empty());
        assert_eq!(c.open, 1);
        assert!(r.shown.is_none() && r.cpu_image.is_none());
    });
}

#[test]
fn cancelled_split_read_closes_only_after_both_halves_land_in_reverse_order() {
    let handle = open_volume();
    let at = read_into(handle, 0, (2 * HALF) as u64) as usize;
    let low = destination(at, HALF);
    let high = destination(at + HALF, HALF);
    issued(handle);
    let (memory, texture) = with_mips(|m| {
        let memory = Arc::downgrade(&m.buffers[&at].memory);
        let change = &mip_record(m, handle).unwrap().changes[0];
        (memory, Arc::downgrade(change.hosted.as_ref().unwrap()))
    });

    landed(high, false);
    assert_half_pending(handle, at);
    landed(low, false);
    assert!(!reads_pending(handle));
    assert!(memory.upgrade().is_none());
    assert!(texture.upgrade().is_none(), "no upload or show may retain the texture");
    with_mips(|m| {
        let r = mip_record(m, handle).unwrap();
        assert!(r.changes.is_empty());
        assert!(r.shown.is_none() && r.cpu_image.is_none());
    });
    release(handle);
}

#[test]
fn dropping_a_split_read_without_landing_it_leaves_the_change_pending() {
    let handle = open_volume();
    let at = read_into(handle, 0, (2 * HALF) as u64) as usize;
    let low = destination(at, HALF);
    let high = destination(at + HALF, HALF);
    assert!(matches!(low, Destination::Buffer(_)));
    issued(handle);
    landed(high, false);
    drop(low);
    assert_half_pending(handle, at);

    // Report the omitted cancellation only for cleanup of this handle.
    landed(destination(at, HALF), false);
    release(handle);
}

#[test]
fn verified_storage_requires_a_single_complete_current_owner() {
    let handle = open_volume();
    let n = 2 * HALF;
    let at = read_into(handle, 0, n as u64) as usize;
    let all = destination(at, n);
    let bytes = vec![0xa7; n];
    let no = || -> () { panic!("rejected read released staging") };
    assert!(!landed_verified(&Destination::Title, at, &bytes, no));
    assert!(!landed_verified(&Destination::Refused, at, &bytes, no));
    assert!(!landed_verified(&all, at + 1, &bytes, no));
    assert!(!landed_verified(&all, at, &bytes[1..], no));
    assert!(!landed_verified(&all, at, &[], no));
    let other = destination(at, n);
    assert!(!landed_verified(&all, at, &bytes, no));
    drop(other);
    let weak = with_mips(|m| Arc::downgrade(&m.buffers[&at].memory));
    assert!(!landed_verified(&all, at, &bytes, no));
    drop(weak);
    with_mips(|m| {
        let b = m.buffers.get_mut(&at).unwrap();
        assert!(b.landed.is_empty() && !b.failed && b.covered == 0);
        b.change = Some(1);
    });
    assert!(!landed_verified(&all, at, &bytes, no));
    with_mips(|m| {
        m.buffers.get_mut(&at).unwrap().change = Some(0);
        mip_record_ref(m, handle).unwrap().changes[0].hosted.as_ref().unwrap().failed_for_test();
    });
    assert!(!landed_verified(&all, at, &bytes, no));
    issued(handle);
    landed(all, false);
    assert!(!reads_pending(handle));
    release(handle);
}

#[test]
fn verified_storage_never_claims_split_or_previously_failed_buffers() {
    let handle = open_volume();
    let n = 2 * HALF;
    let at = read_into(handle, 0, n as u64) as usize;
    let bytes = vec![0x19; n];
    let no = || -> () { panic!("split read released staging") };
    let high = destination(at + HALF, HALF);
    assert!(!landed_verified(&high, at + HALF, &bytes[..HALF], no));
    let all = destination(at, n);
    assert!(!landed_verified(&all, at, &bytes, no));
    issued(handle);
    landed(high, false);
    assert_half_pending(handle, at);
    assert!(!landed_verified(&all, at, &bytes, no));
    drop(all);
    assert_half_pending(handle, at);
    let low = destination(at, HALF);
    assert!(!landed_verified(&low, at, &bytes[..HALF], no));
    landed(low, false);
    assert!(!reads_pending(handle));
    release(handle);
}

#[test]
fn verified_storage_consumes_one_landing_without_writing_the_pool() {
    let handle = open_volume();
    let n = 2 * HALF;
    let at = read_into(handle, 0, n as u64) as usize;
    let all = destination(at, n);
    // This is a complete buffer but only part of a volume. Its normal
    // detile rejects the partial volume before any device access.
    with_mips(|m| {
        let shape = mip_record_ref(m, handle).unwrap().changes[0].shape.as_ref().unwrap();
        assert!(shape.layout().size > n as u64);
        assert!(shape.layout().desc.dimension == larp_formats::texture::Dimension::Tex3d);
    });
    // SAFETY: initialized, exclusively held test allocation, no other writer.
    unsafe { std::ptr::write_bytes(at as *mut u8, 0x3c, n) };
    issued(handle);
    let bytes = vec![0xd2; n + 1];
    let mut releases = 0;
    assert!(landed_verified(&all, at, &bytes[1..], || {
        releases += 1;
        with_mips(|m| {
            assert!(!m.buffers.contains_key(&at));
            assert_eq!(mip_record_ref(m, handle).unwrap().changes[0].open, 1);
        });
    }));
    assert_eq!(releases, 1);
    assert!(!landed_verified(&all, at, &bytes[1..], || panic!("second landing")));
    // SAFETY: all still owns the private allocation until it drops below.
    assert!(unsafe { std::slice::from_raw_parts(at as *const u8, n) }.iter().all(|&v| v == 0x3c));
    drop(all);
    assert!(!reads_pending(handle));
    release(handle);
}

#[test]
fn verified_storage_detiles_the_verified_unaligned_body_instead_of_stale_pool_bytes() {
    let key = [4, 0, 0, 0, 64, 0, 64, 32, 28, 1, 0, 0x109, 0, 0];
    let shape = crate::texevents::handle_shape(&key, 0).unwrap();
    let layout = shape.layout();
    let n = layout.size as usize;
    let memory = Memory::zeroed(n);
    let mip = layout.mips[0];
    let row = (mip.width * layout.desc.element_bytes) as usize;
    let plane = row * mip.height as usize;
    let expected: Vec<u8> = (0..plane * mip.depth as usize)
        .map(|i| (i ^ (i >> 8) ^ (i >> 16)) as u8)
        .collect();
    let mut record = vec![0x51; n + 2];
    layout.tile(&mut record[1..=n], 0, 0, &expected, row, plane).unwrap();
    let mut image = vec![0x66; expected.len()];
    // SAFETY: independent, initialized and unshared private fixtures.
    let ordinary = unsafe { memory.bytes(None) };
    let body = unsafe { memory.bytes(Some(&record[1..=n])) };
    assert_eq!(body.as_ptr(), record[1..].as_ptr());
    layout.detile(body, 0, 0, &mut image, row, plane).unwrap();
    assert_eq!(image, expected);
    layout.detile(ordinary, 0, 0, &mut image, row, plane).unwrap();
    assert!(image.iter().all(|v| *v == 0));
    assert_eq!((record[0], record[n + 1]), (0x51, 0x51));
}
