# Reading gaps before graphics submissions

Set `LARP_CARD_TIMES=1` or `LARP_CARD_TIMES=rt` for a diagnostic play. Keep
the same save, camera route, display mode and cache state across comparisons.
GPU timestamps change the cost of recording, running and retiring lists.
Measure final frame rates in a separate play with this switch off.

Each graphics report includes `graphics queue unsent intervals`. Its
`unsent_ms` is the same interval as `between lists: a submission not yet sent`
in the GPU report. This line remains visible when that entry falls outside
the forty largest costs. It covers the time from the previous marked list's
end to the next submission's CPU send sample, clipped to the next list's
start. A missing GPU send timestamp stays in the existing unknown category.
Gaps inside a submission and waits after sending are separate.

| Field | Measurement |
| --- | --- |
| `frames` | Presents in the reporting window |
| `gaps`, `other_gaps` | Number of unsent intervals and number without a usable phase breakdown |
| `before_execute_ms` | Time per frame before entry to the incoming title queue call |
| `thin_ms` | Time per frame inside `thin_submitted`, including inline translation, queue scans and sleep |
| `rest_execute_ms` | Remaining time per frame in that call before sending, including preparation and any earlier split |
| `other_ms` | Time per frame with no reliable association to an immediate title call |
| `longest_ms` | One longest unsent interval in the window |
| `longest_before_ms`, `longest_thin_ms`, `longest_rest_ms`, `longest_other_ms` | Phase breakdown for that same interval, in milliseconds |
| `longest_after` | Last marked work before that interval, limited to 96 characters |

The first four time buckets partition `unsent_ms` in integer GPU ticks.
They need only agree to within 0.0003 ms in the printed figures because
each is rounded separately. When several sends follow one queue call, each
uses its own gap. The submitter may wait for translation during work on the
previous list. Only the overlapping portion contributes to `thin_ms`.

## Clock alignment and attribution limits

Capture CPU performance counter values on entry to the outermost queue
execute call and immediately around deferred list translation. Use the
paired CPU and GPU samples already obtained by D3D12 clock calibration
before sending the lists. Convert elapsed CPU ticks back from the paired
sample to multiples of 16 microseconds. The three ages fit into six bytes
in the existing 24-byte send record. At reporting time, use the queue's
timestamp frequency to convert each age to GPU ticks. Both conversions
round to nearest with halves rounded upward. Each boundary can move by
up to 8 microseconds plus half a GPU tick, excluding calibration error.

Only the immediate graphics prefix of a top-level call can supply these
ages. Held submissions, worker-thread sends, independent helper lists and
presentation use `other_ms`. Reentry discards the outer attribution for
subsequent sends. Invalid counter readings, reversed times, ages beyond
roughly 1.05 seconds and a send timestamp after the next GPU start also
fall into `other_ms` when the unsent interval can still be measured.

Treat the phases as wall-clock overlaps. They can include preemption and
unmarked GPU work. The previous marker gives context and may be unrelated
to the delay. Do not add these times to CPU totals or assume that removing
a corresponding CPU cost would recover the full interval.

## Late recording overlap

In a replay build set `LARP_CARD_TIMES=lists` and `LARP_THIN_GAPS=1`. Leave
`LARP_THIN_TRACE_MS` unset to avoid per-wait log I/O. This is a diagnostic
run. Reading thread cycles and storing command chunks can affect translation.
Use `python scripts/translation_gpu.py RUN` to aggregate complete windows.

The part of an unsent interval inside the deferred drain ends at the end
of that drain. Each immediate send carries its original ID into the GPU
report. A separate circular table keyed by that full ID keeps up to 4096
snapshots of the last recording to finish, each with at most 64 chunks.
Split sends can share a snapshot. A stale slot contributes to missing
time. Snapshots contain timing metadata only. The end instant is sampled
adjacent to the QPC end read. Existing ages are quantized in 16 µs steps.
Treat very short overlaps and the last few microseconds as approximate.

The six mutually exclusive fields in `last_deferred_recording.ms_per_frame`
sum to `thin` before rounding.

| Field | Time within the unsent interval |
|---|---|
| missing | No usable submission snapshot |
| no_late | No deferred recording observed finishing after drain entry |
| overflow | An unobserved prefix after the chunk history wrapped |
| translate | Last recording executing a translation chunk, including stalls within it |
| between | Outside those chunks, up to the recorded finish |
| after | After that finish until the drain returned |

Within translation, `inline` identifies the submitter's chunks and
`closing` identifies chunks containing CLOSE, including preceding commands.
These can overlap. Only complete chunks with thread cycle samples
contribute to `sampled`, `cycles`, `chunks` and `calls`. The subset
`below_one` measures time in those chunks with fewer than one thread
cycle per elapsed nanosecond. This is a descriptive bin. Thread cycles
and wall time alone cannot separate lock waits, preemption, clock changes
and driver behavior. Check the proportion of time sampled before drawing
conclusions about the whole drain.
