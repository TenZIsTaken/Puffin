# VODKA on Apple silicon

Feasibility and implementation plan for the 0.7.1 source snapshot, 14 December 2026. For the current implementation and test commands, see [the Mac guide](macos.md).

## Recommendation

Start with the Windows x64 CLI under Rosetta, Wine and D3DMetal. Reproduce the [community Mac fork at f1fa732](https://github.com/mathiash98/vodka-macos/tree/f1fa7320407f250989d63d36d77d629b52c0f0cf) in isolation, then bring the smallest verified changes into 0.7.1. The fork identifies 0.6.3 as its base and already includes selected 0.7 changes. Compare by subsystem and retain this tree's newer fixes. Keep attribution for reused code.

The fork [reports gameplay on an M5 Pro](https://github.com/mathiash98/vodka-macos/blob/f1fa7320407f250989d63d36d77d629b52c0f0cf/docs/macos.md#nighttime-gameplay-after-the-descriptor-fix), with intermittent loading failures. An [upstream 0.7.0 report](https://github.com/skuza-oss/vodka/issues/1759) on an M4 Pro got through shader preparation and device creation but hung before the first present. The cause is unresolved. Use these as two distinct baselines. [Upstream Mac support request](https://github.com/skuza-oss/vodka/issues/1364).

## What the local Mac proved

| Check | Result | Remaining question |
| --- | --- | --- |
| Hardware | Apple M6, 12 GPU cores, 16 GiB, macOS 27.0.1. Metal reports unified memory and ray tracing. | What does D3DMetal expose to this Windows process? |
| Native Metal | A 4 KiB patterned copy between shared buffers matched byte for byte after GPU completion. Advisory working set 11.84 GiB, maximum single buffer 8.88 GiB. | Can the actual heaps, views, pipelines and streaming workload fit together? |
| Rosetta | A translated x86-64 Mac process exposed the [launcher's CPU features](../launcher/src-tauri/src/cpu.rs) with `ROSETTA_ADVERTISE_AVX=1` and ran a 256-bit integer add correctly. Several features were absent by default. | Repeat inside Wine. Test protected writes, exceptions and guest code separately. |
| Page size | Native process 16 KiB, Rosetta process 4 KiB. | Verify 4 KiB write tracking and placeholder remapping inside the selected Wine build. |

These observations describe the initial survey. The [Apple silicon preview](macos.md) now includes a local Wine toolchain, translated graphics checks and private title tests. Follow that guide to reproduce current results.

## First experiment on this Mac

Use a separate checkout of the pinned fork, a dedicated Wine prefix and a clean test profile. Keep saves, caches, logs and game files outside both source trees. Record the exact OS, runner, D3DMetal, executable and shader versions. Use a copy of a save for repeatable tests.

1. Follow the fork's [dependency list](https://github.com/mathiash98/vodka-macos/blob/f1fa7320407f250989d63d36d77d629b52c0f0cf/README.md#requirements-and-downloads). Its reference stack is CrossOver 26.3 / Wine 11, D3DMetal 4.0 beta 3 or newer with DXC from [Apple's Game Porting Toolkit](https://developer.apple.com/games/game-porting-toolkit/), x64 Microsoft `d3dcompiler_47.dll`, LLVM, lld, MinGW-w64 and rustup. Check the bundled libraries before obtaining a separate toolkit. Use the user's own unpacked title. The fork tests executable 1.0.2.1.
2. Run these checks **in the fork only** after configuring its dependencies. The probe and smoke tests use synthetic inputs.

   ```sh
   tools/macos/probe.sh
   tools/macos/smoke.sh
   tools/macos/vodka.sh config
   tools/macos/vodka.sh inspect "$PWD/target/macos/probe.exe"
   tools/macos/test-wine.sh -p larp-core -p larp-shader --lib
   ```

3. Run the fork and the unmodified 0.7.1 CLI with matched settings and isolated state. Start windowed at Series S, 720p output, no frame generation, no mods or vendor extras. Record actual render size separately. Test the fork's Metal 3 mode first, then Metal 4 with only that setting changed. Stop at the earliest difference in the stages below.

## Implementation order for 0.7.1

| Stage | Work in this tree | Evidence to move on |
| --- | --- | --- |
| 1. Build and launch | Adapt the fork's [build environment](https://github.com/mathiash98/vodka-macos/blob/f1fa7320407f250989d63d36d77d629b52c0f0cf/tools/macos/env.sh) under `tools/macos/`. Keep Rust 1.98.1 and MSVC. Add the `x86_64-pc-windows-gnullvm` target, C toolchain and DXC driver for [build.rs](../apps/larp/build.rs). Pass the Rosetta setting only to the launched process. Reuse [path handling](../linux/run.sh) without Proton, vkd3d or Linux DLL overrides. | Build locked CLI and all 109 current replacement HLSL files. Verify compiled shaders and sidecars. Check config, external drive paths with spaces and independent save/cache directories. |
| 2. CPU and memory | Keep the [PE loader](../crates/larp-loader/src/lib.rs), TLS, exceptions and x64 calls. Test the fork's [Rosetta-specific handling](https://github.com/mathiash98/vodka-macos/blob/f1fa7320407f250989d63d36d77d629b52c0f0cf/crates/larp-loader/src/rosetta.rs) for masked stores across guarded pages, half-float stores, and Zen-specific instructions. In [XMem](../crates/larp-hle/src/modules/xmem.rs), test disabling joins of adjacent *live* views on Darwin. A join briefly unmaps existing pages. Preserve address limits and empty placeholder merging. | Stand-in passes, protected writes resume with correct bytes, [remapping sentinel](../crates/larp-hle/src/modules/xmem/placeholder_tests/wine_sentinel.rs) and its negative control behave as expected. Verify import binding before executing the title. |
| 3. Graphics | Identify Darwin Wine explicitly. A spoofed vendor ID can trigger PC tuning. Exercise [device selection](../crates/larp-gpu/src/host.rs) with feature level 12.0, SM 6.6, enhanced barriers, Device10 and CommandList7. Probe binding tier 3, wave32, mesh shaders and DXR 1.1. | Submit a translated copy and verify bytes after a bounded fence wait. Run an indexed compute shader and test indirect counters after reset. If immediate writes fail, verify the fork's copy-from-zero-buffer fallback. |
| 4. Rendering | Keep the [portable Wine heap](../crates/larp-gpu/src/descriptor/host.rs) initially. This tree forces 1,000,000 entries under Wine. Many replacements hardcode slot 606783. A larger heap requires matching shader constants, sidecars and cache keys. Separate caches by backend, driver version and layout. Validate mesh output size, typed buffer reads, texture barriers and acceleration structure lifetimes. | Log device, shader preparation, first queue submission, fence completion, swap chain, first present and world entry separately. On a hang capture thread stacks and last submitted/completed fence values. Compare camera cuts, faces, lighting and moving geometry with a Windows reference. |
| 5. Gameplay and packaging | Verify input, audio, focus changes, saves, reloads and clean exit. Confirm nonempty ray-tracing structures and actual ray queries. [RT off](../crates/larp-gpu/src/rt.rs) uses an empty structure and is only a diagnostic control. Add a Mac dependency check and CLI wrapper before a GUI. | Proposed preview criteria are three consecutive cold/warm load pairs, save/reload parity and a 30-minute drive without hangs, corrupted frames or persistent audio breakup. Rerun Windows and Linux tests. Publish results by machine and version. |

## Where unified memory helps

The console and Apple GPU both use shared physical memory. VODKA still maintains [copies of game buffers](../crates/larp-gpu/src/shadow.rs), [queued uploads](../crates/larp-gpu/src/heapfeed.rs) and [delayed readbacks](../crates/larp-gpu/src/copyback.rs). The game can overwrite a range while an older frame still needs it. Shared memory can remove some staging transfers. It cannot remove the ordering requirement, texture layout conversions or the need for a snapshot in that case. See Apple's [storage modes](https://developer.apple.com/documentation/metal/choosing-a-resource-storage-mode-for-apple-gpus) and [working set guidance](https://developer.apple.com/documentation/metal/mtldevice/recommendedmaxworkingsetsize).

- **Budget one pool.** The [console profiles](../crates/larp-gpu/src/console.rs) report 7,776 MiB to Series S and 13.5 GiB to Series X. These are guest figures, not measured resident usage. The 11.84 GiB Metal recommendation is part of the same 16 GiB. Keep room for macOS, Wine, game data and compilation. Start with four loading workers and one in gameplay via `LARP_PIPELINE_WORKERS` and `LARP_IN_WORLD_PIPELINE_WORKERS`. Reduce concurrency if pressure rises.
- **Measure four configurations.** Test `LARP_HEAP_DIRECT` and `LARP_OBJECT_DIRECT` both off, each alone, then both on. Verify mappings succeed and bytes actually move in place. Preserve queued fallback for busy ranges. Compare three warm 60-second passes per configuration on the same route. Track real frame times (median, p95, p99), CPU submission time, GPU waits, direct versus queued MB/frame, [pool usage](../crates/larp-gpu/src/hostmem.rs), macOS pressure and swap growth. Avoid adding overlapping CPU and GPU counters.
- **Keep changes only on evidence.** The [fork's M5 Pro experiment](https://github.com/mathiash98/vodka-macos/blob/f1fa7320407f250989d63d36d77d629b52c0f0cf/docs/macos.md#reading-gameplay-measurements) moved 40.9 MB/frame directly and reduced submission preparation from 3.60 to 2.78 ms. Draw counts differed and FPS did not improve. Require repeatable frame-time or memory gains with visual parity before enabling either option by default.

## Longer-term Mac support

[Apple limits Rosetta starting with macOS 28](https://support.apple.com/en-us/102527). Do not assume VODKA qualifies. Test the fork's [experimental CrossArch route](https://github.com/mathiash98/vodka-macos/blob/f1fa7320407f250989d63d36d77d629b52c0f0cf/README.md#crossarch-on-apple-silicon) against the same probes, including setup without Rosetta. A native ARM64 launcher still needs a translator for the x86-64 game. A fully native runtime also needs equivalents for Windows image loading, ABI calls, virtual memory, exceptions, input and audio.

Consider a Metal renderer separately if profiling points to graphics translation or duplicate storage. Prototype one pass with shared CPU-updated buffers, private GPU-only resources, explicit completion tracking and output comparison. Include the cost of exchanging resources with the existing renderer. Apple's [DXIL converter](https://developer.apple.com/games/game-porting-toolkit/) can help with shaders. Descriptor binding, queues, barriers, residency, ray tracing and presentation remain renderer work.
