# Tracking staged Object and Taken uploads

The C01 copy counters count `CopyBufferRegion` bytes after overlap resolution. To find how much CPU work precedes those commands, a replay build with `LARP_SUBMIT_TIMINGS=1` also reports the snapshots handed to the planner. The ordinary build has no staging audit.

## Collecting comparable windows

1. Run the warm route with `LARP_CARD_TIMES=lists`, `LARP_SUBMIT_TIMINGS=1` and present interval logging. Keep input, resolution, features, all other variables and caches fixed. Capture an unmodified queued control before trying `LARP_OBJECT_DIRECT=1`. Keep heap-direct off for this comparison.
2. Run `python scripts/translation_owned.py <run-directory>` where the directory contains `launcher.log`. The script uses the complete copy windows inside a single validated six-marker route, rejects missing or inconsistent staging reports and divides totals by the sum of actual window frame counts. Keep the JSON, raw log, executable hash, settings and hardware samples together.
3. Compare against a separate warm run with the same reporting options. Check direct-write and fallback counts, copy waits, frame intervals, system and device memory, held-out scenes and matched images. Repeat timing without reporting. A smaller copy stream alone cannot establish an improvement.

The same run can also be inspected with `python scripts/translation_uploads.py <run-directory> --announcements`. Add `--paired` for runs with both sharded plans. The announcement fields correspond to the nine `heapfeed::Event` variants and include the layer's own writes. The totals count accepted pieces before coalescing. Refused, dropped and fault counts are separate. A nonzero refusal can reflect protection of a card-owned range. Investigate drops and faults before comparing performance.

Run `cargo test -p larp-gpu --features replay --lib shadow::owned_audit`, `python -B -m unittest discover -s scripts/tests -p test_translation_owned.py` and `python -B -m unittest discover -s scripts/tests -p test_translation_uploads.py` from the checkout to check the counters and parsers.

## Reading the counters

The staging line precedes the emitted copy totals. Each class has an eight-value array in the order below. Counts, byte totals and nanoseconds are raw integers for that window.

| Field | Meaning |
| --- | --- |
| First count, bytes | Initial snapshots. A Taken buffer can include a write that occurred before materialization. |
| Update count, bytes | Later snapshot requests. Object includes submissions that used the object under an open CPU write lock. |
| Padding bytes | Zeroed recycled suffix on a first upload. The staged byte total includes this suffix. |
| Dedicated count, bytes | Subset using a separate staging buffer. The current arena admits up to 4 MiB per piece. |
| Snapshot ns | Elapsed time under the send lock from starting the mapped slice through initialization and the title read. Includes fallback serialization with an in-progress direct write, zero fills, bookkeeping and preemption. Excludes acquisition of the send lock, arena allocation, drain and GPU execution. |

All payload fields exclude padding. The four size bins hold payload bytes by whole snapshot size with inclusive upper bounds of 64 KiB, 256 KiB, 1 MiB and no limit. Dedicated bytes are already in those totals. Readback transfers take a separate ordered graphics path and are excluded.

The six `object_sources` fields reuse the existing counts and payload bytes at first use, at subsequent writes and at submissions of lists recorded under an open write lock. They include direct writes. The submit pair is normally a subset of subsequent writes. A failed upload allocation can still increment that submission counter, so reject runs with allocation failures. These source counters advance at the write, staging counters at the drain and copy counters at emission. A write crossing a reporting boundary can produce differences even with no elision. Inspect sustained trends across matched windows.

## Ordering constraints

* The queue snapshots CPU bytes while holding `OWNED_SENDS`. A release, remap or a new lock can change title memory before submission. Deferring that read changes the contract.
* Within one drain, `host/copy_stream.rs` resolves overlapping writes per destination byte. A shorter later write preserves an earlier initialized suffix. Reusing a waiting staging slice could reduce allocation pressure if the same resource repeats. The earlier snapshot may still be needed if a drain intervenes.
* Object data stays CPU-authoritative while the allocation remains in its read-only GPU class. Submission already deduplicates repeated uses of an open object within the submitted group. An open lock can continue changing between submissions. Any proposal to omit later bytes needs proof of identical contents and the same resource generation. The existing direct path retains queued fallback for pending uploads, in-flight use, post-cut races and unsupported mappings. Direct writes can still consume PCIe bandwidth.
* Taken buffers can be rewritten by shaders. Uploading a byte-identical CPU snapshot after GPU work can restore data the GPU changed. A CPU hash match cannot justify skipping the transfer. Prove full overwrite before the next possible read, or prove that no writer or alias intervened, before considering that change.

The probe stores only fixed-size integer aggregates. It adds two clock reads to each staged snapshot and publishes a batch after releasing the existing send lock. It never reads the mapped upload resource or re-reads the title. Snapshot time may overlap GPU execution and other submission activity. Avoid adding it to frame time or treating it as translation overhead relative to native rendering.
