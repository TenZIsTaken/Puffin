# Independent replay of buffer upload planning

The [capture](../crates/larp-gpu/src/host/copy_stream/capture.rs) records buffer copy planner inputs in a `replay` build. During a planned diagnostic use a private, fresh, absolute `LARP_COPY_REPLAY_CAPTURE` path ending in `.vku`. Set `LARP_COPY_REPLAY_AFTER` to the first positive presented-frame number, default 3000. Require the saved message, the recorded counts, both digests and the log around the chosen 64 consecutive frames. A later batch must arrive to finish the trace. Gaps, out-of-order frames, invalid ranges, empty batches and budget overruns invalidate the trace. Keep these intrusive captures out of scores.

New captures use `PFCP0002`. Each native COPY list produces one record with up to three ordered batches. The first nonempty drain selects the frame. The early phase drains the fed heap, pieces and owned buffers in that order. The late phase drains pieces, owned buffers and the fed heap. Omit empty drains and start a new list at each flush. Objects and taken buffers can share the owned batch. Staging sources may be shared. Destinations must be disjoint across batches and separate from every source. Both decoders also accept `PFCP0001`, whose only legal two-batch grouping is owned followed by heap with at most 4,096 row pairs.

Both versions start with an eight-byte ASCII signature, a little-endian u64 first frame and u32 frame count. Each list has a u32 relative frame, batch count and ID count. Each batch has a u32 row count. Each row has the class, destination and source IDs as u32 and destination offset, source offset and length as u64. IDs are zero-based sorted ranks of resource identities **within that list**, preserving equality and sort order across all its batches. No payload or resource pointer is serialized. A u32 maximum sentinel, list count, row count and 32-byte BLAKE3 digest of all preceding bytes close the file. Limits are 8,192 lists, 65,536 rows per batch and 262,144 rows total.

## Reference and verification

The [standalone Rust harness](../scripts/native/copy_replay.rs) includes the [production planner](../crates/larp-gpu/src/host/copy_stream.rs) directly as arm A. Arm B uses preassigned resource IDs and independent, retained per-destination interval maps. It truncates or splits older writes as newer writes arrive. Plans must agree on every surviving destination byte's class, source ID and source offset after sorting and merging adjacent mappings. The [independent Python verifier](../scripts/translation_copy_reference.py) uses reverse painting and checks coverage, order, counts and digests. Source snapshots must be immutable and destinations disjoint across resources. No assumption of identical resource lifetimes across lists is justified.

In the MSVC SDK environment after a locked debug library build in the private test target, use the same toolchain and matching dependency artifacts. Example commands follow for the local lab.

```powershell
$lab = "$HOME\PuffinLab"
$deps = "$lab\tests\debug\deps"
$b3 = Get-ChildItem -LiteralPath $deps -Filter 'libblake3-*.rlib' | Sort-Object LastWriteTime -Descending | Select-Object -First 1
$flags = @('--edition', '2024', '-C', 'opt-level=3', '-C', 'target-cpu=x86-64-v3', '--extern', "blake3=$($b3.FullName)", '-L', "dependency=$deps")
rustc @flags --test scripts/native/copy_replay.rs -o "$lab\cpu\copy-check.exe"
& "$lab\cpu\copy-check.exe"
& "$lab\venv\Scripts\python.exe" -IB scripts/tests/test_translation_copy_reference.py
rustc @flags scripts/native/copy_replay.rs -o "$lab\cpu\copy-replay.exe"
$trace = "$lab\cpu\first.vku"
& "$lab\cpu\copy-replay.exe" $trace 32
& "$lab\venv\Scripts\python.exe" -IB scripts/translation_copy_reference.py $trace --expect-output-blake3 $digest
```

Set `$digest` from the Rust output. Check the input digest too. Record the build hash and archive all outputs. The synthetic Rust suite includes 500 randomized streams. The Python and Rust suites check fixed digests for both formats, including 64 alternating early and late three-drain lists. The Python suite also checks malformed data, class counts and an independent byte oracle. The private verifier uses blake3 1.0.12.

Each measured sample covers the requested number of complete passes over the 64 frames. The harness warms ABBA, then runs ABBA, BAAB, BAAB and ABBA and repeats output verification. It reports elapsed nanoseconds, Windows thread cycles where available and emitted command count. Planning and emission into an observed vector are included. Parsing, ID assignment, byte verification, D3D12 recording and GPU execution are outside timing. Keep multiple process repeats and held-out inputs separate. These measurements exclude alternative scatter routes, payload equality, driver cost, alias coherence, PCIe traffic, queue overlap and native whole-frame performance. Use [versioned upload analysis](windows-owned-versions.md) for the ownership question.
