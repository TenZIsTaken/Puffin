//! Compiled as host::staging_frontier_test to use the real private
//! asynchronous submit and fence paths. Run this ignored test in isolation.

use super::{CopyClass, CopyUp, Host, HostList, copied, copy_reclaim, finished, hardware_adapter};
use crate::host::{late, offline_host, settle_for_fence, started, submissions};
use crate::hostmem::Pool;
use crate::queues::GRAPHICS;
use crate::staging::{Piece, Staging, take_early_rewinds};
use std::ops::Range;
use std::sync::{Arc, Mutex, atomic::Ordering, mpsc};
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FENCE_FLAG_NONE, D3D12_RANGE, ID3D12Fence, ID3D12Resource,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

const STRIDE: u64 = 4 << 20;
const BYTES: u64 = STRIDE - 7;
const CUTS: usize = 4;

/// Arm an independent CPU release before queuing the GPU wait. A timeout
/// or panic before confirmed retirement must not unwind live lists and
/// mappings. Terminate this isolated test process after releasing the gate.
struct Flight {
    gate: ID3D12Fence,
    event: HANDLE,
    stop: mpsc::Sender<()>,
    watchdog: Option<std::thread::JoinHandle<()>>,
    retired: bool,
}

impl Flight {
    fn start(host: &Host) -> Self {
        // SAFETY: fresh private CPU-controlled fence and auto-reset event.
        let gate: ID3D12Fence =
            unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
        let event = unsafe { CreateEventW(None, false, false, None) }.unwrap();
        let (stop, receiver) = mpsc::channel();
        let emergency = gate.clone();
        let watchdog = std::thread::spawn(move || {
            if receiver.recv_timeout(Duration::from_secs(6)).is_err() {
                // SAFETY: releasing this fence needs no GPU work or locks.
                let _ = unsafe { emergency.Signal(1) };
                std::process::exit(124);
            }
        });
        let flight = Self {
            gate,
            event,
            stop,
            watchdog: Some(watchdog),
            retired: false,
        };
        // SAFETY: the independent watchdog and the guard both hold the gate.
        unsafe { host.queues[GRAPHICS].Wait(&flight.gate, 1) }.unwrap();
        flight
    }

    fn wait(&self, host: &Host, fence: &ID3D12Fence, point: u64) {
        assert!(point > 0 && point < u64::MAX);
        // SAFETY: one live event, one wait at a time, and a bounded timeout.
        // On a failed wait Drop exits before closing an outstanding event.
        unsafe {
            fence.SetEventOnCompletion(point, self.event).unwrap();
            assert_eq!(WaitForSingleObject(self.event, 2000), WAIT_OBJECT_0);
            host.device.GetDeviceRemovedReason().unwrap();
            assert_eq!(fence.GetCompletedValue(), point);
        }
    }

    fn submit(&self, host: &Host, list: &HostList, number: u64) {
        let before = host.copy_sent.load(Ordering::Acquire);
        assert_eq!(host.execute_own(list, None), number);
        let signal = host.copy_sent.load(Ordering::Acquire);
        assert!(signal > before, "a real copy signal was required");
        self.wait(host, &host.copy_fence, signal);
        // The poll is at the start of the next submission. The current
        // fence being complete cannot prematurely certify its own serial.
        assert_eq!(copied(), number - 1);
        assert_eq!(submissions(), (number, 0));
        let graphics = host.signalled[GRAPHICS].load(Ordering::Acquire);
        // SAFETY: non-blocking queries on the two live fences.
        unsafe {
            assert_eq!(self.gate.GetCompletedValue(), 0);
            assert!(host.fences[GRAPHICS].GetCompletedValue() < graphics);
        }
    }

    fn finish(mut self, host: &Host) {
        // SAFETY: all four lists are now queued and still held by the test.
        unsafe { self.gate.Signal(1) }.unwrap();
        let signal = host.signalled[GRAPHICS].load(Ordering::Acquire);
        self.wait(host, &host.fences[GRAPHICS], signal);
        // This also waits for the ordinary landing thread. The watchdog
        // remains armed until the CPU retirement horizon has caught up.
        settle_for_fence();
        assert_eq!(submissions(), (4, 4));
        self.retired = true;
    }
}

impl Drop for Flight {
    fn drop(&mut self) {
        if !self.retired {
            // SAFETY: do not release any GPU resources on an uncertain exit.
            let _ = unsafe { self.gate.Signal(1) };
            std::process::exit(125);
        }
        let _ = self.stop.send(());
        self.watchdog.take().unwrap().join().unwrap();
        // SAFETY: all registered fence notifications have completed.
        unsafe { CloseHandle(self.event) }.unwrap();
    }
}

struct Owner {
    staging: Arc<Mutex<Staging>>,
    pieces: [Piece; CUTS],
}

impl Owner {
    fn full() -> Self {
        let mut staging = Staging::new("copy completion fixture", |_, _| {});
        let pieces = std::array::from_fn(|i| {
            let p = match staging.cut(BYTES) {
                Ok(piece) => piece,
                Err(want) => {
                    assert_eq!(i, 0, "one arena per owner");
                    staging
                        .cut_with(BYTES, want.make().expect("mapped upload"))
                        .unwrap_or_else(|_| panic!("unsuitable upload"))
                }
            };
            assert_eq!((p.arena, p.offset), (Some(0), i as u64 * STRIDE));
            assert!(!p.data.is_null());
            p
        });
        Self {
            staging: Arc::new(Mutex::new(staging)),
            pieces,
        }
    }

    fn blocked(&self, reason: &str) {
        assert!(self.staging.lock().unwrap().cut(1).is_err(), "{reason}");
    }

    fn rewind(&self, expected: &[Vec<u8>]) {
        assert_eq!(expected.len(), CUTS);
        let mut staging = self.staging.lock().unwrap();
        for (old, bytes) in self.pieces.iter().zip(expected) {
            let fresh = staging
                .cut(BYTES)
                .unwrap_or_else(|_| panic!("arena still busy"));
            assert_eq!(fresh.buffer.as_raw(), old.buffer.as_raw());
            assert_eq!(
                (fresh.arena, fresh.offset, fresh.data),
                (old.arena, old.offset, old.data)
            );
            write(&fresh, bytes);
        }
    }

    fn reusable_after_landing(&self) {
        let mut staging = self.staging.lock().unwrap();
        let fresh = staging
            .cut(BYTES)
            .unwrap_or_else(|_| panic!("debt did not retire"));
        assert_eq!(fresh.buffer.as_raw(), self.pieces[0].buffer.as_raw());
        assert_eq!(fresh.offset, 0);
        // No GPU reader of this final probe. Balance its reservation.
        staging.taken(fresh.arena, finished());
    }

    /// Schedule a single real DMA batch at this list's submit, after making
    /// the same arena handoff as for folded fed-heap pieces. The wrapped
    /// batch may reuse these descriptors only after checking every offset.
    fn copy(&self, host: &'static Host, list: &HostList, which: Range<usize>) -> ID3D12Resource {
        let back = host
            .read_back_buffer(Pool::ReadBack, which.len() as u64 * BYTES)
            .unwrap();
        let rows: Vec<_> = self.pieces[which]
            .iter()
            .enumerate()
            .map(|(i, p)| CopyUp {
                class: CopyClass::Heap,
                from: p.buffer.clone(),
                offset: p.offset,
                to: back.clone(),
                at: i as u64 * BYTES,
                len: BYTES,
            })
            .collect();
        let staging = self.staging.clone();
        list.defer_host(move || {
            let number = started();
            staging
                .lock()
                .unwrap()
                .taken_copy(Some(0), number, rows.len() as u32);
            host.copy_send(number, &rows);
        });
        back
    }
}

fn write(piece: &Piece, bytes: &[u8]) {
    assert_eq!(bytes.len(), BYTES as usize);
    // SAFETY: the owner reserved this unique cut. All writes finish before
    // taken_copy/taken. Neither the alignment padding nor a WC byte is read.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), piece.data, bytes.len()) };
}

fn image(tag: u8) -> Vec<u8> {
    let page: Vec<_> = (0..4096u32)
        .map(|i| {
            let x = i.wrapping_mul(0x9e37_79b9);
            ((x >> 24) ^ (x >> 6)) as u8 ^ tag
        })
        .collect();
    let mut data = page.repeat(STRIDE as usize / page.len());
    for (index, block) in data.chunks_exact_mut(page.len()).enumerate() {
        let mark = index as u32 ^ u32::from_le_bytes([tag; 4]);
        block[..4].copy_from_slice(&mark.to_le_bytes());
    }
    data.truncate(BYTES as usize);
    data
}

fn verify(back: &ID3D12Resource, expected: &[Vec<u8>]) {
    let end = expected.len() * BYTES as usize;
    // SAFETY: both queues and CPU landing completed. Only the readback
    // mapping is read and no reference survives the matching Unmap.
    let mismatch = unsafe {
        assert_eq!(back.GetDesc().Width, end as u64);
        let mut data = std::ptr::null_mut();
        back.Map(
            0,
            Some(&D3D12_RANGE { Begin: 0, End: end }),
            Some(&mut data),
        )
        .unwrap();
        assert!(!data.is_null());
        let actual = std::slice::from_raw_parts(data.cast::<u8>(), end);
        let bad = actual
            .chunks_exact(BYTES as usize)
            .zip(expected)
            .position(|(observed, wanted)| observed != wanted.as_slice());
        back.Unmap(0, Some(&D3D12_RANGE::default()));
        bad
    };
    assert_eq!(mismatch, None, "first mismatching readback cut");
}

#[test]
#[ignore = "isolated native Windows D3D12, --exact, LARP_STAGING_COPY_FENCE=1"]
fn copy_fence_rewinds_only_completed_upload_sources() {
    assert!(
        std::env::args_os().any(|s| s == "--exact"),
        "run this test alone with --exact"
    );
    assert!(
        late() && copy_reclaim().is_some(),
        "requires async copy frontier"
    );
    let host = offline_host().expect("offline D3D12 device");
    assert!(hardware_adapter(&host.nr_adapter().unwrap()));
    assert_eq!(submissions(), (0, 0));
    assert_eq!((copied(), take_early_rewinds()), (0, 0));
    println!("adapter={}", super::wait_test_support::adapter_name(host));

    // Everything backing a GPU read, including the four list leases, is
    // allocated before Flight. It therefore outlives the release guard.
    let a = Owner::full();
    let b = Owner::full();
    let c = Owner::full();
    let expected: Vec<_> = (0..16).map(image).collect();
    for (i, p) in a
        .pieces
        .iter()
        .chain(&b.pieces)
        .chain(&c.pieces[..3])
        .enumerate()
    {
        write(p, &expected[i]);
    }
    let first = host.new_list().unwrap();
    let old = a.copy(host, &first, 0..4);
    let prefix = c.copy(host, &first, 0..3);
    let graphics = host.read_back_buffer(Pool::ReadBack, BYTES).unwrap();
    let held = b.staging.clone();
    first.defer_host(move || held.lock().unwrap().taken(Some(0), started()));
    // SAFETY: B[0] has a full-submission reader. No copy-queue command
    // touches this readback or this cut. The sources live through finish.
    unsafe {
        first
            .list
            .CopyBufferRegion(&graphics, 0, &b.pieces[0].buffer, b.pieces[0].offset, BYTES);
    }
    first.note_gpu_work();
    first.close();
    let second = host.new_list().unwrap();
    let mixed = b.copy(host, &second, 1..4);
    second.note_gpu_work();
    second.close();
    let third = host.new_list().unwrap();
    let wrapped = a.copy(host, &third, 0..4);
    third.note_gpu_work();
    third.close();
    let fourth = host.new_list().unwrap();
    let tail = c.copy(host, &fourth, 3..4);
    fourth.note_gpu_work();
    fourth.close();

    let flight = Flight::start(host);
    flight.submit(host, &first, 1);
    a.blocked("no published copy frontier yet");
    flight.submit(host, &second, 2);
    a.rewind(&expected[12..16]);
    assert_eq!(take_early_rewinds(), 1);
    flight.submit(host, &third, 3);
    // Both of these owners now have all copy reads through the published
    // frontier. Only B's older graphics reader and C's writer remain.
    b.blocked("an older graphics read is still pending");
    c.blocked("a queued producer still owns the last cut");
    write(&c.pieces[3], &expected[11]);
    flight.submit(host, &fourth, 4);
    c.blocked("the final copy has no published receipt yet");
    assert_eq!(take_early_rewinds(), 0);
    flight.finish(host);

    verify(&old, &expected[0..4]);
    verify(&graphics, &expected[4..5]);
    verify(&mixed, &expected[5..8]);
    verify(&prefix, &expected[8..11]);
    verify(&tail, &expected[11..12]);
    verify(&wrapped, &expected[12..16]);
    for owner in [&a, &b, &c] {
        owner.reusable_after_landing();
    }
    for list in [&first, &second, &third, &fourth] {
        list.release();
    }
    println!(
        "verified four async submissions, one early rewind and {} bytes",
        16 * BYTES
    );
}
