# Native D3D12 replay of buffer uploads

This standalone Windows fixture tests how much work is required to restore a fixed set of CPU-authored buffers when the GPU can overwrite the entire public destination between uploads. It uses synthetic inputs only. It opens no window, executes no guest or shader code and requires no captures, installed game or cache.

The [writer audit](../../../docs/windows-object-writers.md) explains why a previous CPU snapshot cannot certify current public bytes. This fixture starts at the boundary where the application already has immutable CPU snapshots. It compares native implementations of the same upload duty, independently of Puffin's Rust planner. An [isolated runtime test](../../../crates/larp-gpu/src/shadow/first_upload_tests/mirror.rs) exercises the actual Puffin path separately.

## Four implementations

All four receive the same chronological events. Each uses one persistently mapped, write-only upload buffer and one dedicated default-heap destination per object. Each resolves overlapping prefix writes in event order. Every surviving public byte must be written once, including the recycled suffix on first use. No implementation reads the public destination to decide what to transfer.

| Arm | Source and order |
| --- | --- |
| A · `direct` | Native baseline. Resolve the last write per object, write directly to the mapped staging interval, record one contiguous copy per object and submit once. No comparison or extra image. |
| B · `split` | Keep private CPU and device images. Patch the private buffer with changed ranges. If any patch exists, use a separate copy-queue execution before the public copies. Record both lists before submitting either. No intermediate host wait. |
| C · `barrier` | Issue exactly the B copy commands in one list. When patches exist, place one whole-buffer enhanced barrier on the private arena between writes and reads. |
| D · `fixed` | Seed each private template once. On every subsequent eligible use compare the new host snapshot only to that first image. Copy unchanged runs from the device template and changed runs directly from staging. Use a single contiguous host copy when the split would require over 16 commands or at least 75% of the bytes changed. The template stays immutable through fallbacks. |

B and C compare exact 4 KiB quanta, including a short final quantum. They merge gaps of at most 4 KiB and then merge the smallest remaining gaps until at most eight patch commands remain per object. Both restore the whole logical payload even when the private image needs zero patches. D classifies the same granularity into disjoint public writes and uses the same single-list barrier for its initial seeds. The D crossover is an explicit heuristic. Its optimality has not been established.

Every arm bypasses reuse for a repeated destination in a drain, an event carrying padding, a modeled fault or a record smaller than 64 KiB. Bypasses cannot change the private images. The copy-only queue uses buffer synchronization with `COPY` on both sides and access changing from `COPY_DEST` to `COPY_SOURCE`. The barrier covers the entire buffer. See Microsoft's [Enhanced Barriers specification](https://microsoft.github.io/DirectX-Specs/d3d/D3D12EnhancedBarriers.html#buffer-barriers) for buffer scope and queue restrictions.

## Deterministic workload

[oracle.hpp](oracle.hpp) fixes 17 identities from 4,099 to 4,194,441 bytes. A drain has 16,454,236 logical bytes and 16,973,824 bytes of rounded destination storage. The volume is near the order of magnitude observed for a frame of Object uploads. These lengths, update patterns, batch boundaries and frequencies are invented stress cases. They cannot estimate the real distribution or the number of drains in a frame.

Each profile runs six ordered drains, numbered 0 through 5. The first contains a 131,209-byte object whose earlier recycled upload includes zero padding to 196,608 bytes. A later close replaces the payload while preserving all 65,399 initialized suffix bytes. This makes 16,519,635 public bytes in drain 0 and delays the private seed for that object until drain 1.

* `repeat` keeps payloads identical. From drain 2 onward, B, C and D should send 69,634 host bytes for the two short objects and restore 16,384,602 device bytes.
* `sparse` changes edges and an interior byte. Drain 3 adds widely separated modifications that exceed the eight-patch budget on larger objects.
* `dense` changes every logical byte on every update. D can choose a whole direct copy while B and C still maintain a changing replica.
* `mixed` rotates repetition, sparse, dense and scattered changes between objects. It also includes two closes of a previously seeded object and a simulated unreadable event with zeroed bytes.

Each profile emits a SHA-256 of its actual input. The hash covers six consecutive little-endian groups. Each starts with a u32 event count, then one u32 object ID, u32 snapshot byte length, u32 fault flag and the actual snapshot bytes per event. The seed is a decimal u32. No arbitrary stream parsing or unbounded allocation is exposed.

## Correctness checks

The chronological oracle applies **all** events by direct prefix replacement. A separate volume ledger classifies eligible events and retains references to earlier immutable inputs. It predicts B and C patch bytes by scanning for differing bytes and subtracting the largest profitable holes. D's ledger counts source changes and bytes independently. The [range builder](plan.hpp) instead constructs commands from equal and changed runs and merges short gaps. Before a device trial, an in-memory execution of each plan must agree with the chronological oracle on every byte and with the ledger on patch, direct and device byte counts, call counts, barriers and executions. It checks private patch bounds, complete disjoint public coverage and identical B and C plans.

The [device fixture](replay.cpp) clears private state before every six-drain pass. A separate GPU copy before every drain places the bitwise complement of each required byte in the public allocation, with deterministic canaries in untouched tails. A full readback must prove this initial condition. A second readback after the test verifies every byte of all 17 destinations, including all remaining padding. Only readback heaps are mapped for CPU reads. Command tuples and volumes recorded for the GPU must equal the checked CPU plans. The first failing object and offset are reported for byte mismatches.

This is a serialized test. The GPU verification reads are outside all candidate algorithms and timing scopes. The fixture waits for each copy fence before reusing command allocators, changing the staging memory or releasing resources. A timeout, failed API call, missing feature, device loss, stream discrepancy or byte mismatch fails the run.

## Reproduce

Use a Windows x64 Visual Studio developer shell, C++20 and a Windows SDK with enhanced barriers. Choose an unused private output directory outside the repository. Record the source and executable hashes.

```powershell
$src = (Resolve-Path 'scripts/native/object-mirror').Path
$work = Join-Path $HOME 'PuffinLab/object-mirror-reproduction'
New-Item -ItemType Directory -Path $work -ErrorAction Stop | Out-Null
Push-Location $work
try {
    cl.exe /nologo /W4 /WX /std:c++20 /EHsc /O2 /utf-8 /Fo"replay.obj" /Fe"replay.exe" "$src\replay.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'C++ build failed' }
    Get-FileHash "$src\oracle.hpp", "$src\plan.hpp", "$src\replay.cpp", .\replay.exe
    foreach ($seed in '0', '517', '4294967295') {
        & .\replay.exe --cpu $seed
        if ($LASTEXITCODE) { throw 'CPU differential failed' }
    }
} finally {
    Pop-Location
}
```

The next two commands are separate opt-in hardware sessions. Use the first high-performance hardware adapter. Check its logged name, device ID and LUID against the intended machine. Preserve the complete output and exit status.

```powershell
& "$work\replay.exe" --gpu 517
if ($LASTEXITCODE) { throw 'GPU differential failed' }
```

```powershell
& "$work\replay.exe" --measure 517 1
if ($LASTEXITCODE) { throw 'Measured replay failed' }
```

Require the final `pass` line. CPU mode checks 96 plans without creating a D3D12 device. GPU correctness mode adds 96 GPU drains without queries. Measurement requires copy-queue timestamp support. It warms each arm once per profile, then accepts one to three balanced blocks. A block comprises four complete orderings, ABDC, BCAD, CDBA and DACB. This rotates each arm through each position with every ordered pair of adjacent arms represented once. Each block adds 384 timed drains. All six epochs, including cold seeds, remain in each measured stream. With one block the final line must report 480 GPU drains and 384 samples.

## Reading results

Each sample identifies its profile, pass, position, arm and epoch. Match input digests and entire workloads before comparing paired passes. Sum all six epochs within each pass. Preserve cold and warm rows for inspection. Repeat in fresh processes with held-out seeds before interpreting timing.

* Host-to-device bytes equal `patch_bytes + direct_bytes`. Final public bytes equal `direct_bytes + device_bytes`. The matching `*_calls` fields count actual buffer-copy commands. `executes` and `barriers` exclude the poison, clearing and verification operations.
* `cpu_ns` and `thread_cycles` cover grouping input, planning, comparison, staging writes, updating CPU images, command recording, execution calls and the queue signal. They exclude generation, capture of immutable events, persistent resource creation, fixture reset, fence waiting and verification. Thread cycles are raw counts.
* `copy_ticks` spans the first through last transfer on the copy queue, including any split submission gap. Divide by the logged `timestamp_hz` for seconds. Fewer than 32 ticks flags a coarse sample. Zero or reversed intervals fail. Retain coarse rows and treat fine differences there as unresolved. Never add overlapping CPU and GPU intervals together.

The executable shares fixture allocations across arms for consistency. The real public buffers use 16,973,824 bytes of logical allocation width in total. The device arena, upload and readback each reserve another 16,973,824 bytes, plus allocation granularity and test infrastructure. Direct requires no private replica in its algorithm. Device and CPU comparison storage are preallocated, with fixed identities and no eviction pressure. These are fixture sizes, not residency measurements. This experiment excludes guest execution, live alias discovery, async overlap, game rendering, shared staging contention, original capture costs and frame pacing. It cannot establish native game parity.

## Check the source heaps separately

[placement.cpp](placement.cpp) audits one offscreen copy queue on the selected hardware. Build in a fresh private working directory from an x64 Visual Studio developer shell with a recent Windows SDK. Copy just this source file into it.

```powershell
cl /std:c++20 /EHsc /W4 /WX /O2 placement.cpp /link d3d12.lib dxgi.lib bcrypt.lib
if ($LASTEXITCODE) { throw 'Placement build failed' }
.\placement.exe --audit
if ($LASTEXITCODE) { throw 'Placement audit failed' }
```

Check the adapter, heap descriptions, per-segment usage, clock calibrations, mapped fill times, timestamps, completion intervals and final pass receipt. On supported hardware there are four source types, each with one warmup and three measured receipts. Each receipt covers eight disjoint 16 MiB chunks of fresh data. Include poison, full readback and guards. Keep source allocation and mapped stores separate from the transfer interval. No inference about physical residency follows from a DXGI segment charge alone. Compare clocks within one adapter and process. This diagnostic does not measure PCIe traffic or provide a stable ranking of heap types.
