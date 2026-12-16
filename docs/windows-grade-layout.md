# Inherited texture reads for the grading probe

Discovery06 saved an `FS_PROBE_3` inventory. Its physical pixel inputs failed the simultaneous shader and copy read check. The receipt omitted the offending slot, layout, and subresource. It cannot distinguish an unresolved predecessor from an actual incompatible layout. The [original grading eligibility checks](windows-grade-eligibility.md) and the separate vertex, descriptor, output and submission requirements still apply.

The [texture planner](../crates/larp-gpu/src/draw/fullscreen_capture/textures.rs) uses the existing opt-in physical grading probe. It preserves the original inline copy for an admissible layout and live read. A host texture's recorded layout combines the last submitted state with local barriers. Earlier unsubmitted lists can still change the inherited part before execution. A locally guessed layout transition could disturb another queue's readers.

The [submission helper](../crates/larp-gpu/src/draw/fullscreen_capture/textures/inherited.rs) may defer an otherwise blocked texture read under all these conditions.

1. At the draw edge, the live texture and physical descriptor have passed the ordinary checks. The backing is outside the alias pool. The list names it for a shader read. No write, alternate owner of the same resource, or barrier for any part of the backing is present in the recording prefix.
2. Under submission serialization, the direct queue has processed predecessor layout records and scheduled the preceding maintenance. The title recording's own layout records have yet to be applied. Its recording number and command list still match. Every requested subresource now has a read-only generic layout (1 or 19) admitting both shader and copy reads. Common, unknown, writable, shader-only and compute-specific states all fail. A bounded negative filter vetoes a backing seen in a split texture barrier, including potential hash collisions or recycled identities.
3. A fresh direct list copies the exact planned subresources between global ordering barriers immediately before the title list, in the same fence group. No texture changes layout. The draw still reads the same backing. The source, destination, commands and allocator remain held through retirement. Repeating the title recording never repeats the helper and invalidates the single-submission receipt.

If submission cannot prove every pending request, neither physical payload is read or published. The diagnostic records the refusal. No replacement, replay or performance inference follows from admitting a capture.

Use the focused Rust test filter `fullscreen_capture::textures` with the replay feature. For the next batched diagnostic, check the input index, subresource and layout in the private trace. Require a successful attachment for deferred reads, complete independently verified physical bytes, the final single-submission seal and exact original replay. A real incompatible submitted layout remains a refusal.
