//! Offscreen COPY recording, publication, ordering and retirement. Only
//! synthetic bytes and private resources. Run this test alone with --exact.

use super::{
    COPIES_UNSIGNALLED, COPY_COUNTS, COPY_LIST_COUNT, COPY_LISTS, CopyClass, CopyRecording, CopyUp,
    Host, finished, hardware_adapter, late, offline_host, pairable_uploads, record_copy_early,
    retire, settle_for_fence, started, submissions,
};
use crate::hostmem::Pool;
use crate::queues::GRAPHICS;
use std::sync::{atomic::Ordering, mpsc};
use std::time::Duration;
use windows::Win32::Graphics::Direct3D12::{D3D12_RANGE, ID3D12Fence, ID3D12Resource};
use windows::core::Interface;

// Each row is (source byte, destination byte, length). The first upload's
// object half is ready at record time. The heap half is entirely poisoned
// until Close, including both guards. The late list overwrites only part
// of the heap, leaving strips of every earlier writer visible.
const SIZE: usize = 16_451;
const CUT: usize = 2 * SIZE;
type Row = (usize, usize, usize);
const OBJECT: [Row; 3] = [(0, 0, SIZE), (SIZE + 7, 53, 1027), (SIZE + 3117, 97, 373)];
const HEAP: [Row; 4] = [
    (CUT, 0, SIZE),
    (CUT + SIZE + 9, 73, 8005),
    (CUT + SIZE + 9231, 7651, 413),
    (CUT + SIZE + 517, SIZE - 549, 501),
];
const LATE: [Row; 3] = [
    (CUT + 33, 5007, 491),
    (CUT + 133, 5061, 67),
    (CUT + 155, SIZE - 303, 123),
];

fn paint(out: &mut [u8], input: &[u8], rows: &[Row]) {
    // Intentionally chronological, independent of the span planner.
    for &(offset, at, len) in rows {
        out[at..at + len].copy_from_slice(&input[offset..offset + len]);
    }
}

struct Source {
    buffer: ID3D12Resource,
    mapping: usize,
    image: Vec<u8>,
}

impl Source {
    fn new(host: &Host, seed: u32) -> Self {
        let (buffer, ptr) = host.upload_buffer(Pool::Upload, (2 * CUT) as u64).unwrap();
        assert!(!ptr.is_null());
        let image: Vec<_> = (0..(2 * CUT) as u32)
            .map(|i| (i.wrapping_mul(0x9e37_79b9).rotate_left(9) ^ (i >> 10) ^ seed) as u8)
            .collect();
        let poison: Vec<_> = image[CUT..].iter().map(|&x| !x).collect();
        // SAFETY: this fresh, exclusively owned WC mapping spans 2 * CUT.
        // Neither CPU thread ever reads any byte from that mapping.
        unsafe {
            std::ptr::copy_nonoverlapping(image.as_ptr(), ptr, CUT);
            std::ptr::copy_nonoverlapping(poison.as_ptr(), ptr.add(CUT), CUT);
        }
        // Publish the initial poison before handing the mapping to a
        // different writer. Its stores use the real writer handoff.
        std::sync::atomic::fence(Ordering::SeqCst);
        Self {
            buffer,
            mapping: ptr as usize,
            image,
        }
    }

    fn rows<'a, const N: usize>(
        &'a self,
        class: CopyClass,
        to: &'a ID3D12Resource,
        rows: [Row; N],
    ) -> [CopyUp<&'a ID3D12Resource>; N] {
        rows.map(|(offset, at, len)| {
            assert!(offset + len <= self.image.len() && at + len <= SIZE);
            CopyUp {
                class,
                from: &self.buffer,
                to,
                offset: offset as u64,
                at: at as u64,
                len: len as u64,
            }
        })
    }

    fn send<const N: usize>(&self, host: &Host, batches: [&[CopyUp<&ID3D12Resource>]; N]) {
        let count = || COPY_COUNTS[COPY_LIST_COUNT].load(Ordering::Acquire);
        let before = count();
        let point = host.copy_sent.load(Ordering::Acquire);
        let (mapping, tail) = (self.mapping, &self.image[CUT..]);
        let commands = crate::heapfeed::test_record_before_writer(
            || {
                let recorded = host.record_copy_batches(batches);
                match &recorded {
                    CopyRecording::Recorded { result, counts, .. } => {
                        result.as_ref().expect("COPY Close");
                        assert_ne!(counts[2 * CopyClass::Heap as usize + 1], 0);
                    }
                    _ => panic!("expected a real closed COPY list"),
                }
                assert_eq!(count(), before);
                assert_eq!(host.copy_sent.load(Ordering::Acquire), point);
                recorded
            },
            move || {
                // SAFETY: exclusive tail, private allocation per send.
                // WriterJoin publishes these bytes before any execution.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        tail.as_ptr(),
                        (mapping as *mut u8).add(CUT),
                        CUT,
                    );
                }
            },
        );
        assert_eq!(count(), before);
        host.execute_recorded_copies(started(), commands);
        assert_eq!(count(), before + 1);
    }
}

// Keep independent test references as a safety net. Require the normal
// retire/bury path to drop this pair only after both COPY and CPU landing.
struct Receipt {
    _uploads: [ID3D12Resource; 2],
    fence: ID3D12Fence,
    tx: mpsc::Sender<(u64, u64)>,
}

impl Drop for Receipt {
    fn drop(&mut self) {
        // SAFETY: this object still owns the fence.
        let point = unsafe { self.fence.GetCompletedValue() };
        let _ = self.tx.send((finished(), point));
    }
}

fn check(buffer: &ID3D12Resource, expected: &[u8]) {
    // SAFETY: both fences completed. Only this readback buffer is mapped.
    let first = unsafe {
        let end = expected.len();
        assert_eq!(buffer.GetDesc().Width, end as u64);
        let mut bytes = std::ptr::null_mut();
        buffer
            .Map(
                0,
                Some(&D3D12_RANGE { Begin: 0, End: end }),
                Some(&mut bytes),
            )
            .unwrap();
        assert!(!bytes.is_null());
        let data = std::slice::from_raw_parts(bytes.cast::<u8>(), end);
        let bad = data.iter().zip(expected).position(|(a, b)| a != b);
        buffer.Unmap(0, Some(&D3D12_RANGE::default()));
        bad
    };
    assert_eq!(first, None, "first incorrect byte including guards");
}

// Never unwind an unconfirmed submission or leave a blocked queue. There
// are no artificial GPU waits. The watchdog also bounds host settlement.
struct Pending(bool);

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.0 {
            std::process::exit(125);
        }
    }
}

fn run(host: &'static Host, number: u64) {
    let first = Source::new(host, number as u32);
    let last = Source::new(host, number as u32 + 101);
    let owned = host.owned_title_buffer(SIZE as u64, None).unwrap();
    let fed = host.owned_title_buffer(SIZE as u64, None).unwrap();
    let snapshot = host.read_back_buffer(Pool::ReadBack, SIZE as u64).unwrap();
    let output = host.read_back_buffer(Pool::ReadBack, CUT as u64).unwrap();
    let mut middle = vec![0; SIZE];
    let mut final_bytes = vec![0; CUT];
    paint(&mut middle, &first.image, &HEAP);
    paint(&mut final_bytes[..SIZE], &first.image, &OBJECT);
    final_bytes[SIZE..].copy_from_slice(&middle);
    paint(&mut final_bytes[SIZE..], &last.image, &LATE);
    assert!(middle.as_slice() != &final_bytes[SIZE..]);

    let list = host.new_list().unwrap();
    // SAFETY: real graphics consumer of both COPY destinations through
    // Host::behind_copies. Both source buffers are live through settlement.
    unsafe {
        list.list
            .CopyBufferRegion(&output, 0, &owned, 0, SIZE as u64);
        list.list
            .CopyBufferRegion(&output, SIZE as u64, &fed, 0, SIZE as u64);
    }
    list.note_gpu_work();
    let (tx, buried) = mpsc::channel();
    let mid = snapshot.clone();
    let point = host.copy_sent.load(Ordering::Acquire) + 1;
    let graphics = host.signalled[GRAPHICS].load(Ordering::Acquire);
    list.defer_host(move || {
        assert_eq!(submissions(), (number, number - 1));
        assert!(!COPIES_UNSIGNALLED.load(Ordering::Acquire));
        let object = first.rows(CopyClass::Object, &owned, OBJECT);
        let heap = first.rows(CopyClass::Heap, &fed, HEAP);
        assert!(pairable_uploads(&object, &heap, |r| r.as_raw() as usize));
        first.send(host, [&object[..], &heap[..]]);
        // Separate executions must observe write -> read -> write on the
        // same default buffer, with decay between execution boundaries.
        host.copy_send(
            number,
            &[CopyUp {
                class: CopyClass::Pieces,
                from: &fed,
                to: &mid,
                offset: 0,
                at: 0,
                len: SIZE as u64,
            }],
        );
        last.send(host, [&last.rows(CopyClass::Heap, &fed, LATE)[..]]);
        assert!(COPIES_UNSIGNALLED.load(Ordering::Acquire));
        let held = COPY_LISTS.lock().unwrap();
        assert_eq!(
            held.iter()
                .filter(|(n, lease, _)| *n == number && lease.is_some())
                .count(),
            3
        );
        drop(held);
        retire(Receipt {
            _uploads: [first.buffer.clone(), last.buffer.clone()],
            fence: host.copy_fence.clone(),
            tx: tx.clone(),
        });
    });
    list.close();

    let (stop, timer) = mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        if timer.recv_timeout(Duration::from_secs(10)).is_err() {
            std::process::exit(124);
        }
    });
    let mut done = Pending(false);
    assert_eq!(host.execute_own(&list, None), number);
    settle_for_fence();
    let sent = host.signalled[GRAPHICS].load(Ordering::Acquire);
    assert!(sent > graphics && sent < u64::MAX);
    assert_eq!(host.copy_sent.load(Ordering::Acquire), point);
    assert_eq!(submissions(), (number, number));
    // SAFETY: nonblocking checks, both host fences are still live.
    unsafe {
        host.device.GetDeviceRemovedReason().unwrap();
        assert_eq!(host.copy_fence.GetCompletedValue(), point);
        assert_eq!(host.fences[GRAPHICS].GetCompletedValue(), sent);
    }
    done.0 = true;
    stop.send(()).unwrap();
    watchdog.join().unwrap();
    // A settle wakes immediately before the relay calls bury.
    assert_eq!(
        buried.recv_timeout(Duration::from_secs(2)),
        Ok((number, point))
    );
    check(&snapshot, &middle);
    check(&output, &final_bytes);
    list.release();
}

#[test]
#[ignore = "native Windows D3D12, --exact, LARP_RECORD_COPY_EARLY=1"]
fn closed_copy_reads_last_writer_before_execution() {
    assert!(std::env::args_os().any(|arg| arg == "--exact"));
    assert!(
        late() && record_copy_early(),
        "require isolated async early COPY mode"
    );
    let host = offline_host().expect("offline D3D12");
    assert!(hardware_adapter(&host.nr_adapter().unwrap()));
    assert_eq!(submissions(), (0, 0));
    println!("adapter={}", super::wait_test_support::adapter_name(host));
    run(host, 1);
    run(host, 2);
    println!(
        "verified two submissions, four delayed writers and {} bytes",
        6 * SIZE
    );
}
