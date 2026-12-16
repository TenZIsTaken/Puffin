# Deferred translation on Windows hybrid CPUs

## Why two workers could leave so much inline work

The old automatic policy selected two translators for at most four physical frame cores. The i5-12450H exposes four performance cores and a separate efficiency core group under normal placement. The frame pool count could therefore hide four usable background logical processors. The submission thread has to finish every required list. When workers are behind, it can claim long unowned lists itself. A long inline duration overlaps time other workers are still translating.

The Optimized launcher's `LARP_THIN_BALANCE=1` keeps the existing base count and sizes the upper limit from eligible spare processors. On the reported topology expect **2 steady, up to 4 background and up to 5 on required work**. No core is pinned by this policy. Verify the actual startup line `deferred lists: backlog and submission admission`. Explicit thread counts stay fixed. With no explicit override the old path stays active if no additional worker can be used. Affinity restrictions, placement, Wine, automatic defer mode and diagnostics can all affect whether the policy is available.

* One worker owns a recording at a time. Helpers need independent runnable recordings. The scheduler checks outstanding weighted work before increasing background concurrency and limits extra translation during delayed storage reads or a detile backlog.
* Pre-marking submission requirements wakes workers as the submitter closes lists. The caller can still help. It claims one available required list from the batch without removing and reinserting the entire set under the worker lock. Workers choose required jobs from the existing queue. Completion and submission still follow the original list indices.
* The last submitter wakes helpers that parked behind required work if a backlog remains. Normal-priority helpers can receive a temporary boost when the caller is blocked. Nothing changes fences, resource ownership, pipeline wait policy or draw order.
* Every 240 frames when the queue lock is available, `deferred lists: incomplete submissions and worker admissions` reports a window. Inspect `peak_active`, `peak_queued`, `extra_background`, `extra_required`, `pending`, `inline_lists`, `inline_us`, `sleep_us` and `max_us`. Admissions count work assignments. Divide time totals by the reported frames for comparable windows. The other command-resolution times can overlap. Check zero-pipeline-wait periods independently from combat and first-use stalls.

## Reproduce the offscreen comparison

Use a clean Windows development shell with the normal toolchain, DXC and Python 3.10 or later. From the repository root, build the unit-test harness once. The following environment is for a separate shell on a supported x86-64-v3 processor. Use a fresh output directory for each run.

```powershell
$env:RUSTFLAGS = '-C target-cpu=x86-64-v3'
$env:CARGO_PROFILE_RELEASE_LTO = 'thin'
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '16'
$env:CARGO_PROFILE_RELEASE_DEBUG = 'none'
$env:CARGO_TARGET_DIR = Join-Path $env:TEMP 'puffin-balance-target'
$build = cargo test --locked --release -p larp-gpu --features replay --lib --no-run --message-format=json
if ($LASTEXITCODE) { throw 'Test build failed' }
$exe = @($build | ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.reason -eq 'compiler-artifact' -and $_.executable -and $_.target.name -eq 'larp_gpu' })
if ($exe.Count -ne 1) { throw 'Expected exactly one GPU test harness' }
python scripts/windows_deferred_replay.py "$env:TEMP/puffin-replay-results" --exe $($exe[0].executable)
```

The [runner](../scripts/windows_deferred_replay.py) starts 64 isolated processes with the same binary. It uses eight rotations and reversals per setting, five warm batches and 24 recorded batches per process. It stores each process log and the executable hash. Use `--read` in place of `--exe <path>` to verify an existing directory. Test harnesses from a different build may contain different work and must be analyzed separately.

The numeric arms use fixed counts and old arbitration. A `b` suffix enables the new submission path while keeping the same count. Arm `e` injects the 8-frame-thread, 4-performance-core, 4-spare topology into the admission policy and lets it choose the worker count. The fixture leaves the operating system's thread scheduling and processor affinity alone.

Each batch sends 70,224 setters across 32 lists from four producers. Time starts when the producers are released and ends after all lists have been resolved. The drain interval begins at submission. Each batch checks the final state, word counts, list identity, ordering and completed chunks outside the timed region. Report all batches without outlier trimming. Use process order and individual logs to check sensitivity to noise. The percentiles are pooled nearest ranks. The 24 consecutive batches in one process are dependent.

The fixture uses real D3D12 recording without submitting work to the GPU. It excludes draws, table rewriting, GPU timing, streaming contention and the title's own CPU load. A faster result only measures this recording workload. Keep the [gameplay and native reference requirements](windows-native-goal.md) separate.
