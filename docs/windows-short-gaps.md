# Sharded heap upload scheduling

## Question

How much does address order limit copy consolidation on the Windows path? The sharded feed already sorts snapshot metadata by destination, coalesces overlaps and stages blocks into upload memory. The ordinary pass spends up to 768 KiB bridging wider gaps in address order. Only gaps up to 64 bytes can use the final quarter of the 1 MiB allowance.

The stats01 trace shows about 760 fed-heap copies/frame across 12.6 sends. At 22:03:20 UTC its sharded report counted 390.2 unbridged gaps/frame costing about 287 kB, excluded by the budget. At 22:05:09 the counts were 202.6 gaps and 141.8 kB. Even adjacent destinations rarely have matching adjacent sources. The copy queue cannot merge those commands with a single larger copy.

## Candidate

Set `LARP_HEAP_SHORT_GAPS=1` on a Windows candidate build to count eligible holes by 64-byte width band, including all smaller holes before the first band that cannot fit. Members of that band compete in address order for the remaining budget. Small batches avoid the extra scan. The mechanism is off by default and defers to the existing dense policy when both are requested.

The histogram only sees addresses, sizes and barriers. The normal pass still checks each proposed bridge against card ownership, queued writes and other conflict epochs. It enforces the configured width, 256 KiB span and 1 MiB aggregate byte limits. The histogram can overestimate what fits when a later span check refuses a gap. That can leave bytes unspent. The upload still uses the current CPU-owned gap bytes and chronological replay of overlapping snapshots. Changing the set of gaps can expose ownership bugs. Check the results on the card and in game.

## Protocol

1. Run the randomized and directed tests under `heapfeed::short_gaps`, then the full GPU library suite.
2. Diagnose with `LARP_CARD_TIMES=lists` and `LARP_SUBMIT_TIMINGS=1`. For large active batches a second metadata plan over the same sorted input logs total original and selected block counts and charged bytes. This costs CPU time. Neither plan reads extra title bytes for diagnostics. Sharded gap counters still use the configured width when classifying an eligible hole denied by the new budget.
3. Compare regular, dense and short-gap policies in separate processes. Keep CPU worker count, pipeline waits, data, warm cache, timings, power profile and render settings fixed. Compare planned to actually emitted copies, ordering violations, marked list gaps, estimated upload traffic and allocation pressure. Inspect an independent visual triplet per policy.
4. Time again with query and tracing modes disabled, varying run order. No promotion from plan counts alone. Keep scatter separate because it also disables the paired late heap/object copy path.
