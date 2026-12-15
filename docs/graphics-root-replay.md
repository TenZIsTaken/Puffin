# Graphics root binding replay

## What the desktop trace establishes

The C02 replay-feature run on the 9800X3D covered 4,481 frames in 21 complete five-second reporting windows. Weighting the rounded `tablefill` lines by frames yielded the following per-frame counts.

| Resolved arguments | Sent to D3D12 | Suppressed |
| --- | ---: | ---: |
| Tables | 37,285 | 30,776 |
| Root views | 34,686 | 29,501 |
| Constant blocks | 17,302 | 112 |

The one complete window in the first hold (172 frames) reached 219,162 attempts and 121,267 calls per frame. These totals cover graphics and compute. Roughly 1.43 ms per frame of unsent GPU gaps overlapped deferred translation on that route. The existing trace cannot attribute those intervals to setters. Live reporting adds CPU work. Prior `.vkt` captures lack ordered root commands, argument values and signature boundaries.

## Capture

Build with `replay`. Set the following only for an isolated capture run with an absolute fresh file on a volume supporting hard links. Keep the trace private. It contains original root constants.

```powershell
$env:LARP_ROOT_REPLAY_CAPTURE = "$HOME\PuffinLab\cpu\first.vkb"
$env:LARP_ROOT_REPLAY_SKIP = "5000000"
```

After the requested number of graphics bind attempts across recording threads, each list becomes eligible at its next graphics root signature change. The first complete run to publish wins. Require 32 consecutive successful graphics binds on one list, one stable ordered parameter layout covering all indices from zero, no duplicate setters, a table, a view, a constant block and at most 62 root DWORDs. A compute bind, signature change, list change or incomplete bind breaks the run. Two DWORDs remain for a verification UAV. An ineligible or partial run produces no output. Confirm `graphics root binding capture saved` in the log and check its time against the camera markers. Capture a second file with a different skip in another process, retaining the binary hash, log and settings.

The file has an eight-byte `PFRBIND1` tag, skipped and first-attempt ordinals (two u64), bind and parameter counts (two u32), and one four-byte tuple per parameter (kind, index, width, reserved zero). In bind order each parameter stores the first changed word and count as two bytes followed by the complete u32 value vector. A suppressed setter has a zero span. View addresses and table handles become dense, nonzero identity tokens scoped by argument kind. All integers use little-endian byte order. A BLAKE3 digest of the preceding bytes closes the file. The parser rejects malformed, truncated, reordered-schema, extra or inconsistent data. It verifies each emitted range against a row-difference oracle and both state trackers.

## Hardware checks and paired trials

Run in a clean shell with the SDK environment, the game closed and other GPU work idle. Clear all capture and timing flags. The Windows fixture selects the offline D3D12 device. Its smoke test uses deterministic synthetic data.

```powershell
$filter = 'draw::root_replay::offline::device'
cargo test --locked -p larp-gpu --features replay --lib draw::root_replay -- --test-threads=1
cargo test --locked -p larp-gpu --features replay --lib "${filter}::smoke" -- --exact --ignored --test-threads=1
$env:LARP_ROOT_REPLAY_INPUT = "$HOME\PuffinLab\cpu\first.vkb"
$reports = foreach ($i in 1..5) {
    $env:LARP_ROOT_REPLAY_OUTPUT = "$HOME\PuffinLab\cpu\first-$i.csv"
    cargo test --locked --release -p larp-gpu --features replay --lib "${filter}::compare" -- --exact --ignored --test-threads=1 | Out-Host
    if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $env:LARP_ROOT_REPLAY_OUTPUT)) { throw "graphics replay failed" }
    $env:LARP_ROOT_REPLAY_OUTPUT
}
python scripts/root_stats.py @reports
```

Both arms receive the same resolved input stream. Native uses a fixed slot mask and constant storage with predetermined offsets. Puffin executes `draw::Sent`, including its generation changes and partial-word comparison. Neither gets prerecorded decisions. Both record actual graphics root setters and one point draw per bind on a D3D12 list. Before and after timing, both execute the complete stream on the GPU. The vertex shader writes a row tag, all root constants and the unique marker behind each bound table and view to a UAV. All words of all 32 checkpoints must match independent CPU expectations. A stale field, missing draw or device failure prevents report publication.

Samples cover 48 repetitions per recording. The test closes and discards timed lists without submission. Instrumentation, capture parsing, PSO creation, argument remapping, command list acquisition, setup, close, submission and readback are outside the measured interval. Each of twelve paired blocks interleaves native/native and native/Puffin phases, alternating ABBA and BAAB across blocks. A uses native. B uses native in the control and Puffin in the comparison. CSV timing is wall nanoseconds and calling-thread cycles. The script validates order, identities and complete samples, then reuses the table replay bootstrap. Per-call results divide by 1,536 resolved binds, each with one point draw. Repeated processes, both orders and control spread matter more than the fastest sample.

The verification signature substitutes a one-entry raw SRV table for each original table, including sampler handles. This preserves identity and equality at the setter boundary. Resource contents, sampling behavior, pipeline selection, command decoding, descriptor preparation, other signatures, queue effects and actual game pixels remain outside this test. The reference only measures CPU recording of the captured root argument pattern. Never turn this ratio into a whole-game performance or visual equivalence claim.
