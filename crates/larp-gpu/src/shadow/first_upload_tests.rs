//! Refuse staging allocations without exhausting the driver (#1441).

#[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
mod mirror;

use std::cell::Cell;

use crate::staging::{Made, Want};
#[cfg(windows)]
use super::*;
#[cfg(windows)]
use crate::{descriptor::stage, regions};

thread_local! {
    static REFUSE: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
    #[cfg(windows)]
    static REFUSE_CLOSE_ARENA: Cell<bool> = const { Cell::new(false) };
}

#[cfg(windows)]
pub(crate) fn refuse_close_arena() -> bool {
    if !REFUSE_CLOSE_ARENA.take() {
        return false;
    }
    assert!(BUFFERS.try_write().is_ok());
    assert!(OWNED_SENDS.try_lock().is_ok());
    true
}

pub(super) fn make(want: Want) -> Option<Made> {
    // Consume the refusal before the callback so a competing find can allocate normally.
    let Some(before_refusal) = REFUSE.take() else {
        return want.make();
    };
    assert!(super::BUFFERS.try_write().is_ok());
    assert!(super::OWNED_SENDS.try_lock().is_ok());
    before_refusal();
    None
}

#[cfg(windows)]
pub(crate) fn refuse_once<T>(test: impl FnOnce() -> T) -> T {
    assert!(REFUSE.replace(Some(Box::new(|| {}))).is_none());
    let result = test();
    assert!(REFUSE.take().is_none(), "did not reach staging allocation");
    result
}

/// A registered, CPU-backed object whose source can be reused after recording.
/// Staging failure tests need no submissions or real memory pressure.
#[cfg(windows)]
pub(crate) fn with_object(test: impl FnOnce(&mut [u8])) {
    with_object_size(5 << 20, test)
}

#[cfg(windows)]
fn with_object_size(len: usize, test: impl FnOnce(&mut [u8])) {
    use crate::bufobj::{self, Heap, Object};
    use std::sync::Arc;

    struct RegisteredObject(Arc<Object>);
    impl Drop for RegisteredObject {
        fn drop(&mut self) {
            REFUSE.set(None);
            drop(super::owned_sends(0));
            super::let_go_object(&self.0);
            bufobj::released(self.0.start);
        }
    }

    assert!(!bufobj::direct_wanted(), "run without LARP_OBJECT_DIRECT");
    assert!(super::buffers().is_empty() && !super::owned_sends_waiting(), "run in isolation");
    let mut bytes = vec![0x35u8; len];
    let object = Object::new(bytes.as_mut_ptr() as usize, bytes.len(), 0, 0, Heap::Coherent, false, false);
    assert!(bufobj::created(&object).is_empty());
    let _guard = RegisteredObject(object.clone());
    super::register_object(object);
    test(&mut bytes);
}

#[cfg(windows)]
fn assert_idle() {
    assert_idle_after(0);
}

#[cfg(windows)]
fn assert_idle_after(completed: u64) {
    assert_eq!(crate::host::submissions(), (completed, completed), "run this test alone");
    assert!(buffers().is_empty());
    assert!(LOOSE.read().unwrap().is_empty());
    assert_eq!(regions::taken_now(), [0, 0]);
    assert_eq!(taken_copies(), [0, 0]);
    assert!(!owned_sends_waiting());
    assert!(OWNED_SENDS.lock().unwrap().sends.is_empty());
    assert!(REFUSE.take().is_none());
    assert!(!REFUSE_CLOSE_ARENA.take());
}

#[cfg(windows)]
struct Registration(usize);

#[cfg(windows)]
impl Drop for Registration {
    fn drop(&mut self) {
        REFUSE.set(None);
        REFUSE_CLOSE_ARENA.set(false);
        // Nothing was submitted. Release the test's sends and copy even on panic.
        drop(owned_sends(0));
        unregister_from(buffers_mut, self.0, self.0 as u64, stage::changed, drop);
        regions::untake(self.0);
    }
}

#[cfg(windows)]
fn check_bytes(send: &OwnedSend, expected: &[u8]) {
    assert!(send.own_buffer());
    assert_eq!((send.offset, send.len), (0, expected.len() as u64));
    // SAFETY: this dedicated upload is still held.
    assert_eq!(unsafe { send.upload.GetDesc().Width }, send.len);
    check_range(send, expected);
}

#[cfg(windows)]
fn check_range(send: &OwnedSend, expected: &[u8]) {
    assert_eq!(send.len, expected.len() as u64);
    check_buffer(&send.upload, send.offset as usize, expected);
}

#[cfg(windows)]
fn check_buffer(buffer: &ID3D12Resource, offset: usize, expected: &[u8]) {
    use windows::Win32::Graphics::Direct3D12::D3D12_RANGE;

    let read = D3D12_RANGE { Begin: offset, End: offset + expected.len() };
    let mut data = std::ptr::null_mut();
    // SAFETY: this buffer is still held and has no GPU users. Balance
    // the additional read mapping before reporting a mismatch.
    let matches = unsafe {
        assert!(buffer.GetDesc().Width >= read.End as u64);
        buffer.Map(0, Some(&read), Some(&mut data)).unwrap();
        let equal = !data.is_null()
            && std::slice::from_raw_parts(data.cast::<u8>().add(read.Begin), expected.len()) == expected;
        buffer.Unmap(0, Some(&D3D12_RANGE::default()));
        equal
    };
    assert!(matches, "buffer did not contain the expected snapshot");
}

#[test]
fn recycled_padding_is_initialized_only_on_first_upload() {
    use super::{Upload, upload_len};
    for len in [1, 4099, 65535, 65536, 65537, 1048576] {
        assert_eq!(upload_len(len, true, Upload::First), len.next_multiple_of(1 << 16));
        assert_eq!(upload_len(len, false, Upload::First), len);
        for why in [Upload::Written, Upload::Readback] {
            assert_eq!(upload_len(len, true, why), len);
            assert_eq!(upload_len(len, false, why), len);
        }
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated native Windows D3D12 device with default shadow slabs"]
fn recycled_object_upload_preserves_payload_and_zeroes_padding() {
    use crate::bufobj::{Closed, Heap, Object};
    use crate::hostmem::Pool;

    const SIZE: u64 = 2 << 16;
    let host = crate::host::host().expect("a D3D12 device with enhanced barriers");
    assert_idle();
    let transfer = |to: &ID3D12Resource, from: &ID3D12Resource| {
        let list = host.new_list().unwrap();
        // SAFETY: both buffers cover SIZE and stay live until execute returns.
        unsafe { list.list.CopyBufferRegion(to, 0, from, 0, SIZE) };
        list.note_gpu_work();
        list.close();
        host.execute(&[&list]);
        list.release();
    };
    with_object_size(65536 + 137, |bytes| {
        let start = bytes.as_mut_ptr() as usize;
        let source = Object::new(start, bytes.len(), 0, 0, Heap::Coherent, false, false);
        let first = Shadow::uploaded_copy(source.clone()).unwrap();
        assert!(!first.recycled_tail);
        // The hole must contain nonzero bytes for a missing tail upload to fail.
        let first_address = first.gpu;
        let (seed, ptr) = host.upload_buffer(Pool::Upload, SIZE).unwrap();
        assert!(!ptr.is_null());
        // SAFETY: a private, idle upload mapping of SIZE bytes.
        unsafe { ptr.write_bytes(0xcd, SIZE as usize) };
        transfer(&first.buffer, &seed);
        // A recorded command can keep the resource alive past the Shadow.
        let held = first.buffer.clone();
        drop(first);
        let second = Shadow::uploaded_copy(source).unwrap();
        assert!(!second.recycled_tail);
        drop(held);
        // The exact-sized hole before the second allocation is reusable now.
        let copy = find(start as u64, bytes.len() as u64).unwrap();
        assert!(copy.recycled_tail);
        assert_eq!(copy.gpu, first_address);
        let mut initial = bytes.to_vec();
        initial.resize(SIZE as usize, 0);
        bytes.fill(0xa6);
        assert!(matches!(object_written(copy.uploaded.as_ref().unwrap()), Closed::Sent));
        {
            let pending = OWNED_SENDS.lock().unwrap();
            assert_eq!(pending.sends.len(), 2);
            check_range(&pending.sends[0], &initial);
            check_range(&pending.sends[1], bytes);
        }
        // Leave both uploads queued. The real copy planner must keep the
        // first upload's zero suffix while taking the later payload.
        let result = host.read_back_buffer(Pool::ReadBack, SIZE).unwrap();
        transfer(&result, &copy.buffer);
        assert!(!owned_sends_waiting());
        initial[..bytes.len()].copy_from_slice(bytes);
        check_buffer(&result, 0, &initial);
        drop(second);
    });
    assert_idle_after(2);
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated process and a D3D12 device with enhanced barriers"]
fn refused_close_arena_queues_exact_dedicated_snapshots_in_order() {
    crate::host::host().expect("a D3D12 device with enhanced barriers");
    assert_idle();
    {
        let mut bytes = vec![0u8; 4099];
        let start = bytes.as_ptr() as usize;
        let (a, n) = (start as u64, bytes.len() as u64);
        assert!(regions::take(start, bytes.len()));
        let _registration = Registration(start);
        // Publish without initial data, leaving staging empty for the first close.
        insert(start, a, n, Registered::Taken(false));
        let copy = find(a, n).expect("published taken buffer");
        assert!(copy.taken && copy.owned());
        assert!(!owned_sends_waiting());
        let failures = OWNED_UPLOADS[4].load(Ordering::Relaxed);
        let mut snapshots = Vec::new();
        for salt in [0x35, 0xa6] {
            for (i, byte) in bytes.iter_mut().enumerate() {
                *byte = (i ^ (i >> 8)) as u8 ^ salt;
            }
            snapshots.push(bytes.clone());
            REFUSE_CLOSE_ARENA.set(true);
            assert_eq!(taken_written(a), Some(true));
            assert!(!REFUSE_CLOSE_ARENA.take(), "did not request an arena");
            assert!(owned_sends_waiting());
            assert_eq!(OWNED_SENDS.lock().unwrap().sends.len(), snapshots.len());
            bytes.fill(0xcd);
        }
        assert_eq!(OWNED_UPLOADS[4].load(Ordering::Relaxed), failures);
        let sends = owned_sends(0);
        assert_eq!(sends.len(), snapshots.len());
        for (send, expected) in sends.iter().zip(&snapshots) {
            assert!(Arc::ptr_eq(&copy, &send.copy));
            check_bytes(send, expected);
        }
    }
    assert_idle();
}

#[cfg(windows)]
#[test]
#[ignore = "requires an isolated process and a D3D12 device with enhanced barriers"]
fn refused_first_upload_preserves_pending_bytes_and_honors_a_winner() {
    use std::rc::Rc;

    crate::host::host().expect("a D3D12 device with enhanced barriers");
    for competing in [false, true] {
        assert_idle();
        // Above the 4 MiB arena limit, every first upload must call make.
        let mut bytes = (0..(5usize << 20))
            .map(|i| (i ^ (i >> 8) ^ (i >> 16)) as u8)
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let start = bytes.as_ptr() as usize;
        let (a, n) = (start as u64, bytes.len() as u64);
        assert!(regions::take(start, bytes.len()));
        let _registration = Registration(start);
        insert(start, a, n, Registered::Taken(false));
        assert_eq!(taken_written(a), Some(false));
        let seq = stage::seq();

        let copy = if competing {
            let winner = Rc::new(Cell::new(None));
            let result = winner.clone();
            REFUSE.set(Some(Box::new(move || {
                result.set(Some(find(a + 256, 512).expect("competing first upload")));
            })));
            let outer = find(a, n).expect("the competing copy should win");
            let inner = winner.take().expect("hook was not called");
            assert!(Arc::ptr_eq(&outer, &inner));
            outer
        } else {
            for _ in 0..2 {
                REFUSE.set(Some(Box::new(|| {})));
                let refused = find(a, n);
                assert!(REFUSE.take().is_none(), "did not reach staging allocation");
                assert!(
                    refused.is_none(),
                    "published a copy without its first upload"
                );
                {
                    let map = buffers();
                    let entry = &map[&(a, start)];
                    assert_eq!(entry.end, a + n);
                    assert!(entry.taken && entry.upload && entry.object.is_none());
                    assert!(entry.shadow.is_none());
                }
                assert_eq!(stage::seq(), seq);
                assert_eq!(taken_copies(), [0, 0]);
                assert!(!owned_sends_waiting());
                assert!(OWNED_SENDS.lock().unwrap().sends.is_empty());
            }
            for byte in &mut bytes {
                *byte ^= 0xa5;
            }
            find(a + 256, 512).expect("overlapping retry should upload the latest bytes")
        };

        assert_eq!(copy.span(), (a, n));
        assert!(copy.taken && copy.owned());
        assert_eq!(taken_copies(), [1, n]);
        assert!(!buffers()[&(a, start)].upload);
        assert!(Arc::ptr_eq(&copy, &find(a, n).expect("published copy")));
        assert!(owned_sends_waiting());
        let sends = owned_sends(0);
        assert_eq!(sends.len(), 1);
        assert!(Arc::ptr_eq(&copy, &sends[0].copy));
        check_bytes(&sends[0], &bytes);
        assert!(!owned_sends_waiting());
    }
    assert_idle();
}
