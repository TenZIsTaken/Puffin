# Ordered reconstruction pass recorder

[passes.hpp](passes.hpp) records a single frame from the [synthetic sequence](../sequence.hpp) on an externally owned direct command list. It requires successful evaluation by the caller's real RR feature. It does not create NGX features, submit command lists, change driver settings or emulate RR output.

The caller validates the complete clip, pins both compiled programs and supplies the exact frame parameters to NGX. A fresh feature or a proven reset boundary and the order of evaluations are external obligations. Use a separate recorder per arm with no concurrent reuse. Do not reset the command list between the recording calls. Keep all resources and the feature alive until queue completion, including on errors.

```cpp
rrseq::Passes passes(device, guide_bytecode, sharpen_bytecode);
// For each validated frame, on a fresh direct list
passes.prepare(frame);
passes.upload(list);
passes.guide(list);
passes.evaluate(list, [&](const rrseq::Bindings& b) -> bool {
    return evaluate_rr(list, frame, b);  // Caller translates the NGX result to true on success.
});
passes.sharpen(list);
passes.checkpoint(list);
// Caller closes, submits, signals a new value on the same queue and waits.
auto outputs = passes.finish(fence, value);
```

Compile with the x64 Windows SDK, C++20, D3D12 and D3DCompiler. Use the following exact profiles.

| Stage | FXC control | Independent DXC |
| --- | --- | --- |
| Conversion | [build.py](../build.py) control source compiled for cs_5_1 | [guides_ordered.hlsl](../guides_ordered.hlsl) with `-E main -T cs_6_6 -O3 -Ges -WX -DGUIDE_FLAGS=15 -DGUIDE_CAMERA=1 -DGUIDE_LAYOUT=0 -DGUIDE_POLY=0` |
| Sharpen | HDR RCAS direct shader in [sharpen.rs](../../../../crates/larp-gpu/src/sharpen.rs) compiled for cs_5_1 | [rcas.hlsl](../../rcas.hlsl) with `-HV 2021 -T cs_6_6 -E main -O3 -WX -DRCAS_ORDERED=1` |

Use D3DCompile with source name `larp`, entry `main`, both flags zero. The RCAS control defines SHARPEN_HDR=1, SHARPEN_CAS=0 and SHARPEN_RCAS_TILE=0. The [program inspector](programs.hpp) requires homogeneous FXC or DXIL, expected thread dimensions and bindings, the guide embedded root, and a separate RCAS root. Caller-side pinning matters because the four-pixel guide kernel also uses 8×8 threads.

## Boundaries and outputs

* Upload and prefill happen before guide conversion. Seven distinct input textures contain albedo, normal/gloss, specular, half-size hit, HDR, depth and motion. The sRGB view uses typeless backing. The table binds the same texture at t1 and t2. Thirteen persistent descriptors serve both passes. Every output starts with all bytes set to 255, giving binary16 NaNs and an invalid mask.
* The first measured boundary, if used, is immediately before `guide`. Five guides transition from NON_PIXEL_SHADER_RESOURCE to UAV for the 214×120 dispatch, then back. All RR inputs must remain read-only non-pixel SRVs and the distinct RR output must return in UAV state. The evaluator uses packed roughness, the exact converted hit and mask, no separate exposure and the original depth, motion and color. The callback may change compute bindings. It must preserve the input bytes, resource states, list identity and order. D3D12 cannot query the final state of an arbitrary external evaluator.
* Sharpening rebinds every required object, reads the true RR scratch as an SRV and writes a separate UAV at 320×180 groups. The last measured boundary follows its return of scratch to UAV. The seven full-plane readbacks and all CPU checks follow that boundary. Failure or an exception in the callback makes this recorder unusable.
* The returned tight planes are diffuse, specular, normals with roughness, hit, mask, RR and RCAS. The checker rejects nonfinite halves by plane and channel, masks above 217, a single wrong half-distance remap and altered alpha bits between RR and RCAS. No alpha workaround is applied. Compare **every byte of all seven planes** for each frame between the two arms. Keep errors and rejected profiles.

`info()` reports 14 images with 150,197,760 total logical bytes, per-resource allocation requirements and row pitches, separate upload and readback footprints and allocation requirements, and the descriptor count and increment. Allocation requirements exclude NGX, drivers, residency effects and allocator overhead. Both arms here use independent persistent views and identical recording mechanics, so a difference cannot measure the production host's per-frame descriptor preparation. This synthetic comparison alone cannot establish history parity on a captured clip, memory parity or whole-game efficiency.
