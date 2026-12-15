# Deferred draw packet evidence

## Scope

C02 counted 89,273 graphics and compute root setter calls per frame. The [two packet policies](windows-root-packets.md) need the distribution of *adjacent compatible direct draws* and the cost of restoring state after each packet. This replay-only probe observes the ordinary resolved path and keeps every rejection in its sample. It never changes a command, defers a draw, or executes an indirect packet.

The unit is a direct draw command encountered during deferred list translation. Mesh dispatches, indirect draws, compute and immediately recorded lists contribute no samples. Other commands on the translated list can end a run. Some lists may subsequently be abandoned or never submitted. Report this as a recording workload. There is no coverage denominator for all frames, GPU work or the global C02 counters.

## Collection and analysis

Use a normal `replay` build with deferred lists on, on an isolated diagnostic run in the next combined measurement batch. Use original shader bindings and leave `LARP_INDEXED_SRVS` off. Keep diagnostics, Tracy, card timing, fullscreen capture and the separate `.vkb` probe off. Record build hash, route, environment, logs and recording time. Set an absolute fresh file in a private existing directory on a volume with hard links. Choose the skip from prior observations, then repeat in a separate process for a held-out interval. The example skip starts at the beginning.

```powershell
$env:LARP_ROOT_PACKET_CAPTURE = "$HOME\PuffinLab\cpu\draws.vkp"
$env:LARP_ROOT_PACKET_SKIP = "0"
```

The one-shot capture needs exactly 2,048 draw attempts after the skip. The skip counts direct draw commands across translating workers, including dropped or abandoned attempts encountered in a chunk. The window is scheduling-dependent. Check for `deferred draw packet capture saved` in the log. A disabled deferred path, insufficient commands or a publication error can leave no file. Analyze offline with Python 3 and `blake3`. The lab environment has it.

```powershell
$py = "$HOME\PuffinLab\venv\Scripts\python.exe"
& $py -B scripts/translation_packet_capture.py "$HOME\PuffinLab\cpu\draws.vkp"
& $py -B -m unittest discover -s scripts/tests -p test_translation_packet_capture.py -v
& $py -B -m unittest discover -s scripts/tests -p test_translation_root_packets.py -v
```

Keep the file private. It includes original root constants, draw arguments, descriptor indices and generation counters. Host pointers and GPU addresses stay in the recording process. An equality-preserving identity token stands for each aligned CBV or raw SRV address within its chunk.

## Evidence required at a boundary

* `list/thin/packet_steps.rs` scopes one draw in one translated chunk. It accepts only the CPU state setters and pipeline selector between draws. The existing grouped setter loop and templates have the same admission guard. Barriers, queries, fixed-function setters including targets and heaps, dispatch, upload, wait, copy, close, reset and unknown opcodes cut the run. A worker handoff or chunk transition always cuts. An abandonment seen when the draw returns rejects that row.
* `draw/root_replay/packets/resolve.rs` checks the selected host PSO, root signature, list holds and complete physical root layout. All parameters must be attempted exactly once, have the current generation and match the type and width in the actual host state. This rejects a missing CBV even if its old value is still cached. The classified inputs are full constant blocks, aligned CBVs, raw SRVs, typed single promoted SRV tables and fixed bundles. Each table slot must belong to a list-owned run or to the staged region of this heap under the list's live serial. The recorded descriptor shape has to match for a single. The probe relies on the successful binder's existing lifetime contract for resolved addresses and the underlying resources of copied bundle descriptors.
* The physical draw must match every requested argument, including the signed base vertex. Check the input cache keys, bound copies, sizes, formats, strides, complete target records and usage notes. The list identity, PSO, root and generation, heaps, descriptor serials, frame, shadow changes, object lock generation, resource uses, texture writes, refresh, indirect epoch and inputs must stay equal to extend a run. A concurrent change of frame, backing or descriptor movement, or object lock generation during resolution rejects the row.
* An extra host command note during preparation starts a new run. This catches private card copies, zero padding and pending barrier flushes even when the indirect epoch stands. It can also split a harmless texture usage note. The first row after a cut can start a new packet after its preparation. Missing host draws, open queries, substitutions, rectangle expansion, writable views, arbitrary memory or structure traversal, indirect descriptor lists, volatile samplers, unsupported shapes and the already-indexed ABI are excluded. These filters can make the usable subset small or empty.

## File and checks

The little-endian `PFRPKT01` header holds the unsigned 64-bit skip and 32-bit count. Records sort by chunk and then global ordinal. Each has a 32-bit zero-based window ordinal, 64-bit chunk ID, four bytes for gap, rejection, argument count and root count, two 16-bit counts for attempts and actual setters, then four or five draw words. A rejected row has no roots. Counts are available only after a successful bind. A supported row adds eleven 64-bit counters for the recording, root generation, live serial, frame, shadow changes, descriptor movement, lock openings, refreshes, uses, texture writes and indirect epoch. Each root contains four bytes for kind, stage, width and detail followed by width words. Detail records the encoded single-view shape or the fixed bundle count. See [the wire types](../crates/larp-gpu/src/draw/root_replay/packets/proof.rs) for the enumerations.

The maximum complete file is 1,310,772 bytes, including a BLAKE3 digest. The worker frees its state lock before publishing from a synced temporary file. The address map has at most 32 entries per accepted draw, with a maximum of 65,536 distinct addresses across this window. A previous checkpoint stays local to each active chunk. Failing validation excludes the row. Broken framing or an inconsistent trace fails the offline analysis.

The [independent reader](../scripts/translation_packet_capture.py) checks every ordinal, cut, signature, stamp, descriptor encoding and in-run setter count before invoking the two planners. It reconstructs every accepted draw and all logical roots, checks each post-packet restore and leaves rejected events in place. The original policy requires fixed tables. The modeled alternate moves eligible **single** tables into an existing stage constant block. The [all-promoted shader experiment](windows-indexed-srvs.md) can also move bundle entries and has different packing rules. Evaluate it separately.

For each policy compare packet sizes, covered draws, argument bytes, measured host call counts in those draws, the conservative direct call floor and modeled calls including restores. These are structural opportunity counts. They cannot predict driver time, shader correctness, memory residency, execution ordering under a future implementation, or whole-game throughput. A low hit rate calls for inspecting the most frequent cut and rejection causes before implementing an encoder.

## Development checks on 15 December 2026

Three standalone Rust tests in `packets/proof.rs` passed. Four Python tests passed, including four seeded 2,048-command streams against an independent scalar grouping and cost oracle, interleaved workers, signed base vertices, omissions, unsupported parameters, redigested corruptions and truncation. A separate local stub harness exercised the Rust writer and both Python policies on 2,048 synthetic attempts. It deliberately omitted 16 draws and 28 CBVs, all detected. No title workload, driver measurements or live eligibility claims follow. Include `only_recognized_cpu_setters_can_extend_a_draw_run` and `draw::root_replay` in the next coordinated replay-feature test batch.
