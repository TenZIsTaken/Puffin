use super::*;
use crate::heapfeed::{
    CHUNK_BUDGET, ChunkCut, ChunkStaging, Queued, Upload, flush_sharded_batch, packed,
};

// The same staging interface for poison-filled RAM and a D3D12 UPLOAD
// mapping. Count each reservation, including multiple cuts of one epoch.
struct Arena<'a> {
    data: &'a mut [MaybeUninit<u8>],
    cursor: usize,
    cuts: usize,
    retired: usize,
}

impl ChunkStaging for Arena<'_> {
    fn packed_room(&self) -> u64 {
        (self.data.len() - self.cursor) as u64
    }
    fn cut(&mut self, bytes: usize) -> Option<ChunkCut<'_>> {
        assert!(bytes <= CHUNK_BUDGET && bytes.is_multiple_of(16));
        let index = self.cuts;
        let start = self.cursor;
        self.cursor += bytes;
        self.cuts += 1;
        Some(ChunkCut {
            index,
            offset: start as u64,
            arena: Some(7),
            data: &mut self.data[start..self.cursor],
        })
    }
    fn taken(&mut self, arena: Option<usize>, number: u64) {
        assert_eq!((arena, number), (Some(7), 42));
        self.retired += 1;
        assert_eq!(self.cuts, self.retired);
    }
}

struct Input {
    writes: Vec<ShardedSmallWrite>,
    snapshots: [Vec<u8>; 4],
    heap: Vec<u8>,
    expected: Vec<u8>,
}

impl Input {
    // Every seventeenth row starts a new block. Some eligible blocks
    // contain narrow gaps filled from the live heap. Snapshot bytes always
    // differ from the heap and alternate between four capture shards.
    fn new(rows: usize, width: usize, gap: usize, overlap: bool) -> Self {
        let heap: Vec<_> = (0..rows * (width + gap + 19))
            .map(|i| (i * 11 + (i >> 8)) as u8)
            .collect();
        let mut input = Self {
            writes: Vec::new(),
            snapshots: Default::default(),
            expected: heap.clone(),
            heap,
        };
        let mut at = 0;
        for i in 0..rows {
            if i % 17 == 0 {
                at += 257;
            } else if i % 3 == 0 {
                at += gap;
            }
            input.paint(at, width);
            if overlap && i % 3 == 1 {
                input.paint(at + 1, width - 2);
            }
            at += width;
        }
        // Gather in shard order. Capture sequence remains authoritative.
        input.writes.sort_by_key(|w| w.shard);
        input
    }

    fn paint(&mut self, at: usize, len: usize) {
        let seq = self.writes.len() + 1;
        let shard = seq % 4;
        let s = &mut self.snapshots[shard];
        self.writes.push(ShardedSmallWrite {
            at: at as u64,
            seq: seq as u64,
            scratch_off: s.len() as u32,
            len: len as u16,
            shard: shard as u8,
        });
        for (j, byte) in self.expected[at..at + len].iter_mut().enumerate() {
            *byte = self.heap[at + j] ^ (((seq + j) as u8) | 1);
            s.push(*byte);
        }
    }
}

#[derive(Default)]
struct Plan {
    queue: Vec<Queued>,
    tails: Vec<packed::Tail>,
    scratch: Vec<u8>,
    blocks: Vec<CoalescedBlock>,
}

impl Plan {
    fn run(
        &mut self,
        input: &Input,
        data: &mut [MaybeUninit<u8>],
        stream: bool,
        packed: bool,
    ) -> (usize, u128) {
        let mut writes = input.writes.clone();
        self.queue.clear();
        self.tails.clear();
        let mut arena = Arena {
            data,
            cursor: 0,
            cuts: 0,
            retired: 0,
        };
        let start = std::time::Instant::now();
        flush_sharded_batch(
            &mut writes,
            &input.snapshots,
            input.heap.as_ptr() as usize,
            &[],
            64,
            42,
            &mut arena,
            &mut self.blocks,
            &mut self.scratch,
            &mut self.queue,
            packed.then_some(&mut self.tails),
            stream,
        );
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        let ns = start.elapsed().as_nanos();
        assert_eq!(arena.cuts, arena.retired);
        assert_eq!(
            arena.cuts,
            self.queue.iter().map(|q| q.pieces as usize).sum::<usize>()
        );
        (arena.cursor, ns)
    }

    fn rows(&self) -> Vec<(usize, u64, u64, u64, u64)> {
        packed::expand(&self.queue, &self.tails, |q| (q.at, q.offset, q.len))
            .map(|(q, at, offset, len)| {
                let Upload::Chunk(index) = q.source else {
                    panic!("unexpected source")
                };
                (index, q.seq, at, offset, len)
            })
            .collect()
    }

    fn verify(&self, input: &Input, bytes: &[u8]) {
        let mut previous = 0;
        let mut image = input.heap.clone();
        for (_, _, at, offset, len) in self.rows() {
            let (at, offset, len) = (at as usize, offset as usize, len as usize);
            assert_eq!(offset, previous);
            let src = &bytes[offset..offset + len];
            assert_eq!(src, &input.expected[at..at + len]);
            image[at..at + len].copy_from_slice(src);
            previous = (offset + len).next_multiple_of(16);
        }
        assert_eq!(previous, bytes.len());
        assert!(image == input.expected);
    }
}

#[test]
fn identical_cuts_and_payloads_across_partial_blocks_and_overlap_epochs() {
    for (width, gap, overlap, direct) in [
        (33, 7, false, false),
        (513, 47, false, true),
        (3071, 21, false, true),
        (1024, 0, true, false),
    ] {
        let input = Input::new(1024, width, gap, overlap);
        for packed in [false, true] {
            let mut reference = None;
            for stream in [false, true] {
                let mut storage = vec![MaybeUninit::new(0xeeu8); input.heap.len() + CHUNK_BUDGET];
                let mut plan = Plan::default();
                let (size, _) = plan.run(&input, &mut storage, stream, packed);
                // SAFETY: the entire arena, including all padding, was
                // initialized to the sentinel before the submission.
                let actual = unsafe {
                    std::slice::from_raw_parts(storage.as_ptr().cast::<u8>(), storage.len())
                };
                assert!(actual[size..].iter().all(|&b| b == 0xee));
                plan.verify(&input, &actual[..size]);
                if stream {
                    assert_eq!(reference.as_ref(), Some(&plan.rows()));
                    if direct {
                        // The final partial cut can need scratch, but the
                        // full eligible cuts must have skipped it.
                        assert!(plan.scratch.len() < 64 * 1024);
                    } else {
                        assert!(!plan.scratch.is_empty());
                    }
                } else {
                    reference = Some(plan.rows());
                }
            }
        }
    }
}

#[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
#[test]
#[ignore = "isolated D3D12, --exact, LARP_HEAP_STREAM_WRITE=1"]
fn streaming_upload_hardware() {
    use crate::hostmem::Pool;
    use windows::Win32::Graphics::Direct3D12::D3D12_RANGE;
    use windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_FLAG_SOFTWARE;

    assert!(std::env::args_os().any(|s| s == "--exact") && enabled());
    let host = crate::host::offline_host().expect("offline D3D12");
    let desc = host.nr_adapter().unwrap();
    assert_eq!(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32, 0);
    assert_ne!((desc.VendorId, desc.DeviceId), (0x1414, 0x8c));
    println!(
        "adapter={}",
        String::from_utf16_lossy(&desc.Description).trim_end_matches('\0')
    );
    const SIZE: usize = 8 << 20;
    let (upload, ptr) = host.upload_buffer(Pool::Upload, SIZE as u64).unwrap();
    assert!(!ptr.is_null());
    let readback = host.read_back_buffer(Pool::ReadBack, SIZE as u64).unwrap();
    let zero = vec![0u8; SIZE];
    for (width, gap) in [(256, 0), (2048, 0), (2048, 48), (4096, 64)] {
        let input = Input::new((4 << 20) / width, width, gap, false);
        let mut plans = [Plan::default(), Plan::default()];
        let mut samples = [Vec::new(), Vec::new()];
        for round in 0..14 {
            for side in 0..2 {
                let arm = (round + side) % 2;
                // SAFETY: each synchronous host.execute below has completed
                // before the next overwrite. Never read the upload CPU-side.
                let data = unsafe {
                    std::ptr::copy_nonoverlapping(zero.as_ptr(), ptr, SIZE);
                    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
                    std::slice::from_raw_parts_mut(ptr.cast::<MaybeUninit<u8>>(), SIZE)
                };
                let (size, ns) = plans[arm].run(&input, data, arm == 1, true);
                let list = host.new_list().unwrap();
                // SAFETY: private resources cover both ranges, and neither
                // resource is reused or dropped before the synchronous wait.
                unsafe {
                    list.list
                        .CopyBufferRegion(&readback, 0, &upload, 0, size as u64)
                };
                list.note_gpu_work();
                list.close();
                host.execute(&[&list]);
                let mut mapped = std::ptr::null_mut();
                // SAFETY: only read back the fence-complete prefix, and
                // release its mapping before validation or reuse.
                let result = unsafe {
                    readback
                        .Map(
                            0,
                            Some(&D3D12_RANGE {
                                Begin: 0,
                                End: size,
                            }),
                            Some(&mut mapped),
                        )
                        .unwrap();
                    assert!(!mapped.is_null());
                    let bytes = std::slice::from_raw_parts(mapped.cast::<u8>(), size).to_vec();
                    readback.Unmap(0, Some(&D3D12_RANGE::default()));
                    bytes
                };
                plans[arm].verify(&input, &result);
                if round >= 2 {
                    samples[arm].push(ns);
                }
            }
            assert_eq!(plans[0].rows(), plans[1].rows());
        }
        assert!(plans[0].scratch.len() >= 64 * 1024 && plans[1].scratch.len() < 64 * 1024);
        println!(
            "sharded heap width={width} gap={gap} ordinary_ns={:?} streamed_ns={:?}",
            samples[0], samples[1],
        );
    }
}
