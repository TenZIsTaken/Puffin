//! Private upload → default → readback. Run alone so the production
//! submission timeline and the shared store both start empty.

use super::MIB;
use crate::host::{self, CopyClass, CopyUp};
use crate::hostmem::Pool;
use crate::staging::shard::{ARENA, Need, Piece, REGION, STORE, ShardStaging, enabled};
use std::sync::{Arc, Mutex};
use windows::Win32::Graphics::Direct3D12::D3D12_RANGE;
use windows::core::Interface;

fn stage(owner: &Mutex<ShardStaging>, bytes: &[u8]) -> Piece {
    let len = bytes.len() as u64;
    let cut = owner.lock().unwrap().cut_from(len, &mut None);
    let piece = match cut {
        Ok(piece) => piece,
        Err(request) => {
            // As in heapfeed, refill outside the shard lock. No competing
            // producer here, so a second request would be unexpected.
            let mut refill = Some(request.make().expect("mapped upload backing"));
            owner
                .lock()
                .unwrap()
                .cut_from(len, &mut refill)
                .unwrap_or_else(|_| panic!("refill did not satisfy the cut"))
        }
    };
    assert!(piece.arena.is_some_and(|slot| slot & REGION != 0));
    assert!(!piece.data.is_null());
    // SAFETY: the cut is exclusively ours for bytes.len() bytes. Finish
    // writing before handing off any reservation in this submission.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), piece.data, bytes.len()) };
    piece
}

#[test]
#[ignore = "fresh native Windows D3D12 process, LARP_STAGING_REGIONS=1, run alone"]
fn shared_shards_copy_exact_bytes_and_reuse_after_completion() {
    assert!(enabled(), "set LARP_STAGING_REGIONS=1 on native Windows");
    let host = host::offline_host().expect("hardware device");
    assert_eq!(host::submissions(), (0, 0));
    assert_eq!(STORE.lock().unwrap().occupancy(0), (0, 0));
    let owners: Arc<[Mutex<ShardStaging>; 8]> = Arc::new(std::array::from_fn(|_| {
        Mutex::new(ShardStaging::new("shared upload test", |_, _| {}))
    }));

    // Each 1 MiB region holds three cuts. The first has 15 bytes of
    // padding, the last has five. Neither gap belongs in the GPU output.
    const REGIONS: u64 = ARENA / MIB;
    const PAYLOAD: u64 = MIB - 20;
    const BYTES: u64 = REGIONS * PAYLOAD;
    let card = host
        .owned_title_buffer(BYTES, None)
        .expect("private buffer");
    let back = host
        .read_back_buffer(Pool::ReadBack, BYTES)
        .expect("readback");
    let mut backing = None;
    for pass in 1..=2u64 {
        // Reference bytes depend only on the logical address and pass.
        // Every byte changes on reuse, including both sides of every seam.
        let expected: Vec<u8> = (0..BYTES as u32)
            .map(|i| {
                let x = i.wrapping_mul(0x9e37_79b9);
                ((x >> 24) ^ (x >> 7)) as u8 ^ (pass as u8 * 97)
            })
            .collect();
        let mut copies = Vec::new();
        let mut takes = Vec::new();
        for rank in 0..REGIONS {
            // Two outstanding slots per shard. Reverse the owners on
            // reuse and shuffle the destination order independently.
            let shard = (rank as usize % 8) ^ if pass == 1 { 0 } else { 7 };
            let at = ((7 * rank + 1) % REGIONS) * PAYLOAD;
            let bytes = &expected[at as usize..(at + PAYLOAD) as usize];
            let a = stage(&owners[shard], &bytes[..4097]);
            let b = stage(&owners[shard], &bytes[4097..12289]);
            let c = stage(&owners[shard], &bytes[12289..]);
            let base = rank * MIB;
            assert_eq!(
                [a.offset, b.offset, c.offset],
                [base, base + 4112, base + 12304]
            );
            assert_eq!(a.arena, b.arena);
            assert_eq!(b.arena, c.arena);
            for piece in [&a, &b, &c] {
                let id = piece.buffer.as_raw() as usize;
                assert!(
                    *backing.get_or_insert(id) == id,
                    "expected one reused backing"
                );
            }
            // Only the last two cuts are contiguous in both address spaces.
            for (piece, dest, len, count) in [(a, at, 4097, 1), (b, at + 4097, PAYLOAD - 4097, 2)] {
                takes.push((shard, piece.arena, count));
                copies.push(CopyUp {
                    class: CopyClass::Heap,
                    to: card.clone(),
                    from: piece.buffer,
                    offset: piece.offset,
                    at: dest,
                    len,
                });
            }
        }

        let list = host.new_list().unwrap();
        let held = owners.clone();
        // Deferred host work runs under Host::submit's submission lock.
        // Use its real number and copy queue, including the ordinary
        // signal and graphics wait. Keep the sources in the closed list.
        list.defer_host(move || {
            let (number, finished) = host::submissions();
            assert_eq!((number, finished), (pass, pass - 1));
            for &(shard, arena, count) in &takes {
                held[shard].lock().unwrap().taken_many(arena, number, count);
            }
            {
                let mut store = STORE.lock().unwrap();
                assert_eq!(store.occupancy(finished), (1, ARENA));
                assert!(matches!(store.request(1, finished), Err(Need::Grow)));
            }
            host.copy_send(number, &copies);
        });
        list.note_gpu_work();
        // SAFETY: both buffers hold BYTES and live through execute. The
        // graphics queue reads the private buffer behind the copy fence.
        unsafe { list.list.CopyBufferRegion(&back, 0, &card, 0, BYTES) };
        list.close();
        host.execute(&[&list]);
        assert_eq!(host::submissions(), (pass, pass));
        assert_eq!(STORE.lock().unwrap().occupancy(host::finished()), (1, 0));

        // SAFETY: execute waited for the entire readback. The mapping
        // covers BYTES and only the mismatch index outlives the mapping.
        let mismatch = unsafe {
            let mut ptr = std::ptr::null_mut();
            back.Map(0, None, Some(&mut ptr)).unwrap();
            assert!(!ptr.is_null());
            let actual = std::slice::from_raw_parts(ptr.cast::<u8>(), expected.len());
            let mismatch = actual.iter().zip(&expected).position(|(a, b)| a != b);
            back.Unmap(0, Some(&D3D12_RANGE::default()));
            mismatch
        };
        assert_eq!(mismatch, None, "first mismatching byte on pass {pass}");
    }
}
