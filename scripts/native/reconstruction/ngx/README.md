# Direct two-frame reconstruction on Windows

This offscreen **correctness** workload drives the installed D3D12 NGX runtime with the [four synthetic controls](../SEQUENCE.md). Each arm creates its own feature and maintains it across two ordered submissions. The FXC shaders come from the production Rust source. The independent ordered DXC guide and HDR RCAS programs consume the same bytes. Both arms share the persistent [recorder](../device/README.md) and the actual vendor reconstruction algorithm. They cannot quantify Puffin's host setup cost.

Use x64 MSVC and a Windows SDK with DXC. Supply unmodified `nvsdk_ngx_defs.h` and `nvsdk_ngx_params.h` from [NVIDIA's SDK](https://github.com/NVIDIA/DLSS/tree/9981c6350dc58c0ce21f024fd65e31e851c31689/include) in a private include directory. Keep the headers, driver, models, build products and logs outside the checkout. From the repo root, set paths for the fresh build, header directory, installed NGX driver, private runtime model directory and new log directory.

~~~powershell
python -IB scripts/native/reconstruction/ngx/build.py $build $headers
& "$build/replay.exe" --inspect
& "$build/replay.exe" --device $driver $models $newLogs
~~~

Require successful exit at every step. The build embeds both control sources and both DXIL blobs. Keep build.json and all output from the process. Inspection runs FXC with the original target, source name and flags and verifies both binding contracts. Retain the HDR X4000 diagnostic from the original shader.

The device profile is specific to the test machine. It checks the adapter, local shader and vendor file digests, the module actually loaded by the driver and the quality override log for preset F. The installed override on this machine takes precedence over the application-directory DLL. The executable does not request a different override or change any system settings. Changes to the driver, model, SDK or project require a new audit. This mechanism proves module selection only in this process.

For each run require 56 exact comparisons across the two implementations, including 1712×960 guides and 2560×1440 RR and HDR outputs. Verify sensitivity to prior lighting, equality after reset, deterministic results in separate processes and a clean shutdown. Preserve failures even when the last output digest matches. Do not infer correctness for arbitrary inputs, representativeness of the game, frame cost or speedup. The guide [mathematical diagnostics](../GUIDES.md) remain separate requirements.

## GPU timing after admission

The optional `--time` mode repeats the complete correctness preflight. Use it only after repeated clean `--device` processes. It also requires the shader hashes and all recorded plane hashes of the two admitted controls. Collect the entire combined output and process exit code in a new private location. Verify provenance independently and retain the executable and log digests. For example, given the saved inputs in PowerShell,

~~~powershell
python -IB scripts/native/reconstruction/ngx/verify.py $log --sha256 $logHash --exe "$build/replay.exe" --exe-sha256 $binaryHash --status $exitCode
~~~

The primary experiment uses the second frame of the reference clip with active prior history. Each position starts a fresh feature. Four ABBA, four BAAB and four AAAA rounds each have two frames per position. A uses the production shaders. B uses the ordered DXC implementations. Compare arithmetic means of each arm's two observations within a round, then take the median percent change across the eight non-control rounds. For AAAA compare the middle two against the outer two. Keep the reset frame separate. Aggregate medians of absolute times can disagree with the paired estimator. Preserve all observations, including extreme ones. A paired change within the range of the duplicate-control deviations is inconclusive.

Four timestamps on the direct queue delimit guides, RR and HDR RCAS. The first follows input upload and the last follows the transition to copy sources before the actual readbacks. The RR measurement includes the dependency on the scratch output before sharpening. Pass boundaries describe the ordered workload, not independent hardware counter measurements. Check all seven planes again before admitting each timed observation. This test has idle gaps between submissions and excludes host overhead, upload commands, readbacks, feature creation and game work. No comparisons to whole-frame performance follow.
