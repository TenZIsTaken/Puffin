# Eligibility of the vertex stage in the private grading probe

The [same-list grading diagnostic](../scripts/native/fullscreen/README.md) repeats the original vertex stage twice. A write to a texture, buffer or other shared state during either repeat could alter the real draw. The [replay-only gate](../crates/larp-gpu/src/pipeline/host/grade.rs) permits exactly two reviewed vertex containers for the recorded pair `7affbd5bbaa830f3+7c649c422f6208e4`. It hashes the complete bytes supplied as `desc.VS` to D3D12. Any other variant requires a new audit.

## Original refusal

On 16 December 2026 the private archived-driver tests accepted title pipeline `05cd292cc696fdf441059380fb13e8e6` in both arms but declined the twin. Keep `archived-driver-02` and `archived-driver-grade03` as failed preflights. In both, the vertex [guest store classifier](../crates/larp-gpu/src/pipeline.rs) returned `(true, true, false)` for buffer, address and image stores. The decoded program contained a single `s_swappc_b64`. The classifier treats such indirect control flow as potentially writing memory. [Vertex lowering](../crates/larp-shader/src/emit/lower.rs) receives the fetch results as vertex inputs. No other decoded instruction set any store flag. All three pixel flags were false.

Only the actual host program determines what executes in the extra draws. Keep the conservative guest classification for all ordinary work, barriers and scheduling. The local gate also requires that exact vertex metadata, a vertex translation without a replacement, a replaced pixel stage with all three flags clear, and the existing exact pixel and trial digests. The unmasked, non-fallback, no-UAV, opaque-target, depth, stream-output, root and live recording checks still apply.

## Host code review

The temporary test-only export in grade03 copied the complete D3D12 vertex bytecode of the accepted pipeline. The export was removed before grade04. The private files and disassembly are under `$HOME\PuffinLab\tests\archived-driver-grade03`. The inputs for A used no compiler overrides. B used `LARP_DENSE_USER_DATA=1`, `LARP_INDEXED_SRVS=adaptive`, `LARP_MESH_FINAL_INDICES=1`, `LARP_MESH_SCHEDULE=1` and `LARP_MESH_EARLY_COUNTS=1`. Both used the standard shader pack.

| Host layout | Size | BLAKE3 of complete container |
| --- | ---: | --- |
| A, descriptor table | 3,697 bytes | `b28abf91dd5404cbba4d68ec64b6651fa40c9461fe24e75881e5443d28b6fec1` |
| B, indexed SRV | 3,641 bytes | `539c479722729aef42bb37b67e0e5703ce035c42b3f7cd83c702325d09351670` |

Each DXBC container contained a single DXIL program and no legacy SHDR or SHEX. Each module defined one straight-line `vs_6_6` main. DXC disassembly and an independent enumeration of every instruction yielded the following complete counts.

| Operation | A | B |
| --- | ---: | ---: |
| LoadInput | 2 | 2 |
| CreateHandleFromBinding / CreateHandleFromHeap / AnnotateHandle | 2 / 0 / 2 | 2 / 1 / 3 |
| CBufferLoadLegacy / TextureLoad | 3 / 1 | 5 / 1 |
| extractvalue / bitcast | 12 / 10 | 14 / 10 |
| fmul / FMad / fdiv | 2 / 4 / 1 | 2 / 4 / 1 |
| StoreOutput / return | 9 / 1 | 9 / 1 |

Both variants read two position components, three constant rows from `b128,space1`, and one texel from a Texture2D SRV. A obtains its texture through `t0,space2`. B performs two additional user-buffer reads to obtain the heap index. The only heap handle in B is annotated as a read-only Texture2D and consumed by TextureLoad. Neither module declares a UAV. Neither has an atomic, resource store, memory store, indirect call or additional entry point. StoreOutput writes just four position and five texture-coordinate components for the rasterizer. The PSO gate excludes stream output. This establishes the absence of vertex resource writes for these exact programs. It cannot establish that the inputs are correct or unchanged.

## Reproduction and limits

In the isolated Windows SDK shell, review both disassemblies including all handle uses. DXC SHA-256 was `073a5d88b2643622905677ef463d1ca3d4dcc7ae4a8295431d36377a57e599d8`. Keep program data and disassembly private.

```powershell
$lab = "$HOME\PuffinLab"
$dir = "$lab\tests\archived-driver-grade03"
foreach ($arm in "A","B") {
    $file = "$dir\$arm.vs.dxil"
    & "$lab\venv\Scripts\python.exe" -IB -c "import blake3,sys,pathlib; b=pathlib.Path(sys.argv[1]).read_bytes(); print(len(b), blake3.blake3(b).hexdigest())" $file
    dxc.exe -dumpbin $file
}
```

The private `check_grade.ps1 -n grade04` ran the ignored `archived_graphics_driver` test in separate processes with the same A and B switches. Each created one compatible twin and one original PSO with zero fallback stages. A had 24 combined user words and zero indexed stages. B had 16 and one. All three `pipeline::host::grade::tests` passed, including rejection of changed store flags, digest prefixes, unknown code, mismatched indexing and size. See `archived-driver-grade04\A.log`, `B.log` and `cpu.log`. Use a fresh suffix to repeat the archived preflight.

The original render01 release predates this gate and still declines the twin. A new release, matching provenance and separate private cache are needed before a coordinated diagnostic. Require the GPU table checks, changed target, exact repeated control, exact trial and preserved title state. No title draw, game timing or native-equivalence claim follows from PSO creation.

## Match the physical invocation before claiming a probe

The unscored Discovery02 process consumed the prepared manifest and reached all six markers with the replacement loaded. It emitted neither a recorded grading draw nor a refusal. The combined diagnostic is invalid. The old recording hook only inspected a non-indexed draw with the four arguments 3, 1, 0, 0. The statistics do not establish the actual invocation class, offsets, or whether a new recording reached that hook after the anchor.

The [new capture hook](../crates/larp-gpu/src/draw/fullscreen_capture.rs) observes the physical command class and pixel identity before requiring that literal draw. It logs a bounded first observation for each failure category and class. An indirect argument buffer, mesh dispatch, expanded rectangle, incompatible topology or unmatched pair cannot authorize an extra draw. Eligible direct and indexed triangles retain their exact arguments. The [input checks](../crates/larp-gpu/src/draw/fullscreen_capture/call.rs) require valid recorded vertex ranges and account for slot layout and stride. For an indexed triangle the entire possible index domain plus its signed base must fit. Unread execution-time indices cannot certify a small range. Negative bases, R32 and uncertain bindings currently fail this proof.

The new inventory format records the invocation and capacity evidence under `FS_PROBE_2`. The [independent reader](../scripts/native/fullscreen/inventory.py) repeats the range checks and requires the exact grading digest. Version 1 remains restricted to the original invocation. Neither version permits offline replay. CPU and synthetic direct-draw restoration tests passed. Only a future grouped diagnostic can establish why the original request remained silent and whether this mechanism captures the real grading pass.

## Offset strip evidence on 16 December

Discovery03 reached the pair at presentation 3,279. Its host and title topology were both 5. The driver command was DrawInstanced(3,1,3,0). The prior guard declined this shape, so the capture and entire live comparison remain excluded. A new strip starts at primitive zero even at this nonzero vertex offset.

In the opt-in observer and isolated twin only, require one of the original list forms or this exact unexpanded strip. Preserve the primitive topology and first vertex. The capacity proof must cover vertices 3 through 5, including the last input element in each per-vertex slot. An indexed strip, guest conversion, new offset or uncertain generation remains unsupported. For a strip the independent FS_PROBE_2 reader now requires matching title and host topology and explicit evidence of no expansion. All previous binding and state checks still apply.

The [synthetic offset comparator](../scripts/native/fullscreen/hoisted/README.md) matched every one of 49,601 RGBA16F pixels in each mode against the companion list and separate hoisted shader pair. Deliberately changing the start vertex to zero gave 24,800 covered pixels in both modes. Legacy output SHA-256 75874bf5ba06395729cd12478a92be9ed7d3290cf91eb75c4c6e97d4d64d8acb, filmic 97990928a2f0ece5cce7e623a2cb12c5afa62560291081604fa59084febe3cee. See private tests/hoisted-01/check-01. Synthetic inputs cannot prove the game vertex layout, IA ranges, texture contents, original grading result or timing.

## A recording can run again after the first fence

Version 3 stores the exact command list recording ID. Its readback callback can save the files after one completed submission. The callback remains in that recording's ordered host steps until the list resets, releases or drops. Count every submission with a saturation point of two. Only the last reference, after both readback and that lifetime have ended, can emit the one-submission receipt with the BLAKE3 digest of the entire inventory. The callback neither alters the command nor resubmits it.

Inspect the folder under the private run alongside its launcher.log after exit. Require one matching receipt, no repeated submission warning and matching image hashes. Missing finalization, changed bytes including line endings, multiple receipts and a different list ID fail the check. Legacy versions retain their earlier scope and provide no such proof. The new receipt certifies submission count only. Physical resource identity, contents and native equivalence require separate checks.

## One constant block for the original descriptor indices

The opt-in [compact shader](../scripts/native/fullscreen/compact.py) keeps the three promoted CBVs and t253. The last 23 original table words enter b131,space1 in shader order with one zero pad. The first three raw words preserve their full unsigned values. The shader clamps the lookup for the shift independently of the descriptor slot. Both clamps remain as in the original. Generate in a new private directory with `python -IB scripts/native/fullscreen/compact.py PRIVATE_OUTPUT`. The checked program is 15,116 bytes, BLAKE3 47335340d789ac73c661cb9f74d795c3ef240898e17ae43d08ab65ce803fd2b1.

Use that private compact.dxil as the existing LARP_FULLSCREEN_TWIN path only in an isolated diagnostic. The original three-buffer path remains available with the previous exact program. The [binding check](../crates/larp-gpu/src/draw/fullscreen_capture/compact.rs) requires both table mirrors, matching list and live identities, disjoint locations in the same verified upload chunk and current bound heap. Missing or uncertain mirrors decline the extra draw. No title descriptor, PSO or displayed output changes. Read back the 24 actual b131 words and three shift dwords. Independently verify both index copies against the original GPU t252 lookup, including padding, and inspect the real target, original repeat and private trial only after recording closure. Raw shift values do not prove the underlying resource identity.

The synthetic offscreen procedure and terminology are in the [four-way comparison](../scripts/native/fullscreen/standalone/README.md). The 16 December decision used eight balanced and eight matched all-original blocks per branch. All 112 images per branch passed their prescribed checks, including perturbations and exact earlier companion outputs. Each result below is the median GPU time in microseconds. The private combined verification SHA-256 is 34cdbfbc354916987d73fcd0fdd52de1134d144bee3dc04f55befaf34e2795b9.

| Synthetic branch | Original | Three CBVs | Packed CBV | Native fixed |
| --- | ---: | ---: | ---: | ---: |
| Legacy | 225.488 | 111.264 | 102.144 | 105.936 |
| Filmic | 397.776 | 237.376 | 231.184 | 179.904 |

Against the original, median within-block changes were −54.96% and −41.67%. Against three CBVs they were −8.41% and −2.60%. Retain the large all-original order controls, including a 44.17% maximum absolute deviation for the legacy C versus B labels. The filmic C versus B order medians ranged from −3.54% to +51.95%. Incremental benefit is unresolved. Against fixed binding the filmic median paired delta was +28.64%, positive in every order. Clocks covered all 32 samples per branch and budgets all 16. One process per branch, synthetic inputs and no descriptor packing CPU time. These results support investigating direct binding on the filmic path. No title speed or image conclusion follows.

## Fixed table in the original view heap

The [bundle generator](../scripts/native/fullscreen/bundle.py) emits a fixed t0–22,space2 layout with b128–130,space1 and a b131 word carrying the original three raw byte offsets. Use a new private output folder followed by a separate verification.

~~~powershell
python -IB scripts/native/fullscreen/bundle.py $out
python -IB scripts/native/fullscreen/bundle.py $out --audit-only
cargo rustc --locked -p larp-gpu --lib --profile test --features replay --message-format=json-render-diagnostics -- -C link-arg=/EXPORT:D3D12SDKVersion,DATA -C link-arg=/EXPORT:D3D12SDKPath,DATA
~~~

Use the executable in the last larp-gpu compiler artifact with the launcher's matching D3D12 directory and SDL3.dll in a fresh private folder. Require both exported symbols via dumpbin /exports. Run draw::fullscreen_capture::twin::device::hardware_grade_twin_restores_original with --exact --ignored --test-threads=1. The standard Windows test binary may load a system runtime unable to provide creation receipts. Also run the isolated archived_graphics_driver check against both plans and require acceptance of the actual PS table-use map. Each needs its own process. Neither exercise proves the identity of a live title allocation.

The [private path](../crates/larp-gpu/src/draw/fullscreen_capture/bundle.rs) only runs with capture enabled and the complete pinned bundle.dxil path in LARP_FULLSCREEN_TWIN. It resolves both placed lists, validates stage readiness requirements, and accepts only staged slots with matching live epochs or attributable list-owned views. Buffer slots require explicit S_OK, held separately from the public shape. The original inline constants must use the confirmed fed buffer. Never reread a game descriptor to choose a new source for the copy. Failed admission preserves the original draw. The trial copies 23 CPU-only descriptors into a new visible range. It retains the recording's ordinary list holds, staging epoch and table through reset or release, including on post-draw readback failure. This can prolong other retirements. A new readable history with matching GPU words, all three independent shift dwords, masks, disjoint destination, exact images and final submission seal is required for live evidence. The extra 256-byte scratch block is a witness for indices. Only its original slot values feed the gather. It is not a fourth bound CBV.

[Independent four-way results and controls](../scripts/native/fullscreen/direct/README.md) measure isolated synthetic GPU and CPU sections. The private PSO retains the title root prefix, unlike the independent minimal signature. The benchmark excludes full Puffin resolution, matching, allocation, retention and image-capture costs. Do not infer cost or live title eligibility from its medians.
