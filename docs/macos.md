# Apple silicon preview

Puffin 0.7.3 includes a native Apple silicon launcher. The game runs through the Windows x64 CLI using Rosetta, Wine and D3DMetal. Both the launcher and [Terminal commands](../start-macos.sh) use the same local Mac profile.

## Moving from VODKA

Puffin stores the Wine prefix, shader caches, settings and saves in `~/Library/Application Support/Puffin-Mac`. It leaves the VODKA profile in place. An existing complete toolchain in `~/Library/Caches/vodka-dev` can be reused automatically when there is no Puffin tool cache. Set `PUFFIN_TOOLS` to an absolute directory to choose a specific toolchain. For a fresh installation use `setup` below.

The translator and executable identities changed. Expect a cold shader cache on the first launch. Puffin retains the newer promoted bindings and checks the portable and wide replacement packs against their sidecars. Leave the previous installation’s cache and Wine prefix in place.

To repeat a test from an existing VODKA snapshot, point the runner at its parent for that invocation. Replace `NAME` with the existing snapshot directory name. The launcher also accepts `--reference-save NAME`. The runner only reads the selected snapshot, and discards its temporary copy when the session ends. Ordinary play uses Puffin’s separate saves.

```sh
PUFFIN_REFERENCE_ROOT="$HOME/Library/Application Support/VODKA-Mac/local/backups" \
  ./start-macos.sh play --reference-save NAME
```

## Build and check

Start in the checkout root with Xcode command line tools and Rosetta available. The initial target is macOS 27 on Apple silicon with hardware ray tracing. Plan for several GB of free disk space for build tools and separate runtime caches.

```sh
./start-macos.sh native
./start-macos.sh setup
./start-macos.sh check
./start-macos.sh probe
./start-macos.sh build
./start-macos.sh test
./start-macos.sh smoke
```

- `native` runs a Metal copy and readback without Wine. `setup` downloads checksum-pinned tools into `~/Library/Caches/puffin-dev` and does not change the shell profile. It uses [Rust](https://rustup.rs), [LLVM-MinGW](https://github.com/mstorsjo/llvm-mingw/releases/tag/20261202), [MetalSharp Wine 15.0 x86-64](https://github.com/metalsharp/MetalSharp-Wine/releases/tag/v15.0) with its GPTK 4 beta 4 runtime and [x64 FXC](https://github.com/mozilla/fxc2/tree/807d26f4e4e9e9d0d0d6c1e05493b28eafb20e91/dll). See [setup.py](../tools/macos/setup.py) for the hashes. Run setup again if macOS clears the tool cache.
- `check` verifies the local prerequisites. `probe` checks CPU features, 4 KiB write tracking, D3D12 capabilities, fence completion and readback. `D3DM_MTL4=1 ./start-macos.sh probe` tests the newer Metal path independently.
- `build` uses three Cargo workers, the macdev profile and the Windows gnullvm target. It compiles both layouts of the replacement shaders with the D3DMetal DXC library. Run it after changing the code. The CLI, shader packs, lighting probe and synthetic fixture stay in `target/`.
- `test` runs selected Rust tests inside Wine. `smoke` executes a synthetic title through a separate loader harness. The fixture exercises protected stores, console instructions and thread creation. Production title hooks remain mandatory in the CLI.
- `python3 -B tools/macos/test_runner.py` checks path handling, supported file selection, offline behavior and write protection with synthetic files. For the native Rust tests use `bash -c 'source tools/macos/toolchain.sh && cargo test --locked -p larp-core -p larp-pipeline -p larp-shader --lib'`.

## Mac launcher

After building the runtime, close the game and build the optional launcher. The frontend was tested with Node.js 24 and pnpm 11. The build uses the Rust toolchain from `setup` and Xcode command line tools.

```sh
./start-macos.sh build-launcher
./start-macos.sh launcher
```

You can also double-click [Start Puffin.command](../Start%20Puffin.command) or open `target/macos/Puffin.app`. Keep the app in this checkout. It is a locally signed arm64 development build that embeds its interface and calls the existing runner. Rebuild it after changing launcher code. Without the app, the Finder shortcut still starts `play` directly.

**Game folder** checks for one supported title under the sibling `../Games` directory. If detection fails, choose the directory containing the executable or its parent. The launcher verifies the game build and runtime before enabling Play. If either lives on an external drive, macOS may ask for removable-volume access on first launch or after a local rebuild. Verification waits for your response. **Close game** requests a normal window close. Wait for shutdown before starting another session.

| Control | Mac behavior |
| --- | --- |
| Resolution and upscaling | 1280×720 supports native rendering, the game's temporal upscaling (TAAU) and MetalFX from 848×480. At 1920×1080, choose TAAU or MetalFX from 1280×720. Other outputs use TAAU at about two-thirds of each dimension. |
| Frame generation | Select MetalFX at 720p or 1080p, then **MetalFX 2×** to interpolate one frame between rendered frames. This selects Metal 4. The cap controls rendered FPS. Switching to Metal 3, TAAU, Native or an unsupported resolution turns generation off. |
| Metal mode | Metal 3 is the default. Metal 4 uses a separate cache. Allow several minutes for the first launch in each mode. |
| Window and frame rate | Windowed or borderless. The cap requests 20, 30, 40 or 60 FPS. The default is windowed native 720p at 30 FPS. |
| Graphics | Use full texture detail or drop one or two levels. Toggle SDR speckle reduction, motion blur, experimental depth of field and the performance overlay (F9). |
| Shader cache | Translate shaders or prepare predicted pipelines and experimental blend variants. Pipeline actions require local gameplay history. |

MetalFX is experimental and opt-in. The launcher checks the native device and the bundled Wine bridge. Interpolation requires macOS 26 or later and compatible hardware. A higher presentation rate can coexist with slower game frames, higher latency and visible artifacts. Keep frame generation off for troubleshooting. Native 720p and temporal 1080p have reached gameplay on the test Mac. Other output sizes are unverified in gameplay. Larger outputs can exhaust unified memory. See the [MetalFX and graphics experiments](macos-metalfx.md) for timings, limitations and the command-line backend comparison.

Changes save automatically in `~/Library/Application Support/Puffin-Mac/local/launcher.json` and apply on the next launch. **Reset graphics** preserves the game folder. To run the launcher with a fixed save, use `./start-macos.sh launcher --reference-save NAME`. This reads your starting launcher settings, discards any changes when the app quits and uses the temporary game profile described below.

Plain `play` keeps its own defaults and ignores `launcher.json`. For a one-off override, `play`, `prepare` and `prepare-pipelines` accept the same graphics options. If specifying a game path, put it immediately after the command name.

```sh
./start-macos.sh play --resolution 1920x1080 --scaling-mode 2/3 --display-mode windowed \
  --frame-rate 40 --texture-detail 1 --motion-blur on --depth-of-field off --despeckle 1 --perf-overlay 1
./start-macos.sh play --upscaler metalfx --metal-mode 3
./start-macos.sh play --upscaler metalfx --frame-generation 2x
```

Run the launcher checks from the checkout root with the game closed.

```sh
(cd tools/macos && /usr/bin/python3 -B -m unittest test_runner test_launcher_close)
(cd launcher && pnpm test)
bash -c 'source tools/macos/toolchain.sh && unset TARGET && cd launcher/src-tauri && CARGO_PROFILE_DEV_DEBUG=0 cargo test --locked'
```

## Private testing

The following commands read a game. Each accepts a path to the executable, game folder or parent directory. Without a path the runner looks for exactly one title under the sibling `../Games` directory. It accepts only the SHA-256 of the supported 1.0.2.1 executable.

```sh
./start-macos.sh inspect
./start-macos.sh bind
./start-macos.sh prepare
./start-macos.sh play
```

`inspect` reads executable metadata. `bind` loads prepared copies and resolves imports without invoking the title entry point. Optional `prepare` translates shaders with three workers. Only `play` starts the game and can write progress to the local profile. The initial settings are Series S, windowed 1280×720 output, a 30 FPS cap, up to four loading pipeline workers and two in gameplay. Mods, external upscalers and frame generation are disabled. Actual frame rates depend on the scene.

On the local player picker, use Enter for the default A button mapping. For repeated local tests, `LARP_MACOS_QUICK_START=1 ./start-macos.sh play` confirms Player A once if the opening icon sequence matches. Manual input, another prompt or a timeout cancels it. It cannot advance later prompts.

The runner prevents concurrent launches in the same profile. Each play session writes a private log under `~/Library/Application Support/Puffin-Mac/local/logs`. A nonzero exit prints a short summary of recognized exceptions and Metal errors. The counts reflect log lines, including retries. Close the game window before starting another session.

For repeatable driving tests, use `LARP_MACOS_QUICK_START=1 ./start-macos.sh play --reference-save NAME`. Replace `NAME` with the name of one snapshot under `~/Library/Application Support/Puffin-Mac/local/backups` containing `saves/`, `storage/` and `settings.ini`. Each run starts in a temporary copy. **The runner discards test progress on exit.** Ordinary `play` continues to use the regular saves. Both modes share accumulated shader history, so record cache state, route and traffic when comparing drives.

The runner starts Wine under a macOS sandbox profile blocking outbound TCP and UDP and denying writes to the source and selected game directories. Keep game files, logs and derived caches private. Never publish the local profile. Saves are in `~/Library/Application Support/Puffin-Mac/local/data`. The sibling `cache` directory holds prepared images and shaders. Synthetic runs use a different prefix and the `tests` directory. Use an absolute `PUFFIN_HOME` outside the checkout and game directory for a separate profile. Back up saves before changing profiles.

For the supported title, the active save directory is `~/Library/Application Support/Puffin-Mac/local/data/7952987A/saves`. A VODKA export named `saves` goes at that level with the player directory directly inside it. Close the game first, back up the current directory and keep the exported containers together. The title can create new container versions as soon as it loads.

## Image quality and frame pacing

See the [M6 memory investigation](macos-memory.md) for the fixed-save results, profiling commands and individual comparison switches. The Mac launcher now stages lazy gameplay as `puffin-lazy.exe` so D3DMetal can keep a smaller cache separate from full precaching. **The first launch can spend several minutes compiling.** Use `PUFFIN_LAZY_CACHE=0` to share the full precaching namespace of `puffin.exe`. Close either executable before starting another session.

- The default `LARP_SCALING_MODE=1/1` requests full resolution. The built-in temporal renderer also has its own fixed two-thirds ratio. For native 720p the loader checks the image hash and the complete instruction before changing that ratio in memory. This leaves the original executable untouched. Full size costs up to 2.25 times the pixels in passes that previously ran at two-thirds on each axis. To compare with the lower resolution, run `LARP_SCALING_MODE=2/3 ./start-macos.sh play`. Motion blur and experimental depth of field default to off. Set `LARP_MOTION_BLUR=on` or `LARP_DEPTH_OF_FIELD=on` to restore either.
- The Mac renderer tries a 2,097,152-entry descriptor heap before translating shaders. It uses the wide shader pack only when the GPU accepts the heap and the pack's keys and sidecars match the portable set. If either check fails the log records the fallback to 1,000,000 entries. Out-of-range texture slots can then read as empty. The shader translator also fixes mip queries for writable textures and uses hardware perspective interpolation for a checked subset of pixel shaders.
- Every `play` launch checks packed lighting in a separate process with the selected Metal mode. Only a complete pass enables writing R32_UINT and reading RGB9E5 from the same committed texture for the tested shapes. An incomplete check, timeout or failed creation keeps the usual copy path. To compare exposure, reflections or flicker with that path, run `LARP_MACOS_LIGHTING_VIEWS=0 ./start-macos.sh play`.
- On Mac, the graphics heap and shared memory windows reserve two 64 KiB lines before their data. This gives 12-byte typed views near the start of the buffer an aligned view of the same bytes. The renderer also orders the exposure histogram clear before accumulation on the GPU.
- A Mac-only SDR shader targets small dark dots on evenly lit surfaces before the separate HUD plane is drawn. It checks opposite pairs of pixels two steps away in four directions. Dark pixels on both sides suggest a line, while one neighbor can be another dot. This can soften small, low-contrast details anywhere in the scene. It leaves high-contrast spots alone. Single-plane output, HDR, diagnostic builds and frame readbacks bypass it. If the pipeline cannot be created, presentation falls back to a copy. Compare with `LARP_MACOS_DESPECKLE=0 ./start-macos.sh play`.
- Mac input polling keeps Wine cursor calls outside the input state lock. Unchanged, successful mouse confinement requests are refreshed every 250 ms. Input continues to be polled at the usual rate. Bounds changes, refocusing and failed requests trigger an immediate retry. When raw input owns camera movement, Wine no longer forwards duplicate cursor coordinates to the title. Menus, maps and binding controls keep their normal input.
- For 16 GiB unified memory the launcher requests a 7,168 MiB graphics budget and a 2,304 MiB target for streaming category budgets. Both are soft limits. The full pool remains available to required loads. The launcher uses 64 MiB graphics heap blocks, retains up to 32 MiB of returned streaming pages and limits cached mip textures to 64 MiB. Distant textures may stream later. System swap includes other apps and can stay in use after pressure falls.
- Texture compaction runs on a separate worker. The submission thread still validates and publishes each move. Idle upload buffers are released outside the upload locks.

The 7,168 MiB graphics budget has a lower working target of 6,944 MiB. When use is above target, the Mac build still reduces distant texture detail after eight consecutive frames. It waits up to 48 consecutive frames before also reducing medium-distance detail while at least 160 MiB remains, the streaming pool is below 90% and allocations are succeeding. If any of those conditions stops holding, the usual eight-frame threshold applies immediately, counting frames already spent above target. The closest textures keep full detail at both levels. Sustained pressure and allocation failures can still reduce quality.

If memory pressure persists, `LARP_TEXTURE_DETAIL=1 ./start-macos.sh play` requests one level less detail for streamed textures, including nearby surfaces. The default preserves full detail. To isolate lighting problems caused by texture sharing, try `LARP_ALIAS_SHARE=0 ./start-macos.sh play` separately. This can increase memory use during gameplay.

The Mac launcher now requests direct uploads to the mapped graphics heap. Writes to busy ranges and unsupported heaps still use queued copies. Use `LARP_HEAP_DIRECT=0 ./start-macos.sh play` to compare with queued copies on the same route. Direct buffer-object uploads remain off. See the [implementation plan](apple-silicon.md) for the memory and performance criteria.

## Open-world scheduling

Wine reports 12 equivalent processors on the test Mac. The launcher reads the native CPU classes with `sysctl` before starting Wine. On the 16 GiB M6 it finds two Super, four Performance and six Efficiency cores. The profile uses six graphics command translators, four DirectStorage workers and up to four pipeline compilers while loading or two in play. Five title recording threads remain available. macOS chooses which core runs each thread. Unrecognized CPU layouts keep the previous defaults. Set `LARP_THIN_THREADS`, `LARP_DSTORAGE_WORKERS`, `LARP_PIPELINE_WORKERS` or `LARP_IN_WORLD_PIPELINE_WORKERS` to override a worker count.

The launcher gives earlier priority to unfinished command lists blocking submission. Set `LARP_THIN_EARLY_PRIORITY=0` to compare scheduling. The title controls draw distance, traffic and crowds. A test at 90% draw distance coincided with nearby traffic disappearing, so the launcher leaves the original distance alone.

The Mac launcher requests up to 320 additional graphics pipelines during startup. The cache reader indexes pixel shader names before resolving the selected bytecode and queues known draws first. It ranks real title creations using past use of the vertex or mesh shader, its pixel shader, their pairing, entry point names and graphics state. One in ten slots is reserved for masks used for fading geometry. Only actual requests during replay update draw history. A fresh profile needs gameplay before predictions are possible. Set `LARP_MACOS_PRELOAD_RANK=0` for the earlier entry-point and state ranking with a one-in-five mask allowance.

Optional work runs in batches of 16 on the loading screen. It needs at least 4 GiB of reported physical and commit headroom. No new batch starts after 25 seconds from the first optional batch and any in-flight batch finishes before gameplay. This does not limit time spent on required compilation. `LARP_MACOS_PRELOAD_EXTRA=0 ./start-macos.sh play` keeps known draw replay alone. The maximum is 512. Search the private log for `Mac preload` to check how many were ready and how many were actually used.

The recorder can start compilation at the first draw on a deferred list. A second path starts a limited number of new graphics pipelines created after the bulk loading phase. Set `LARP_MACOS_PSO_HINTS=0` and `LARP_MACOS_PSO_LATE=0` to disable these independently. Normal replay still waits for required pipelines.

With the game closed, `./start-macos.sh prepare-pipelines` builds up to 2,048 predicted graphics pipelines using local history. This optional command warms the driver and translation caches without starting the game. Set `--limit N` for 1 to 8,192 candidates. A separate experimental pass, `./start-macos.sh prepare-pipelines --dual-source`, warms compatible single-target blend variants observed across related shader pairs. Neither command updates draw history. Use the same Metal mode and executable cache settings for play. See [pipeline measurements and fixed-history tests](macos-pipelines.md) for the limits of driver reuse, timing tools and reproduction steps.

## Loading the first scene

The initial VODKA test reached the first scene's streaming phase, then exited with a read from address `0x1e8`. The thread was recording ray-tracing builds. The same session also logged Metal compiler interruptions and 571 mesh size errors. The dump does not establish which failure caused the exit.

- On D3DMetal, each ray-tracing acceleration structure now gets its own result buffer. This avoids ambiguous sizes when many structures share one resource. Dedicated allocations can use more unified memory. Updates and copies also guard against stale sizes and late descriptor updates.
- The mesh translator accounts for Metal's alignment rules. When a mesh still exceeds 32 KiB, it tries to remove outputs that its paired pixel shader does not use, checking resource bindings. If the result still exceeds the limit, Puffin logs a warning and skips that pipeline. Missing geometry remains possible.
- Lazy compilation prioritizes compute and previously drawn pipelines. The launcher replays used pipelines during loading, which can lengthen startup. For a comparison without replay use `LARP_LAZY_DRAWN_REPLAY=0 ./start-macos.sh play`. Unseen shaders can still stall on first use. Extra compiler workers park between loading batches. The Mac launcher uses the title's five recording threads.

For a diagnostic comparison only, `LARP_RT=off ./start-macos.sh play` disables scene ray tracing. Expect missing lighting or reflections. Restart normally to restore hardware ray tracing.

## Puffin migration checks

On 14 December 2026 the 0.7.3 port was tested on an Apple M6 with 16 GB of unified memory. The signed ARM64 launcher detected the local title, switched to Metal 4 when MetalFX 2× was selected and recognized the new pipeline history. The runtime resolved all imports for the executable and four DLLs. The two shader layouts each loaded 95 active replacements with no refusals. Eight of eight ranked pipelines prepared successfully offline between the initial launch and first drive.

Both Metal modes passed the D3D12 probe. The synthetic title, MetalFX motion checks and draw readbacks passed. Native core, pipeline and shader tests passed 338 cases and the selected Wine suites passed 604, with seven and nine ignored respectively. The launcher passed 164 JavaScript and 22 native tests. The runner passed 48 Python tests. Windows and Linux execution and the Windows release DXC byte comparison were outside this Mac run.

The source fingerprints in the [cache checks](../crates/larp-gpu/tests/v072_cache_compat.rs) cover Puffin’s Metal translation settings, mesh linkage, backend-specific cache directories and shader build. The four source and disk-format checks passed. The Windows shader package checks retain the upstream hashes. Existing PC users should expect shader retranslation on this upgrade.

### Fixed-save smoke test

The local drive used Metal 4, a 30 FPS cap, 1280×720 output, MetalFX from 848×480 and 2× frame generation. The first launch reached the on-foot input layout after 466 seconds. A roughly 45-second pause at scene entry consumed the vehicle-entry inputs. That attempt was excluded. The next two runs reached the on-foot layout in 58 and 59 seconds. The original snapshot’s contents matched before and after testing.

| First 30 seconds from driver input | First completed drive | Repeat |
| --- | ---: | ---: |
| Startup shader hits / misses | 3,956 / 273 | 4,534 / 73 |
| Rendered frames per second | 10.01 | 18.92 |
| Real + generated presentations per second | 19.73 | 37.80 |
| Rendered intervals over 100 ms | 54 | 7 |
| Of those, intervals with over 10 ms waiting on pipelines | 48 | 3 |
| Mean process footprint (MiB) | 13,901 | 13,627 |
| System swap growth since launch (MiB) | 1,346 | 1,079 |
| Camera displacement (game units) | 80.7 | 35.4 |

Both runs recorded generated presentations without reported MetalFX evaluation or presentation errors. Neither reached the streaming speed threshold. The repeat spent much longer nearly stationary. These results verify that the port runs and that cache history accumulates. They do not establish a performance improvement or resolve high-speed stutter. For a performance comparison, collect several runs with similar speed and displacement, and separate first-use stalls from repeat visits.

## Earlier VODKA measurements

The following runs used the original VODKA 0.7.1 Mac development tree. They document how the preview was tuned. Performance can differ on Puffin because the shader translator, streaming code and pipeline cache have changed.

On the 16 GiB M6 with macOS 27.0.1, both Metal modes passed the synthetic D3D12 device and copy probes. Both layouts of all 109 replacement shader sources produced DXIL with matching sidecars. The default Metal mode passed 2,176 lighting samples across 2D, render target, mip, volume and cube textures. A synthetic compute shader read all three components of four misaligned 12-byte elements, including the two offsets that had logged empty views. An SDR draw and readback verified that a faint 2×2 dip was reduced while a dark square, a fine line and the alpha channel were unchanged. The stand-in passed the nine-page write test and the instruction and thread checks. Native core and shader tests passed 287 cases with seven ignored. The selected Wine suites passed 397 cases with seven ignored.

The live mapping stress test lost a counter update when joining adjacent mapped views was forced on. The launcher keeps `LARP_VIEW_JOIN=0`. Three consecutive runs passed with this policy. Do not generalize the observed memory usage or frame cadence at startup to gameplay.

Build 1.0.2.1 bound all imports for the executable and four DLLs. A local Series S retest at 1280×720 with hardware ray tracing reached the opening scene. The render-phase queue drained in 558 seconds with lazy compilation, compared with 1,596 seconds in the first test. Both runs retained 2,682 compute pipelines. The retest predates the change to retain extra workers across the two batches. Cache state and several graphics changes also differed.

Starting at the transition, VODKA recorded 8,466 frames over 364.71 seconds (23.2 FPS). This includes a 10.2-second gap between presents at the start. System swap use rose from about 1.3 GiB before loading to 5.6 GiB by the end of that interval. The mesh linker reduced one pipeline from 34,816 bytes to 32,768. No compiler interruption, mesh size error or exception appeared in that sample. Three early ray-tracing dispatches were skipped because their structures had not yet been built.

The opening-scene figures above predate the graphics and memory changes. That run requested 1,245,184 title slots and warned about null reads past slot 606,782. The updated launcher selected the wide heap and matching shaders, leaving room for 1,703,934 title slots. The queue drained in 505 seconds, retaining 2,682 compute and 1,936 preloaded graphics pipelines. All fourteen Python runner checks passed.

### Gameplay after the graphics changes

Each local sample spans 24 consecutive frame reports after loading. The camera, movement, cache state and background apps differed. These figures cannot isolate the contribution of any single change.

| Session | Frames | Seconds | Average FPS | Intervals over 100 ms | Longest interval | Reported graphics memory |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Before the wide heap | 1,942 | 124.84 | 15.56 | 108 | 460 ms | 8,146–8,214 MiB |
| Wide heap, native 720p | 2,721 | 123.45 | 22.04 | 29 | 605 ms | 7,298–7,324 MiB |
| Direct heap uploads and streaming changes, filter off | 3,033 | 122.39 | 24.78 | 1 | 198 ms | 7,279–7,313 MiB |
| Same profile, first SDR filter | 3,049 | 122.15 | 24.96 | 9 | 481 ms | 7,200–7,282 MiB |

FPS uses the total frames divided by the sum of the reported intervals between presents. The stall count uses individual hitch records in the same interval. Graphics memory is sampled separately by DXGI. The wide-heap session exceeded the soft graphics budget and macOS reported elevated pressure with about 5.8 GiB of system swap in use. A first-use pipeline wait contributed to a 466 ms stall. The longest stall had no logged pipeline wait.

In a scene change with missing scenery, the logs showed first-use pipeline waits during a 902 ms frame and no recorded streaming allocation refusals. This does not establish why the scenery was missing. Raising the streaming target to 2,688 MiB produced a slower loading sample, so the profile returned to 2,304 MiB. In the first SDR filter run, the transition still reached 8,050 MiB of reported graphics memory. That 78-second interval averaged 17.95 FPS and included a 1.30-second pause. An early ray-tracing dispatch was skipped while its scene data was unavailable.

The first filter left visible dots in motion. The revised filter passed a synthetic GPU readback that includes a second spot two pixels from the first. The timing table above predates that revision.

The saved scene reloaded and the tester reported a clearer picture and smoother movement. The lighting probe checks texture values on the GPU. Intermittent color and lighting issues, controller support and long-session stability still need separate verification.

### Open-world test

With the revised filter enabled, the first 24 full frame reports after the camera unlocked included on-foot play and driving. The game presented 1,968 frames over 128.05 seconds (15.37 FPS). Of 95 intervals over 100 ms, 46 included more than 10 ms of pipeline waits. The longest frame took 1.02 seconds. The cache recorded additional graphics pipelines during play. A repeat on the same route is needed to measure the benefit of replaying them.

Graphics memory samples ranged from 6,852 to 7,170 MiB in this interval. No streaming allocation refusals were recorded. The renderer lowered distant texture detail under pressure. System swap was about 5 GiB. This heavier scene cannot be used to infer the filter's cost from the opening-scene measurements.

### Driving samples

Each row covers the first 12 complete frame reports after the game switched to driving controls. Average FPS is the total frames divided by measured time. The last column counts slow frames that also had more than 10 ms of pipeline waits. Waits measured on different threads can overlap.

Run `python3 -B tools/macos/driving.py FIRST_LOG SECOND_LOG` with the paths printed by the launcher. The report skips the partial interval when entering the vehicle and stops at the first camera lock or exit from the driver's seat. Compare complete 12/12 samples. Driving controls can stay active while stopped.

| Profile | Seconds | Frames | Average FPS | Longest frame | Frames over 100 ms | With pipeline waits |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original open-world profile | 64.02 | 945 | 14.76 | 1,019 ms | 46 | 20 |
| Revised scheduling, 90% draw distance, known draws only | 62.19 | 1,218 | 19.59 | 511 ms | 16 | 10 |
| Revised scheduling, 90% draw distance, 80 extra pipelines | 61.96 | 1,086 | 17.53 | 569 ms | 22 | 1 |
| Original distance, three storage workers, 128 extra pipelines | 62.15 | 1,178 | 18.95 | 566 ms | 28 | 1 |
| Fixed save, original distance, four storage workers, 160 extra pipelines | 62.13 | 1,152 | 18.54 | 384 ms | 20 | 1 |
| Same save, longer wait for medium-distance reductions, 128 extra pipelines | 61.59 | 1,195 | 19.40 | 349 ms | 15 | 1 |

The routes and accumulated draw histories differed. The second run had fewer draw calls per frame and more previously seen pipelines. It skipped an experimental late preload with only 3,164 MiB of headroom. The third run started optional work earlier and prepared 80 predictions. None was used during that driving sample. Nearby traffic disappeared during testing, so both reduced-distance configurations were retired.

In the fourth run, restoring the original draw distance did not resolve texture loss followed by missing traffic. The first predicted pipeline was used five seconds after the sample ended. Streamed data fell from 2,553 MiB to 1,981 MiB between consecutive summaries without recorded allocation refusals. The next test restored the original four storage workers and used a fixed starting save.

The fifth run used two predicted pipelines during the sample. Traffic appeared more stable, but textures were blurry at speed. Medium-distance detail dropped during a 900-frame window with 41 samples over target, at least 200 MiB of graphics headroom and zero streaming allocation refusals. This run predates the longer wait for medium-distance detail reductions.

In the last run, graphics headroom fell to 150 MiB when medium-distance detail dropped, before entering the vehicle. The new rule allows a fast reduction at that point. None of the 128 predictions saw a first draw in the measured minute. The peak process footprint reported by macOS through this sample was 15.96 GiB. This includes memory that can be compressed or swapped. The graphics budget does not bound the whole process. Neither the figures nor the differing routes establish which changes improved frame times.

## Credits

The host detection, Rosetta handling, live view policy, graphics workarounds, mesh linker, compiler scheduling, optional player confirmation, shader hash, DXC driver, probes and stand-in are adapted from [mathiash98/vodka-macos f1fa732](https://github.com/mathiash98/vodka-macos/tree/f1fa7320407f250989d63d36d77d629b52c0f0cf) under GPL-3.0, including contributions from [larp-macos](https://github.com/zzoko/larp-macos/tree/c97f36cc) and VIctory-macOS. See the source headers and [license](../LICENSE). Third-party runtime binaries are obtained locally and remain separate from this tree.
