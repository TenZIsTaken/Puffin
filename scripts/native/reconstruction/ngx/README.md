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
