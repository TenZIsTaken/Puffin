# Overlapping native command list Close with preparation

## Decision on 16 December 2026

Try `LARP_STREAM_CLOSE=1` on the existing late submission path. It is off by default. Leave `LARP_PARALLEL_CLOSE` off for this experiment. That earlier option takes precedence when both are requested. No image quality, queue cut, prepass, upload, command order or retirement policy changes.

The [queue study](windows-queue-supply.md) found an uncovered interval while the submitter finishes translation. The existing planner can split a group once **all** recordings are translated. Until then, a later recording can still announce a buffer, descriptor, title-memory write, setup wait or exposure readback that affects the first group. Sending the first completed list would bypass that proof. This experiment instead starts a native recording operation at its first independent point **inside** preparation. It can affect preparation time after the translation drain. It cannot repay the earlier wait directly.

The earlier [parallel Close trial](windows-frame-timing.md) went from 0.91 to 1.04 ms of closing per busy frame with seven dropped draws or dispatches. That path accumulates completed recordings through the entire per-list preparation loop, dispatches them in a batch and waits. Streaming overlaps individual Close calls with the submitter preparing subsequent work. A thread wake, COM reference, job allocation or driver serialization can cost more than the overlap.

## Existing evidence

Read consecutive `submission title close totals` in each archived launcher log. Keep a reporting window if its previous and current timestamps are inside the six right-stick route markers. Divide summed totals by summed frame counts. These counters cover only parked recordings routed through `TitleCloses::finished_recording`. They exclude final tails and work closed on other paths. Their reporting clock is separate from the send planner and GPU timers.

| Archived arm | Windows | Frames | Closes | With appended maintenance | Submitter µs | ms/frame | µs/close |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| C01 | 21 | 4,460 | 384,301 | 299,503 (77.9%) | 2,394,061 | 0.537 | 6.23 |
| C02 | 21 | 4,481 | 387,169 | 302,351 (78.1%) | 2,383,860 | 0.532 | 6.16 |

In C02, 86.4 closes per frame contributed to the CPU timing above. Closing at translation completion would lose the opportunity to append maintenance to most of these lists. The observed duration gives no critical-path or GPU-completion estimate. C01 included a different heap-gap policy and a colder launch. Both were instrumented.

To reproduce with the private run store, run the following Python fragment in the lab environment.

```python
from collections import Counter
from pathlib import Path
import re

for arm in ("C01", "C02"):
    path = Path.home() / "PuffinLab" / "runs" / arm / "launcher.log"
    log = path.read_text(encoding="utf-8").splitlines()
    markers = [s.split()[0] for s in log if "input script:" in s and ": stick r " in s]
    assert len(markers) == 6 and markers == sorted(set(markers))
    reports = [s for s in log if "submission title close totals" in s]
    totals = Counter()
    for previous, current in zip(reports, reports[1:]):
        if markers[0] <= previous.split()[0] < current.split()[0] <= markers[-1]:
            row = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)\b", current)}
            assert row["frames"] > 0 and row["appended"] <= row["titles"]
            assert row["pooled"] == row["batches"] == row["pool_us"] == 0
            totals.update(row)
            totals["windows"] += 1
    print(arm, totals, totals["inline_us"] / (1000 * totals["frames"]))
```

## Ownership and timing

* [Host submission](../crates/larp-gpu/src/host.rs) admits the same unique late recordings eligible for parallel Close, only for groups of more than four runs with barrier folding allowed, outside diagnostics and Tracy. Repeated lists, the final tail and bottom-of-pipe write boundaries retain their original paths.
* The submitter decides whether to append the following prelude, finishes barriers and timestamp resolves, then offers an owned command-list reference to [one worker](../crates/larp-gpu/src/host/stream_close.rs). Only native Close runs there. The worker uses the existing frame-thread initialization and takes no title, host, allocator or queue lock. Initialization failure or a disconnected channel leaves inline execution available.
* Each stream holds at most one outstanding job. The process-wide channel holds one weak wake reference. If an earlier job is still active, or the channel is full, the submitter closes the next list inline. At the existing join point before copybacks, a once-only initializer lets the submitter claim an unstarted job. If the worker already claimed it the submitter must wait. A delayed wake cannot repeat the close or retain a COM reference past completion.
* The submitter keeps the original lists and all resources live. Only after each close completes does it clear the exclusive recording flag on the allocator lease and unpark the list. The lease itself stays with the recording through retirement. The driver error or captured panic is reported after draining outstanding work. Scope exit drains as well, preserving the original panic during unwinding. Native aborts and driver hangs remain fatal.
* With `LARP_SUBMIT_TIMINGS=1`, the original `inline_us` includes submitter time to offer, close locally, collect and join. The extra `submission streamed title closes` line reports worker count, declined offers, reclaimed jobs and microseconds in worker closes, synchronous closes and waiting for a claimed job. Worker, declined and reclaimed counts cover only streams that ran. They can be fewer than all reported titles. Class timings include dropping the duplicate COM reference. Synchronous and wait times are inside the submitter timing, and worker time can overlap it. Never sum them into frame time.

## Checks and remaining decision

Six standalone CPU tests passed, covering a blocked worker, preemption before claim, stale wake references, full and disconnected channels, error and panic ordering, early exit and 4,096 concurrent-producer jobs. The integrated replay selection also passed, including `host::stream_close::tests` and `host::group_plan_tests::parallel_close`.

The offscreen recording check passed in a fresh process on 16 December (`stream-device-01.log`). It reset and recorded groups of 2, 4, 5, 24 and 24 native lists, appended barriers, joined before finalizing the last list and verified the pending count each time. It does not force any particular worker interleaving or submit work to a GPU queue. Use a clean SDK shell with isolated lab cache and data folders, late closing enabled and DRED disabled.

```powershell
cargo test --locked -p larp-gpu --lib --features replay -- host::group_plan_tests::hardware_stream_close_keeps_final_tail_and_reuses_closed_lists --ignored --nocapture --test-threads=1
```

At a coordinated trial, keep timings and screenshots separate from scores. Compare the same build with and without streaming, retaining ordinary maintenance coalescing, the same send planner and the original image. Check count coverage, CPU submitter time including overhead, GPU completion and unsent intervals, missed work, synchronization, allocator reuse and retirement. Require repeated controlled timings, representative output checks and independent reference evidence before drawing any performance or parity conclusion.
