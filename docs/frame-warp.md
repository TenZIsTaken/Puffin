# Reflex 2 Frame Warp in Puffin

**Optimized on Windows · Experimental · Off by default**

Frame Warp adjusts the 3D view just before display using newer camera, mouse or controller input. It can make turns feel more responsive. It adds GPU work and does not advance the game simulation or create more rendered frames. **NVIDIA Reflex** controls frame scheduling separately.

## Set it up

1. With the game closed, open **Play → Engine build → Optimized**. If the option is unavailable, check that `puffin-optimized.exe` is beside `puffin.exe`.
2. On an NVIDIA RTX GPU, open **Settings → Upscaling & Frame Gen**. Enable an upscaler. Start with **Frame generation** off so you can check Frame Warp alone.
3. Turn **Reflex 2 Frame Warp** on. Leave **Frame Warp reach** at its default of **1.9°**. The menu offers 1.0° to 4.0°. Higher values can smear edges. Puffin reduces the actual turn in third person, in vehicles, while zoomed in and at low frame rates.
4. Under **System → Runtimes**, select **Install** for **NVIDIA Reflex 2 Frame Warp 310.7**. Choose **Verify all runtimes** and check that the package reads **Verified**. Use **Repair** if its checksum differs.
5. Launch the game. Cycle **F9** to the expanded panel, close any menus and turn the camera. Look for **Reflex 2** with **input age** and **warp gpu**. You can change the switch and reach live under **F10 → Picture**. Launcher edits apply at the next launch.

The launcher checks the optional [VODKA runtime package](https://github.com/skuza-oss/vodka-runtimes/releases/tag/latewarp-310.7) against a pinned SHA-256 digest. It installs `dlss-latewarp\nvngx_latewarp.dll` under the folder containing both executables. Keep this copy in its own folder so Original's runtime search stays unchanged. Restart the game after installing or replacing the DLL. Discovery is cached for the process.

**To roll back**, turn **Reflex 2 Frame Warp** off in F10 or in the launcher. To return to the previous engine, close the game and select **Play → Engine build → Original**. The builds share saves and use separate caches. You can leave the optional runtime installed.

## What the overlay means

| Expanded F9 panel | What to check |
| --- | --- |
| `Reflex 2 ready` | Waiting for a usable camera turn. Try a steady pan in gameplay. |
| `calibrating mouse` | Puffin is learning the mouse scale. Move the camera normally after a camera cut, menu or view change. |
| `Reflex 2` with timings | The warp ran. **input age** reports the input sample's age. **warp gpu** covers the warp and any padding, excluding the later distortion field. Neither measures input-to-display latency. |
| `off: no UI plane` | The image may already include the HUD. Puffin skips the warp to keep the minimap, text and crosshair steady. |
| `off: stretched` | The picture is being stretched to fit the window. Match the output and window sizes. |
| `no latewarp DLL` | Check the runtime folder, verify the package and relaunch. |
| `NGX failed` | See the log for the failed NVIDIA NGX operation. A failure can persist for the session. Restart after correcting the cause. |
| `FG unsupported` | Turn off FSR or XeSS frame generation. Either brand can still be used for upscaling. |
| `off with FG (env)` | An environment override disabled the combination with DLSS Frame Generation. |
| `field refused` | The distortion field was unavailable or rejected. Resize the window or restart to retry, or disable frame generation. |

Puffin keeps the scene and UI separate even at 3840×2160. If the game supplies only one image, both the direct and DLSS Frame Generation paths skip Frame Warp for that frame. A failed warp evaluation leaves the image unwarped. Mirrored edges can briefly duplicate nearby objects during fast turns.

## Frame generation

Frame Warp uses NVIDIA NGX directly. No Streamline Latewarp bridge is needed. When Streamline is running, which it is whenever its runtime is installed and supported, Puffin gives it the folder that holds `nvngx_latewarp.dll` as an extra plugin folder. NGX keeps the folders of whichever component starts it first, and that is Streamline. If you also want frame generation, use **DLSS** on compatible hardware with the Streamline runtime. **Auto** is suitable when it resolves to DLSS. The combination is experimental. [NVIDIA's Reflex 2 guide for THE FINALS](https://www.nvidia.com/en-us/geforce/news/reflex-2-the-finals-pc-latency-optimization-guide/) lists DLSS Frame Generation as incompatible in that game.

Puffin's DLSS-G path supplies a [bidirectional distortion field](https://github.com/NVIDIA-RTX/Streamline/blob/v2.14.16/docs/ProgrammingGuideDLSS_G.md#54-bidirectional-distortion-field-buffer-generation-code-sample) to map a rotated scene to its original depth and motion vectors. If Streamline rejects the tags, Puffin skips generation for that frame. If you see ghosting, HUD movement or flicker, first check the same turn with frame generation off.

## Manual setup and tuning

With the game closed, edit the existing `[picture]` section of `settings.ini` if you prefer file settings. Optimized uses its own switch. Leave Original's legacy `frame_warp` key unchanged.

```ini
[picture]
puffin_frame_warp = on
frame_warp_reach = 1.9
```

For a manual install from the source tree, replace the example destination with the directory containing both executables.

```powershell
.\scripts\get-runtimes.ps1 -Destination 'C:\Games\Puffin' -Components DLSSLATEWARP
```

For custom layouts, set `LARP_LATEWARP_PATH` to the directory containing the DLL. Puffin checks that directory, `LARP_DLSS_PATH` and `LARP_STREAMLINE_DIR` before searching beside the executable, then its `dlss-latewarp`, `dlss` and `streamline` subfolders, followed by NVIDIA's NGX latewarp model cache. The Windows launcher selects the DLSS and Streamline directories itself. A DLL in an earlier directory can take precedence over the package the launcher verified.

Set optional overrides before opening the launcher. Both builds inherit `LARP_FRAME_WARP_MAX_DEG` and `LARP_HDR_PAPER_WHITE`. A valid value takes precedence over the corresponding Optimized reach or HDR HUD brightness control. Remove the override and restart the launcher and game to use your saved value. The Frame Warp switch itself is settings-only.

| Variable | Default | Effect |
| --- | --- | --- |
| `LARP_FRAME_WARP_MAX_DEG` | 1.9° | Overrides the reach setting. Clamped to 0.5–15°. |
| `LARP_FRAME_WARP_ORBIT` | 0 | Scales third-person camera translation from 0 to 1. Zero rotates around the eye. |
| `LARP_FRAME_WARP_PITCH` | 0 | Scales predicted vertical stick movement from 0 to 1. Mouse and measured camera pitch remain intact. |
| `LARP_FRAME_WARP_EDGE_PAD` | 96 | Mirrored output pixels per edge. Rounded down to multiples of 8, capped at 256. Zero disables padding. |
| `LARP_FRAME_WARP_WITH_FG` | 1 | Set to 0 to pause Frame Warp while DLSS-G runs. |
| `LARP_FRAME_WARP_FG_FIELD` | 1 | Sends the rotation-only distortion field with DLSS-G. Zero tries warping without the field. |
| `LARP_FRAME_WARP_INPUT_DELAY_MS` | 0 | Samples older mouse input for testing, up to 50 ms. |
| `LARP_FRAME_WARP_TRACE` | unset | Set to 1 to log camera predictions. Leave unset for timing runs. |

## Verification

Compare the same turns with Frame Warp off and on in Optimized, keeping the resolution, upscaler, device and graphics settings fixed. Try slow pans, reversals, abrupt stops and vehicle turns. Check the minimap, text, outlines and screen edges. Check recovery after a camera cut, resize and Alt-Tab. Test DLSS-G separately. Use an independent input-to-display measurement for latency claims.

From a development checkout with dependencies cached, run the focused checks below. The second command requires an NVIDIA D3D12 adapter. It checks field rotation and stale offsets on a stationary frame independently of the game. It does not exercise the installed NGX runtime or establish gameplay latency.

```powershell
cargo test --locked --offline -p larp-gpu --lib -- framewarp:: dlssfg::tests streamline::tests overlay::perf::sampler::tests pipeline::manifest::tests
cargo test --locked --offline -p larp-gpu --lib framewarp::field::tests::gpu_rotation_and_identity_match_reference -- --ignored --nocapture --test-threads=1
```

## Credits

Puffin adapts [VODKA v0.7.6](https://github.com/skuza-oss/VODKA/tree/v0.7.6) and [lixonik's 4K HUD fix](https://github.com/skuza-oss/VODKA/pull/2808). VODKA's implementation uses its own rotation field, mirrored resource management and fallback handling. The mouse calibration and trust checks come from [chasmlol/reflex2-framewarp-reshade](https://github.com/chasmlol/reflex2-framewarp-reshade). Camera tuning, mirrored margins, prediction, smoothing and enabled-mode defaults draw on tomk134's [fw4 patch](https://github.com/tomk134/vodka-fw/tree/02792df2492a711c77b4903384f251dcb30741f6) and [Build 21](https://github.com/tomk134/vodka-fw/blob/0ede3b2/patches/vodka-v0.7.3-framewarp.patch), both GPL-3.0-or-later.
