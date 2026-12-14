# MetalFX and direct Metal experiments on Apple silicon

> These measurements come from the VODKA 0.7.1 Mac development build, before the port to Puffin 0.7.3. Commands below use Puffin’s runner. See the [Mac guide](macos.md) for the current build and profile layout.

14 December 2026. Local development build on an M6 with 16 GiB of unified memory, macOS 27.0.1, Rosetta and MetalSharp Wine 15.0 with GPTK 4 beta 4. All game measurements use the same private, disposable reference profile. Only aggregate timings belong in this document.

## Using the launcher

Build the [Mac runtime and launcher](macos.md#mac-launcher) with the game closed. Under **Display**, select **1920 × 1080** or **1280 × 720**, then **MetalFX** under **Upscaling**. At 1080p, both TAAU and MetalFX use 1280 × 720 inputs. At 720p, MetalFX uses 848 × 480 after tile alignment. Expect less fine detail than native 720p. For interpolation select **MetalFX 2×**. This also selects Metal 4. The frame rate cap applies to the game. A 30 FPS cap allows up to 60 presentations per second if the game can sustain 30 FPS and every interval yields a midpoint.

- Generation starts off. Turning it off leaves the selected Metal mode in place so you can compare runs. Switching to Metal 3, selecting TAAU or changing to an unsupported size clears generation.
- The launcher verifies native MetalFX support and the two components of the Wine bridge. It checks upscaling and interpolation separately. An unsupported saved choice falls back to a supported configuration. A session warning indicates that the requested effect could not be confirmed.
- Interpolation requires a compatible Mac, macOS 26 or later and this runtime's Metal 4 mode. In a separate motion test the bridge advertised generation in Metal 3 but interpolation failed. The runner selects SDR for the session even if HDR10 is enabled in the game configuration. It leaves that file unchanged. Other output sizes and higher multipliers are outside the verified path.
- There is no game or vendor library in the launcher bundle. Keep the app in the checkout and use the [pinned setup](macos.md). Each launch uses an isolated Wine search path with the bundled NGX-to-MetalFX bridge. The empty discovery markers live in the dedicated staging folder. This avoids replacing Wine libraries or writing to the game folder.

## Implementation

VODKA already intercepts the title's temporal upscaling interface and records D3D12 work. The new path reuses its input resources and lifetime tracking. It supplies the current scene, depth, low-resolution motion, temporal jitter and history resets. The scene is already pre-exposed, so the MetalFX path disables automatic exposure. After three consecutive evaluation failures VODKA requests a switch to TAAU at the next supported render-thread reset. If the reset hook is unavailable, restart with TAAU.

The MetalFX generator uses the existing frame presenter, including its pacing thread and composition of the separate UI. It retains the camera, depth and motion from submitted work, rejects invalid sizes, and shows real frames during loading, missing inputs and history resets. A repeated interpolation error disables generation for that run. Creation, submission and presentation are different events. The runtime marks the first successful upscale evaluation and the first successful generated presentation separately. It waits for submitted work before discarding pictures on resize.

Metal 3 and Metal 4 maintain separate driver cache and pipeline history directories. The experimental Mullion driver has its own directory keyed by its D3D12Core digest and mode. On a shader miss the runner permits a read-only lookup in the other mode's existing DXIL cache. Mullion can read the default D3DMetal DXIL cache. Both reads use the same shader key and content validation, including host shader settings, wave width, heap limits and translator sources. Writes and repairs always use the current cache. There is no cross-driver pipeline binary lookup.

The graphics layer still targets D3D12, including its descriptor heaps, command lists, barriers and ray tracing. The Metal mode selector changes how D3DMetal targets Apple GPUs. The experimental [Mullion](https://github.com/dttdrv/mullion) option replaces D3DMetal with the DXMT-derived D3D12 implementation in the pinned runtime. The two native Objective-C tests below call Apple's frameworks directly. A native renderer for the whole title would also need to translate shader code, synchronize resources and handle all the host rendering work. The standalone tests only measure the workloads they implement.

## Reproducing the comparisons

Replace NAME with the same local snapshot for every run. The runner makes the temporary profile, and the game folder stays read-only. Do a warm-up run per mode. The first visit includes pipeline preparation. Do not run builds or probes alongside gameplay.

For an automated comparison, start with the game closed. The [drive runner](../tools/macos/benchmark_drive.py) waits for vehicle entry, measures the next minute, requests a normal window close and waits for the game to exit before starting the next case. Order and repeat cases as needed. Add `--resolution 1280x720` to compare at 720p. The default is 1080p.

```sh
/usr/bin/python3 -B tools/macos/benchmark_drive.py --reference-save NAME taau3 fx3 taau4 fx4 fg4
```

To exercise the same route from the app, use the following command, choose the settings and press **Play**. The script starts only in the reference session. **Close game** ends the run. Use a second shell to analyze the newest private log in the profile's `logs` directory.

```sh
LARP_MACOS_QUICK_START=1 PUFFIN_PROFILE_MEMORY=1 LARP_PSO_HINT_TRACE=1 \
  ./start-macos.sh launcher --reference-save NAME --input-script tools/macos/drive-road.txt
```

For individual manual trials, close the game between commands.

```sh
./start-macos.sh probe --backend mullion --metal-mode 4
./start-macos.sh benchmark-metalfx
./start-macos.sh benchmark-draws

export LARP_MACOS_QUICK_START=1 PUFFIN_PROFILE_MEMORY=1 LARP_PSO_HINT_TRACE=1
drive_reference() {
    ./start-macos.sh play --reference-save NAME --input-script tools/macos/drive-road.txt \
      --resolution 1920x1080 --scaling-mode 2/3 --frame-rate 30 --texture-detail 0 \
      --motion-blur off --depth-of-field off --perf-overlay 0 --despeckle 1 "$@"
}
drive_reference --metal-mode 3
drive_reference --metal-mode 3 --upscaler metalfx
drive_reference --metal-mode 4
drive_reference --metal-mode 4 --upscaler metalfx
drive_reference --metal-mode 4 --upscaler metalfx --frame-generation 2x
drive_reference --backend mullion --metal-mode 4
```

Close the window after at least 63 seconds in the driver layout. Compare the logs with `python3 -B tools/macos/pipelines.py --seconds 60 FIRST_LOG SECOND_LOG` and `python3 -B tools/macos/memory.py --scene drive --seconds 60 FIRST_LOG SECOND_LOG`. Use the paths printed for the private logs. The interval begins at the first driver layout. The input script attempts the same maneuvers, but traffic, collisions and scheduling affect how far the vehicle travels. A complete time window can include a stationary car. Compare speed, movement and submitted draw counts along with frame times.

The one-second MetalFX meter excludes intervals that straddle either boundary. The separate presentation trace counts successful swap-chain returns inside the whole window. It measures software pacing. Display refresh, frames discarded by the compositor, motion artifacts and end-to-end input latency need separate observation. Rendered frame times include simulation, CPU scheduling, memory pressure, compilation and GPU work. System swap growth is machine-wide.

## Fixed-save results

Each row is one full 60-second driving window, windowed, 30 FPS cap, full texture detail, SDR filter on, motion blur and depth of field off. The first row used the original executable. Cache history grew between runs. New modes started with the same four private creation and draw catalogs for pipeline prediction. Driver binaries were kept separate. The cold 2× run preceded the longer history reset guard and per-present trace.

| Output | Driver and scaler | Rendered FPS | Frame p50 / p95 / p99 / max, ms | Frames over 100 ms | Mean / max footprint, MiB | Draws per frame | Camera travel | Peak speed |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| 1080p | Metal 3 TAAU | 19.49 | 49.5 / 68.2 / 86.5 / 118.8 | 7 | 14,350 / 14,544 | 6,537 | 226 | 21.7 |
| 1080p | Metal 3 MetalFX | 16.79 | 55.6 / 89.7 / 130.8 / 581.3 | 32 | 14,332 / 14,697 | 6,820 | 400 | 27.2 |
| 1080p | Metal 4 TAAU | 18.12 | 52.8 / 76.8 / 98.2 / 229.4 | 9 | 14,305 / 14,706 | 6,520 | 293 | 28.3 |
| 1080p | Metal 4 MetalFX | 19.05 | 48.4 / 76.6 / 106.4 / 430.2 | 13 | 14,535 / 14,752 | 6,454 | 35 | 10.3 |
| 1080p | Metal 4 MetalFX 2×, cold | 11.38 | 67.1 / 173.9 / 225.5 / 585.8 | 185 | 14,916 / 15,337 | 7,184 | 64 | 7.9 |
| 1080p | Metal 4 MetalFX 2×, warm | 12.30 | 62.7 / 171.2 / 205.8 / 234.4 | 180 | 14,961 / 15,390 | 7,495 | 84 | 12.1 |
| 720p | Metal 4 MetalFX | 20.69 | 45.5 / 65.2 / 110.9 / 185.1 | 14 | 13,838 / 13,993 | 7,073 | 38 | 10.8 |
| 720p | Metal 4 MetalFX 2× | 18.31 | 52.9 / 76.3 / 100.6 / 171.2 | 12 | 14,194 / 14,491 | 5,535 | 201 | 14.9 |

The camera column sums sampled displacements in world units. Speed is the game's own streaming field. Positions and traffic diverge despite identical inputs. The 1080p Metal 3 MetalFX run covered the most ground. Its swap-in and swap-out counters grew by 1,028 and 1,777 MiB during the drive. These numbers do not support a claim that a particular upscaler alone caused the difference in frame times.

### Presentation pacing

| Mode | Real + generated presents | Presents/s | Gap p50 / p95 / p99 / max, ms | Gaps over 100 ms |
|---|---:|---:|---:|---:|
| 1080p TAAU, Metal 4 | 1,087 + 0 | 18.12 | 52.8 / 77.0 / 98.1 / 230.8 | 9 |
| 1080p MetalFX 2×, warm | 736 + 736 | 24.53 | 31.8 / 98.8 / 143.6 / 181.9 | 73 |
| 720p MetalFX | 1,241 + 0 | 20.68 | 45.5 / 65.2 / 110.7 / 185.9 | 14 |
| 720p MetalFX 2× | 1,098 + 1,099 | 36.62 | 26.5 / 40.3 / 53.8 / 134.8 | 2 |

A midpoint can fall in a different window from the paired real frame. The complete one-second intervals in both generated runs had equal real and generated counts, zero evaluation and presentation errors, and zero missing camera or input events. Each created one interpolator. On the warm 1080p run the 180 slow rendered frames averaged 70.4 ms in GPU-related waits and 7.7 ms in the presenter's generation call. Zero had more than 10 ms of pipeline wait. Timers can overlap. The process reached 15,390 MiB in that drive with system swap up 2,000 MiB from launch. Even 720p 2× saw swap grow by 1,690 MiB. Frame generation adds work and leaves simulation stalls visible.

### Launcher verification

The fixed-save app session began with the normal native 720p preferences. Selecting MetalFX offered 2×, which selected Metal 4 automatically. Moving between 720p and 1080p updated the indicated input. Switching to Metal 3 cleared generation. The 720p app launch with 2× restored confirmed 848 × 480 input, 1280 × 720 output and the 30 FPS cap in the runtime log.

During the first 50 seconds in the vehicle, the launcher run rendered 17.52 FPS and returned 875 real and 876 generated presentations (35.02/s). The p99 presentation gap was 50.1 ms and the largest was 84.5 ms. There were six rendered frames over 100 ms. The speed field peaked at 29.1. Only 30 frames covering 1.87 seconds followed a speed at or above the 28-unit threshold, with no rendered frame over 100 ms in that short sample. The Metal 4 TAAU run had 1.01 seconds above threshold. Neither sample establishes sustained fast-driving performance.

The camera locked 50.18 seconds into the extended drive and unlocked at 54.21 seconds. The automated analyzer correctly rejected a continuous 60-second driver comparison there. The presenter spent three frames warming after each transition and resumed generation. Use `pipelines.py --seconds 50` to reproduce the uninterrupted opening segment.

Across 200 elapsed seconds, including that camera transition and periods of little movement, the swap chain returned 3,926 successful real and 3,920 successful generated presentations. The meter recorded six warm-up frames, zero missing inputs or cameras, and zero evaluation or presentation errors over the 198.60 seconds of complete meter intervals. This is a stability check. It includes stationary time and does not represent an average at speed.

### Alternative renderer

Mullion passed the device, 2,097,152-entry descriptor heap, indirect reset, copy, fence, readback, packed lighting and tile tests. The game confirmed that `winemetal.dll` loaded with its device. It found 5,577 of 5,577 translated shaders on its first start via the read-only lookup. On repeat it found 5,799 and loaded 5,466 driver pipeline binaries. Time to the first on-foot layout fell from 209 to 68 seconds.

Both Mullion Metal 4 attempts stopped presenting at the first on-foot layout and ended at the same access violation (0xc0000005). A third attempt with Metal 3 reached the on-foot layout after 66 seconds and failed at the same instruction. The logs include two rejected double-precision compute shaders, nine graphics pipeline failures after retries, unsupported texture writes and stalled queues. The cold process sample included Metal compute pipeline creation. The exact cause of the crash remains unresolved. There is no driving FPS result for these attempts. Keep this backend confined to disposable tests.

## What the native tests cover

- [Native graphics](../tools/macos/draw-direct.m) and [D3D12 graphics](../tools/macos/draw-probe.c) draw 6,400 tiles at 1280 × 720 with one pipeline, a sequential vertex buffer, no depth and no swap chain. There are ten warm-up frames and 60 frames per measurement. Serial waits after each frame. Batched waits every three. Merged uses those same batches with a single draw per frame. Both the 6,400-draw and one-draw paths verify all 6,400 tile centers outside the timers. The first version used a vertex-ID assumption that failed the check on all translated devices. These results use only the corrected versions.
- [Native MetalFX](../tools/macos/metal-direct.m) and [MetalFX through Wine](../tools/macos/metalfx-probe.c) use prepared synthetic scene, depth, motion and display images. Both use a 1280 × 720 temporal input and a 1920 × 1080 output. The combined test also interpolates independent prepared display frames. It isolates the two effects without the game's composition or presentation. Each mode warms for 20 frames, then measures 120 serialized frames and 120 frames in groups of six. The translated test sets NGX parameters per frame. The native test keeps invariant properties on the objects.
- An untimed moving edge travels in both directions. The first test showed that the first three outputs after reset could repeat the current image. VODKA now primes the interpolator with three real frames. The corrected test checks 14 upscale outputs and eight subsequent midpoint positions in combined mode. A midpoint at the current edge fails this check even if the API reports success.
- These are wall milliseconds per **input** frame, including CPU work and draining the queue. They exclude startup, readback and display. The game mixes many shaders, state changes, barriers, transfers and asynchronous queues. A fullscreen tiled grid cannot predict end-to-end title performance. The merged case also assumes compatible state and contiguous vertices, which arbitrary title draws do not guarantee.

### Native timing results

Medians of three successful runs, in ms per frame. Lower values are better.

| Tile grid | Serial | Batched | Merged |
|---|---:|---:|---:|
| Native Metal | 0.820 | 0.325 | 0.078 |
| D3DMetal 3 | 0.981 | 0.441 | 0.109 |
| D3DMetal 4 | 0.899 | 0.382 | 0.109 |
| Mullion 3 | 0.918 | 0.396 | 0.113 |
| Mullion 4 | 0.885 | 0.388 | 0.109 |

| Effects | Serial upscale | Batched upscale | Serial upscale + interpolate | Batched upscale + interpolate |
|---|---:|---:|---:|---:|
| Native MetalFX | 1.303 | 0.779 | 3.122 | 2.808 |
| D3DMetal 4 bridge | 1.269 | 0.848 | 4.288 | 3.206 |

In the batched tests the typical native saving over D3DMetal 4 was about 0.058 ms for 6,400 draws and 0.398 ms for the combined effects. Individual runs varied. Batched native drawing ranged from 0.323 to 1.035 ms, and serial combined bridge times ranged from 3.92 to 7.78 ms. Merging compatible draws in D3DMetal 4 saved about 0.27 ms in this single-state scene. None of these savings establishes the speed of a full native game renderer.

## Recommendations and limitations

1. For a 16 GiB Mac keep the existing native 720p configuration as the starting point. For interpolation try 720p, MetalFX 2× and a 30 FPS game cap. Expect softer detail, possible artifacts around thin geometry and motion, and latency from interpolation. For more detail at 1080p leave generation off and compare TAAU with MetalFX on the same route.
2. The fixed save makes loading repeatable, but the open-loop route still diverges. Use steering feedback or a fixed simulation replay before tuning for sustained high speeds. Compare GPU completion waits, pressure and missed texture deadlines. Capture physical display cadence and input latency separately.
3. Neither pixel checks on synthetic patterns nor presentation counters validate lighting, UI separation or ghosting across a complete game. The base path and MetalFX both logged occasional dropped indirect work and the existing suspension timeout on normal window close. Keep private reference runs isolated. Investigate these warnings separately.
4. Before pursuing a native renderer, measure real shader mixes, descriptor changes and queue synchronization. A practical next step is a trace-driven native replay with synthetic resources and no game assets. For Mullion, first reproduce the pipeline refusals and unsupported unordered texture view in minimal tests.

## Verification

- The Wine test runner recorded 523 passes across 30 invocations. The synthetic title smoke test passed.
- The native launcher suite recorded 188 passes with three ignored. All 91 frontend and 46 Python runner tests passed.
- The rebuilt and signed launcher started a reference game with the selected profile, closed it on request and returned to Play. The normal launcher preferences and all reference-save checksums matched after testing.

## Credits

The Wine bridge and direct NGX integration adapt the GPL work in [mathiash98/vodka-macos](https://github.com/mathiash98/vodka-macos/tree/f1fa7320407f250989d63d36d77d629b52c0f0cf) and [zzoko/larp-macos](https://github.com/zzoko/larp-macos/tree/c97f36cc). The MetalFX interpolation feature lives in [dlssfg/metalfx.rs](../crates/larp-gpu/src/dlssfg/metalfx.rs), with the corresponding upscaler in [dlss.rs](../crates/larp-gpu/src/dlss.rs). The graphics probes use the runtime from [MetalSharp Wine](https://github.com/metalsharp/MetalSharp-Wine/releases/tag/v15.0).
