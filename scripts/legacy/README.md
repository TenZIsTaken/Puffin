# Puffin Legacy for GTX 1080

This experimental Windows engine is separate from Original and Optimized.
Install to a writable user folder. In Puffin, set the game folder to the
directory containing game_scarlett_master.exe, choose **Legacy** under
**Play → Engine build** and press **Play**. Use F10 for in-game settings.
On a PC with integrated graphics, check that the NVIDIA card is selected
in the log. Allow time for first-use compilation and several GB of cache.
An SSD and a working Windows page file are recommended for 16 GB machines.

The target is a GTX 1080 8 GB with current compatible drivers, Windows x64
and an x86-64-v3 CPU such as the i7-7700K. Use a supported original game
executable. A CPU or GPU model alone cannot establish compatibility.

## Behavior

* Series S, 1920×1080, AMD FSR 3.1 Performance, no frame generation, no
  native mods. The launcher supplies these values on each start.
* The game and saves are shared. Back up important saves before testing.
  The title uses legacy-settings.ini and legacy-menu.ini, with bindings in
  legacy-controls.ini. The launcher appends legacy to the cache directory.
  Mesh conversion writes its own dump and cache in legacy/meshemu.
* The mesh translator converts requested pairs into vertex and compute work.
  Cold conversions can stall. Existing pairs are reused. We do not enable
  the third-party foliage and effects skip list or timed mesh draw drops.
* Automatic streaming keeps the title's total host pool and scales the
  individual asset categories to the graphics budget. An explicit stream
  limit still caps the pool. Look for "streamed memory: interval" in the
  launcher log for allocation retries, RAM and commit headroom.
* Legacy now reuses a bounded number of converter processes. They start
  on demand and retire when idle. LARP_MESH_CONVERTERS=0 selects isolated
  single-request conversion for diagnostics. Keep the converter paired with
  its proxy. The updated mesh cache uses a separate driver blob key because
  a supported single-pass mesh can now return its real graphics pipeline.
  If a later draw needs the compute and indexed fallback, the first caller
  builds it while other callers for that pipeline wait. This can stall on
  first use, but avoids losing the first draw to an unfinished compilation.
* Ray queries return misses. A screen-space lighting approximation and sky
  fallback replace ray-traced lighting. Three incompatible indirect-light
  programs that read absent acceleration structures are disabled. Lighting,
  reflections and shadows differ, particularly indoors and at night.
  Unsupported shaders and driver faults remain possible.
* Keep this folder together. Never move the local d3d12.dll into another
  engine, game, or system directory. Restore missing files with this installer.

## Rendering diagnostics

Legacy reports rejected indirect commands by original shader and pipeline
key, command layout and reason in the launcher log. Each row gives the
count for one cause and repeats the interval total. Null signatures precede
the historical counter and are reported separately. The mesh proxy counts
only draws that reached it. The conversion log gives cumulative counts of
finished small and indexed batches and the number of distinct jobs across
those batches.

In Legacy's ray-miss mode, five shadow programs have dedicated compute
variants that retain the lighting and mask writes without querying an
acceleration structure. Their installed shader and matching view declarations
are required. Set `LARP_LEGACY_SHADOW_MISS=0` for a diagnostic comparison
with the previous fallback. This changes warm manifest identity. Preserve
separate cache copies for comparisons. The existing Pascal hang protections
and indirect lighting exclusions still apply.

## Optional Legacy pipeline experiment

For a controlled trial, put an empty `prepare-companions.txt` beside
`puffin-legacy.exe` before Play. Remove it before the control run. Direct
launches can override this with `LARP_LEGACY_COMPANIONS=1` or `0`. The
launcher deliberately removes inherited LARP variables.

The experiment checks the game's registered depth-only passes after input
release and, if necessary, after render phase creation. It considers groups
of at least eight vertex shaders where each has two pixel alternatives and
only one was drawn on a previous run. One idle worker can prepare up to
64 exact alternatives. It checks free RAM, Windows commit and the graphics
budget before building and again before keeping each result. A retained
pipeline can stay in memory for the rest of that run. Strict waits, shader
exclusions, ordinary queue priority and draw history remain in force.

For a separate diagnostic, `trace-movement.txt` beside the same executable
records process focus changes, transitions of the mapped keyboard forward
action and pipeline waits of at least 50 ms in play. A direct run can use
`LARP_LEGACY_MOTION_TRACE=1`. Remove the file for scored measurements.
This marker measures an input command. The character may be stationary.
The log contains no new raw keyboard samples.

Use independent copies of the same pre-test data and pipeline cache.
After a pass has been drawn, normal history can prepare it on both runs,
so replaying a warmed save alone cannot measure first-use stalls.

## Source and build

Based on [cicicitroen/pascal-gtx10 v1.2](https://github.com/cicicitroen/pascal-gtx10/tree/7f7278fa68ddddf5a6d8351b746b550484be6c8b),
including LARP and meshemu. See LICENSE-larp.txt, meshemu/LICENSE and
meshemu/THIRD_PARTY_NOTICES.md. The source changes are in the patches
beside the build scripts. Microsoft Agility SDK 1.620.2, Visual C++ 14.44
app-local release runtime, DXC, SDL3 and AMD FidelityFX support files
remain under their respective licenses. No game data is supplied.

Run scripts/legacy/build.ps1 -Work <new-directory> from the modified Puffin
tree using PowerShell 7, Rust 1.98.1, MSVC x64 with ml64 and the Windows SDK
including dxc, Git, Node and pnpm. The source revision and checksums are
pinned. Do not put the work directory inside a Git checkout. For this
private build, run scripts/legacy/package.ps1 with the same -Work, the clean
2c3925e -DualZip, -RuntimeDir with the pinned D3D12 and SDL3 files, -MakeNSIS
and -SevenZip executable paths. The package script checks both old cores and
extracts and verifies the new installer. A new -Output directory is required
for each packaging attempt. The installer is an unsigned local build.
