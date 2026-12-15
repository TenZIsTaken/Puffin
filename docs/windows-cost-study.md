# Windows translation cost study

The [next study](windows-memory-and-lists.md) follows the first translation
trial through GPU allocation, texture compaction and deferred command processing.

## What the logs establish

Two launcher sessions on a 16 GiB i5-12450H laptop with a 6 GiB RTX 4050
used the same runtime, four startup workers and the same cache. Both
precede the trial changes below. The first used 1280 × 720 input with
2× frame generation selected. The second used 1120 × 624 input, ray
reconstruction and Reflex Boost. Both targeted 1920 × 1080 output. The
different settings, scenes and draw counts prevent a causal FPS comparison.

| Measurement | First full replay | Warm replay |
| --- | ---: | ---: |
| Startup queue, seconds | 1,907.12 | 19.85 |
| Queue jobs | 95,238 | 95,238 |
| Skipped using an existing blob | 10,218 | 89,859 |
| Of those, manifest hits | 0 | 89,856 |
| Loaded with a blob | 5,369 | 5,379 |
| Built without a blob | 79,651 | 0 |
| Shader cache misses at render checkpoint | 18,383 | 0 |
| Damaged / refused blobs | 0 / 0 | 0 / 0 |
| Busy frames / time in seconds | 3,648 / 159.3 | 3,866 / 159.0 |
| Logged frames per second | 22.90 | 24.32 |
| Mean frame time, ms | 43.67 | 41.12 |
| Median of reporting windows' p99, ms | 81.9 | 80.3 |
| Draws per busy frame | 8,487 | 7,623 |
| CPU preparation, ms per busy frame | 16.06 | 16.01 |
| Busy hitches / those with positive pipeline waits | 256 / 2 | 194 / 2 |
| Hitches with a pipeline in progress | 1 | 2 |
| Hitch deferred-list time, median / p95 ms | 16.05 / 47.4 | 10.6 / 48.4 |
| Split planner, ms per frame in windows with splits | 0.212 | 0.203 |
| Submission ordering / dependency violations | 0 / 0 | 0 / 0 |
| Card samples at budget after first DLSS report | 3,462 / 3,600 | 3,537 / 4,500 |
| Last card usage / budget, MiB | 5,625 / 5,093 | 5,157 / 5,084 |

Puffin's present intervals and generated display frames can differ. The
warm session exceeded the 33.33 ms frame budget by **7.79 ms on average**.
The counters for preparation, list handoff, Reflex and GPU waits can overlap.
The list timer includes work done inline by the submitter. A positive timer
alone cannot establish the cause of a hitch. Direct pipeline waits occur
too rarely here to explain most busy hitches. Compilation can still compete
for CPU resources or affect first use.

The [earlier run](windows-translation.md) processed only 5,362 startup jobs
with drawn-only early replay. Full replay asks for many more states.
The first full run spent 6,700.8 aggregate worker seconds on host creation
and 739.1 on translation. These counters add work across threads. They
cannot be added to the wall time. The warm run spent zero worker seconds
on uncached host creation. Keep the warm cache and record the queue's
coverage whenever comparing startups.

The executable hash is part of the warm manifest identity. A trial binary
may need to reconstruct the mapping once. Actual shader and driver blobs
have their own content keys. Copying or renaming a manifest to force a hit
would bypass important compatibility checks.

## Changes tested

**Shader cleanup.** The first full replay released 742.8 MiB of retained
bytecode in three overlapping sweeps. The render hold ended 50.72 s after
the queue drained. This is an observed interval, not a measurement of
avoidable work. In the warm session the queue had already drained when the
render hold started, and the hold lasted 2 ms. The intervening time in the
menu is excluded.

Each resident blob now allows one persistence probe at a time. The slot
lock is released before I/O, readers can still take a reference, and a
failed comparison keeps the bytes for later use. A guard releases the
claim even during unwinding. The immutable payload now reuses the input
allocation when its length equals capacity. Two stage references usually
fit inline. The shader translator, cache keys, replacement rules and driver
blob verification are unchanged.

Five alternating pairs of three synchronized readers used the production
decoder on the first 1,024 matching local base variants in a debug test.
The comparison used the old check-then-retire loop and the new per-blob
claim on the same input and storage type.

| Median per sweep group | Previous loop | Per-blob claim |
| --- | ---: | ---: |
| Cache probes | 2,513 | 1,024 |
| Decoded DXIL bytes | 37,549,770 | 14,725,529 |
| Bytes retired | 14,725,529 | 14,725,529 |
| Elapsed ms | 172.95 | 65.52 |

Every trial retired the same bytes. The test measures logical file probes
with warm OS caches. Physical disk traffic, cold startup and live gameplay
need their own measurements.

**Command recording.** Consecutive root setters on one recording now take
one state lock. Batches stop at other commands and the existing abandonment
poll. Diagnostic builds retain per-command accounting. Common barrier
groups keep their metadata inline, and subsequent chunks reuse reference
storage. A release microbenchmark of the setter bodies and a mock state
mutex measured 18.5 → 13.7 ns per binding for pairs, 18.0 → 9.5 for four,
and 15.4 → 7.9 for eight. Singletons rose from 17.6 to 18.5 ns. These
figures exclude rendering and depend on the live distribution of run lengths.

**Upload lookup.** Lists with over 32 blocks build an ordered address
index on the first nontrivial lookup. Immediate use of the newest upload
avoids the index. A synthetic test with four shuffled probes per block
including allocation registration and reset measured 259 → 65 ns per
block at 128 blocks and 1,002 → 99 ns at 512. Building the index for a
single older-address query after 512 allocations cost about 8 µs extra.
Measure list lengths and probe density before adjusting the threshold.

**Textures.** A matching immutable texture completed by another request
can be adopted before reads, before the last detile, or at publication.
Private pending writes retain their own destination and fence lifetime.
The log separates these three counters. Only a hit before reads can
avoid the storage read. Each shape caches up to 16 successful D3D12
footprints. A synthetic 1,024-iteration test of 14 subresources required
14 driver-query callbacks instead of 14,336. Upload offsets remain private,
failed queries retry, and larger indices fall back to the regular query.
Measure actual reuse before assigning a VRAM or frame-time benefit.

## Verification on Windows

The trial and earlier desktop runtime used the same release flags on this
machine. Independent empty caches received 1,024 evenly spaced containers
from a history of 19,054. All 1,024 cache files matched by key and content
(31,424,756 bytes). A single cold Fast run took 13.425 s on the earlier
build and 14.046 s on the trial. This sample offers no evidence of a
faster shader compiler. Full preparation on the trial then processed
1,024 cached shaders and 1,024 host pipeline checks with zero skips in
85.92 s. This offline mode can use stub pairings for graphics shaders.
It does not reproduce all the title's live pipeline states.

On a separate prefix of 256 containers, after priming the cache and
warming each executable, three pairs of Full runs measured 59/67/65 ms
on the earlier runtime and 61/58/65 ms on the trial. All used 256 shader
cache hits. The ranges overlap. Startup of the process and device is
outside these internal timers. Real-time FPS remains unmeasured.

The 1,024-pipeline run used four workers. Across 89 one-second samples,
private commit peaked at 591 MiB and the process high-water working set
reached 3,294 MiB. Shared and mapped pages can contribute to residency.
Neither figure measures total game memory. System memory headroom also
includes other processes, including a build late in this test.

The regular and diagnostics GPU suites, hardware queue and allocation
checks, pipeline history, shader publication failure and WARP preparation
were exercised. Hardware detiling matched CPU output byte for byte. The
optional debug-layer pass could not initialize (0x887A002D). The installed
DXC 1.9 shadow replacement differs from the pinned 1.8 digest. Compiling
the source with the installed toolchain reproduced the installed bytes.
The two disassemblies differ only in hash, compiler and validator metadata.
The pinned reference passed separately. Leave installed shader files intact.

## Reproduce and measure

Run the isolated overlap benchmark from a Windows checkout with the same
adapter and existing local cache. Keep private inputs outside the repository.

```powershell
$env:LARP_TEST_PSO_CACHE = 'D:\Puffin\cache\pipelines'
$env:LARP_TEST_SHADER_CACHE = 'D:\Puffin\cache\shaders'
cargo test --locked -p larp-gpu --lib pipeline::shed_tests::replay_overlapping_cache_probes -- --exact --ignored --nocapture --test-threads=1
```

For a play session, start the observer and launch the corresponding
desktop build. The observer matches the exact runtime path, samples one
process and exits when it closes. It writes a CSV beside the launcher log.

```powershell
python -I -B scripts/translation_memory.py 'D:\Trial\puffin.exe' --min-seconds 5
python -I -B scripts/translation_stats.py --memory --last 1 'D:\Original\logs\launcher.log' 'D:\Trial\logs\launcher.log'
```

Use one launcher at a time. Compare the same save, route, camera, power
mode and settings. Warm both, then alternate order and repeat. The portable
trial uses a save snapshot and a shared warm cache to limit disk use. For
a controlled cold comparison, use independent copies of the same initial
cache. Follow [visual regression checks](visual-regression.md) in separate
runs. Reject mismatched pictures, missing draws, pipeline drops and order
violations. Compare frame tails and hitches per minute along with means.
The script matches memory samples by UTC. A dash means data is missing.
VRAM reporting windows can straddle first DLSS evaluation.

## Highest-value follow-ups

1. **Find the critical path of slow command lists.** Separate inline work,
   incomplete workers and actual sleep. Record root run lengths, upload
   lookup counts and descriptor decode time on identical [CPU replay](cpu-replay.md)
   inputs. Compare the slowest lists and p95 preparation time. Keep queue
   ordering checks enabled. The measured planner alone cannot recover 7.79 ms.
2. **Measure GPU passes and allocation lifetimes together.** At the end of
   warm replay, 68 of 410 MiB free inside layer heaps belonged to streamed
   textures. The other 342 MiB was in buffer heaps. Log empty heap count,
   largest free span, fixed tiles and live allocation ages. Free space in
   partially occupied heaps may be unusable. All post-DLSS samples showed
   zero MiB kept textures. Trimming that cache has little supporting evidence.
   Use [GPU replay](gpu-replay.md) to time ray tracing, upscaling and copies.
3. **Eliminate eligible data copies.** Count exact, complete private mip
   fills on DirectStorage hits before attempting a borrowed decoded buffer.
   Require content validation and a lifetime through the final consumer.
   Retain ordinary copying for title-visible, partial, padded, guarded and
   failed requests. A disk cache limit is separate from the decoded zlib
   working set. The 192 MiB zlib limit, 128 MiB idle read pool and 256 MiB
   pending writer allowance describe ceilings, not measured savings.
4. **Measure overlap between different mip ranges.** For a proven immutable
   source and identical descriptor, a complete coarser suffix may be copied
   on the GPU. Require full coverage, queue ordering and fence retirement.
   Do not assume all storage reads can be split or suppressed.
