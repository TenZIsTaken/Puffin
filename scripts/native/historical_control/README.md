# Instrumented historical Puffin control

Use this source comparison to identify the original implementation in an A/B regression study. Its performance cannot establish a native workload ceiling. The control is the historical revision with metering added. Record it under a distinct build ID and keep the unmodified original separately.

## Reproduce and inspect

Run from a checkout with the four pinned Git commits available. The generator reads Git blobs directly with replacement objects disabled. It never invokes the game, a compiler, or a command that applies changes. Both commands below check the complete patch against the original bytes in memory.

```powershell
python -IB scripts/native/historical_control/generate.py
python -IB scripts/native/historical_control/test_generate.py -v
```

The default output is a JSON receipt. The `--patch` option emits only the unified diff on binary stdout. Keep the LF bytes intact. Text redirection in some shells can change them. A caller can capture both without writing or modifying a checkout.

```python
import hashlib, json, subprocess, sys

cmd = [sys.executable, "-IB", "scripts/native/historical_control/generate.py"]
receipt = json.loads(subprocess.check_output(cmd))
patch = subprocess.check_output([*cmd, "--patch"])
if hashlib.sha256(patch).hexdigest() != receipt["patch_sha256"]:
    raise ValueError("changed patch bytes")
```

The expected SHA-256 of the 9,336-byte diff is `7cd2e26a5fbe13dfb562c0ffe7e8528c37ca2f951ef1b79cb0fb90c067559541`. It contains 96 inserted lines and zero removals. Every listed source file has pinned preimage and postimage hashes. Each insertion identifies the base line after which it belongs and the first donor line and count, all one-based. The independent in-memory reader requires exact hunk positions, context, counts, file order and resulting bytes. The tests also ask Git to parse the diff with `--numstat`.

## Scope

The base is `c5a200bb23606815ef489acc675af7bafcfb0554`, tree `ab72eff55e5d168f9c1f1c0dc792ef89fc304d16`. All inserted lines come from the following two commits.

| Source | Insertions | Observations |
|---|---:|---|
| `388310dcad61262904b528ef3506eeaa4bf74469` | 31 | Count returned presents when `LARP_PRESENT_INTERVALS=1`, emit each existing interval window before sorting, include dropped and indirect counts, and mark only this switch runtime-only in manifest settings. |
| `701178e1298471bc9d12c97e173060b92b41e496` | 65 | Include the existing present anchors and observe cumulative nonzero mouse motion, capture releases and dedicated capture status at scripted right-stick steps. Input delivery and script actions remain unchanged. |

The base already reports both cache checkpoints. The generator compares the complete `report_cache_reuse` and `startup_drained` function bytes against `8239189a886b7c1e5fa2272de4fd8e3b038155e8` and verifies the startup and render-phase calls in both revisions. This checks instrumentation presence, not actual cache warmth. The patch leaves cache code, queue policy, shader translation, resource management and draw execution unchanged. No scripted capture trigger, diagnostic GPU counter or offline preparation command is added.

## Staging

Run `python -IB scripts/native/historical_control/stage.py ABSENT_PRIVATE_DIRECTORY` to create a new source archive and instrumented tree outside the checkout. The command overrides Git newline conversion for this archive and patch application only. It checks the Git object identity of every original file and then verifies exact SHA-256 values for the entire resulting source tree. It saves the two inventories, LF patch, archive and `metering.json` and prints the receipt SHA-256. Use a new directory on failure. This step never launches a build or a title.

## Remaining requirements

1. In a separate preparation step, archive the exact base into a fresh private directory, check preimages, apply the verified patch there, and compare the complete source inventory against the base with only the seven pinned postimages substituted. Retain the receipt, archive and final tree digests. A successful source check supplies no build, device or gameplay evidence.
2. Independently build and pin both executables, features, flags, toolchain and runtime assets. Each executable needs a dedicated final cache path, successful genuine training and a frozen copy. The historical executable lacks the newer offline preparation command. A manifest copied from the integrated arm has the wrong identity.
3. Use a separately validated two-build protocol. The existing compiler comparison deliberately requires one executable. Preserve all route, settings, foreground, observer, counterbalance, cache and no-loss checks. Verify real intervals, six scripted anchors, both warm checkpoints and equivalent images before interpreting comparisons. The additional observations themselves have a cost.
