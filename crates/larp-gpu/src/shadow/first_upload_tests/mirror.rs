//! Isolated native D3D12 check of public destination restoration. The
//! expected bytes come solely from title events and independent GPU writes.

use super::{assert_idle, assert_idle_after, check_buffer, with_object_size};
use crate::bufobj::{Closed, Heap, Object};
use crate::host::Host;
use crate::hostmem::Pool;
use crate::shadow::{Shadow, find, object_mirror, object_written, owned_sends_waiting};
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

const LEN: usize = (2 << 16) + 137;
const SIZE: usize = 3 << 16;

fn transfer(host: &Host, to: &ID3D12Resource, from: &ID3D12Resource) {
    // Neither poisoning nor verification can drain an Object behind our back.
    assert!(!owned_sends_waiting());
    let list = host.new_list().unwrap();
    // SAFETY: both buffers cover SIZE and stay live through synchronous execute.
    unsafe {
        assert!(to.GetDesc().Width >= SIZE as u64 && from.GetDesc().Width >= SIZE as u64);
        list.list.CopyBufferRegion(to, 0, from, 0, SIZE as u64);
    }
    list.note_gpu_work();
    list.close();
    host.execute(&[&list]);
    list.release();
}

fn readback(host: &Host, copy: &Shadow, expected: &[u8]) {
    assert_eq!(expected.len(), SIZE);
    let back = host.read_back_buffer(Pool::ReadBack, SIZE as u64).unwrap();
    transfer(host, &back, &copy.buffer);
    // Only this readback heap is ever read on the CPU.
    check_buffer(&back, 0, expected);
}

fn poison(host: &Host, copy: &Shadow, value: u8) {
    let (upload, data) = host.upload_buffer(Pool::Upload, SIZE as u64).unwrap();
    assert!(!data.is_null());
    // SAFETY: fresh write-only mapping, still idle and covering SIZE.
    unsafe { data.write_bytes(value, SIZE) };
    transfer(host, &copy.buffer, &upload);
    readback(host, copy, &vec![value; SIZE]);
}

#[test]
#[ignore = "isolated native Windows D3D12, default shadow slabs and LARP_OBJECT_MIRROR=1"]
fn mirror_restores_full_object_after_gpu_writes() {
    assert!(object_mirror::enabled(), "run with only LARP_OBJECT_MIRROR=1");
    let host = crate::host::host().expect("D3D12 with enhanced barriers");
    assert_idle();
    with_object_size(LEN, |bytes| {
        let start = bytes.as_mut_ptr() as usize;
        let source = Object::new(start, LEN, 0, 0, Heap::Coherent, false, false);
        let old = Shadow::uploaded_copy(source.clone()).unwrap();
        assert!(!old.recycled_tail);
        poison(host, &old, 0xcd);
        let old_gpu = old.gpu;
        // Pin a second placement so lookup reuses the exact dirty hole.
        let guard = Shadow::uploaded_copy(source).unwrap();
        drop(old);
        let copy = find(start as u64, LEN as u64).unwrap();
        assert!(copy.recycled_tail);
        assert_eq!(copy.gpu, old_gpu);
        let object = copy.uploaded.as_ref().unwrap();
        let close = || assert!(matches!(object_written(object), Closed::Sent));
        let drain = |title: &mut [u8], suffix: u8, uploaded: usize, restored: usize| {
            let mut expected = title.to_vec();
            expected.resize(SIZE, suffix);
            // Detect a second read at submission instead of the close snapshot.
            title.fill(0xf1);
            assert!(owned_sends_waiting());
            let actual = host.test_object_send();
            assert!(!owned_sends_waiting());
            readback(host, &copy, &expected);
            assert_eq!(actual, (uploaded as u64, restored as u64));
        };

        // First plus close must preserve the first zero tail but take the
        // second payload. Neither event can seed the private arena.
        bytes.fill(0xa6);
        close();
        drain(bytes, 0, SIZE, 0);

        let baseline: Vec<u8> = (0..LEN).map(|i| (i ^ (i >> 8) ^ (i >> 15)) as u8).collect();
        poison(host, &copy, 0x51);
        bytes.copy_from_slice(&baseline);
        close();
        drain(bytes, 0x51, LEN, LEN);

        // A hit with zero patches must still replace every public byte.
        poison(host, &copy, 0x52);
        bytes.copy_from_slice(&baseline);
        close();
        drain(bytes, 0x52, 0, LEN);

        // Two separated complete quanta and the short final quantum.
        let mut sparse = baseline;
        for i in [0, 4095, 9 * 4096 + 11, LEN - 1] {
            sparse[i] ^= 0xff;
        }
        poison(host, &copy, 0x53);
        bytes.copy_from_slice(&sparse);
        close();
        drain(bytes, 0x53, 2 * 4096 + 137, LEN);

        // A duplicate group after a hit bypasses the mirror. Its ordinary
        // last-writer copy cannot advance the private image.
        poison(host, &copy, 0x54);
        bytes.fill(0x81);
        close();
        bytes.fill(0x82);
        close();
        drain(bytes, 0x54, LEN, 0);

        poison(host, &copy, 0x55);
        bytes.copy_from_slice(&sparse);
        close();
        drain(bytes, 0x55, 0, LEN);
        drop(guard);
    });
    // Each of six cases submits a poison, its readback, a drain and a readback.
    assert_idle_after(6 * 4);
}
