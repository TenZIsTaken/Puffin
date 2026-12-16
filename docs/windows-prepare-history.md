# Windows pipeline history preparation

The replay build's `prepare-history` command is an offline experiment for the [cold startup problem](windows-discovery-startup.md). It runs in a fresh native Windows process with a trusted private copy of this title's own history. It takes no game executable, creates no title process, sends no input and submits no draws. Ordinary startup, the Mac preparation command and shader-only preparation retain their existing paths.

## Reproduction

Build with `--features replay` without `diagnostics`. Use the exact executable and staged libraries intended for the subsequent diagnostic. Keep the cache directory fixed for each configuration. The executable digest, absolute blob directory, post-processing choices, shader compiler options, driver modules, replacement set, sampler policy and other environment settings can affect cache identity.

Create a new real copy outside the checkout of the private seed for each arm, excluding prior warm manifests and temporary files. Preserve the original. Include the `shaders` and `pipelines/blobs` shard directories and all four files `pipelines/created-pipelines.bin`, `created-shaders.bin`, `drawn-pipelines.txt` and `quad-pipelines.txt`. Use an independent copied `settings.ini` with the same profile. Keep the shader replacement pack at the same absolute location as the later run. Never point a warm command at the original, shared files, a user profile or data from an untrusted source. Keep other writers out of this tree.

The following PowerShell forms use pre-existing absolute paths. `$stage` contains the staged executable, `$profileCopy` names the copied settings file and each `$cache` is a distinct scratch copy. Use a dedicated child shell with the intended gameplay environment for this configuration. Omit `LARP_INPUT_SCRIPT`, `LARP_FULLSCREEN_TWIN`, `LARP_FULLSCREEN_CAPTURE` and other capture options in this offline child only. Do not supply `LARP_WARP`, `LARP_SKIP_PIPELINES`, `LARP_PIPELINE_BLOBS` or `LARP_SHADER_SAVE`. Keep `LARP_WARM_MANIFEST` at its default. Restore all compiler and host options for the selected arm.

```powershell
$env:LARP_CACHE_DIR = $cache
$env:LARP_SHADER_REPLACE = Join-Path $stage 'shader-replace'
$exe = Join-Path $stage 'puffin.exe'
$settings = @('--private-cache', $cache, '--settings', $profileCopy)
& $exe prepare-history @settings
```

1. The default audit reads the inputs and replacement pack, checks file framing, subobject shapes, shader references and stages, and prints BLAKE3 digests and counts. It opens no device and requests no cache writes. Hardware format substitutions and actual pipeline keys remain unverified.
2. After a passing audit on a **throwaway smoke copy**, use `& $exe prepare-history @settings --warm --limit 5 --jobs 2`. This creates up to five actual hardware pipeline states. When available, the first five cover compute, vertex, mesh and both masked graphics paths. This can populate the copy's shader and driver shards. Any supplied limit, including one above the number of available jobs, suppresses manifest loading and publication. Allowed limits are 1 through 4,096.
3. On a **different fresh copy at the final path**, repeat the audit and use `& $exe prepare-history @settings --warm --jobs 4` to process the whole history. Keep stdout, stderr, the return code, configuration and independent before/after file inventories. Reject any nonzero exit and quarantine that copy even if some files were written. A successful full run ends with `history complete manifest_entries=...`. Check the independent materialization gate below before any startup check. A scored comparison also requires [the variant audit](../scripts/translation_variants.py).

The [frozen seed census](windows-discovery-startup.md) predicts 83,499 base states, including 2,682 compute, and 7,051 additional graphics variants. Expect 90,550 host states for this exact seed if reconstructed under the same hardware mapping, and 87,868 graphics mappings if all use reusable samplers. The 130 recorded quad keys select target formats shared by many more pipelines. These are checks against prior evidence, not results from this command.

## What the command checks

* The [front end](../apps/larp/src/translate/prepare/history.rs) requires an explicitly named absolute cache path matching `LARP_CACHE_DIR`, rejects repository and known user paths, and checks for reparse points, stale manifests or temporary files. The tree must be a private copy. File checks cannot establish provenance or defend against another writer changing it mid-run.
* The [strict reader](../crates/larp-gpu/src/pipeline/created/history.rs) admits at most 200,000 pipeline records and 65,536 containers. Files are capped at 128 MiB of state, 512 MiB of shader input and 16 MiB per text ledger. It rejects torn records, ambiguous container prefixes and wrong stage references. This profile supports compute alone and captured graphics streams containing one vertex or mesh stage with an optional pixel stage.
* The [hardware path](../crates/larp-gpu/src/pipeline/make/history.rs) opens the same offline hardware adapter and descriptor probe as shader preparation, then resolves actual graphics states and target formats. It rejects missing and duplicate keys, unavailable mesh support and excluded device policy cases. Each stage goes through gameplay translation and replacement selection, including mesh linking, lean and fallback modes and the real quad-mask path. Each host PSO must be created or accepted from its driver blob. It is released after checking the bound stages.
* One through 16 scoped compilation workers are allowed, capped by the initial Windows compile budget. Workers stop admitting jobs below 2 GiB of available physical memory or commit headroom. The process retains resolved shader objects during preparation. It never queues title creations, calls the title save path or retains PSOs in the live startup queue.
* The [writer check](../crates/larp-gpu/src/pipeline/blobs.rs) waits up to 120 seconds after joining producers. The command reports successful PSOs by class, replacement choices, rejected or damaged blobs, losses, queue depth, store errors and publications. A cold shader miss or a new driver blob is expected work. A missing worker result, refusal, failed write or changed history blocks publication.
* Only a complete full run can populate the [manifest](../crates/larp-gpu/src/pipeline/manifest.rs). Compute and run-specific sampler names are excluded. The command rechecks identity, flushes through the atomic writer and decodes the disk file to compare every mapping. This readback cannot establish reuse by a subsequent process. Require independent cache checks and ordinary startup evidence. No timing, image, memory or game parity follows from offline preparation.

Focused CPU tests use the `history_` filter for the replay GPU library and `prepare_history_requires_explicit_cache_settings_and_opt_in` for the CLI.

## Independent materialization gate

[translation_history_audit.py](../scripts/translation_history_audit.py) is a read-only Python verifier for this private Windows profile. It imports the existing manifest, creation stream, shader and frozen catalog parsers. It requires the Python `blake3` package. Give it the same child environment, command, combined UTF-8 log and exit status as the preparation process. Run the file scans outside any measurement window. The runner must retain the exact inputs and the preflight receipt in a separate, trusted directory.

```python
import translation_history_audit as gate

pre = gate.before(seed_cache, catalog_tsv, child_env, argv)
# Save pre as JSON before starting the child. Use the actual child result.
audit = gate.after(seed_cache, catalog_tsv, child_env, argv, pre, combined_log, returncode)
```

Treat exceptions, absent evidence and `launch_eligible == False` as a closed gate. Keep the receipt and private cache isolated and immutable until use. Repeat the check if this cannot be guaranteed. An admitted full publication is eligible only for a separate startup check using the same configuration. The verifier returns `score=False` in all modes. Limits 1 through 32 include individually auditable smoke keys. Larger limits lack this evidence. The hardware command also supports an empty shard tree for development smoke tests. This gate requires the original complete seed copy, excluding its old warm manifest, even for smoke.

The verifier pins the ledger set, original resolved graphics TSV and seed manifest, the settings file and the replacement inventory. It checks every creation record against the referenced shader prefixes and the frozen row indices. It derives compute keys from stage hashes, expands all target-equivalent mask variants, checks the resulting graphics key set against the frozen publication, and reconstructs the bounded class selection. On the frozen seed, this independent reader found 56,007 vertex, 24,810 mesh, 59 masked vertex, 6,992 masked mesh and 2,682 compute jobs. The first five selected keys matched the archived `cold01` log. That early development fixture lacks the later compute mapping receipt and complete inherited cache, so it cannot pass the new gate.

The [replay-only publication recorder](../crates/larp-gpu/src/shader_cache/history.rs) runs only while the offline command warms its cache. It records each successful shader store and the trailing key-bound VSH5 digest under a lock. No read hits are recorded. Identical concurrent writes may share a key. Conflicting contents or a count mismatch with successful translations stop publication. The `history shader_stores` record contains separate BLAKE3 hashes over sorted lower-case ASCII `KEY\n` and `KEY\tENTRY_DIGEST\n` rows. The verifier derives those rows from the actual files added since preflight. The recorder keeps no payloads and performs no directory scan. The hook changes the source-based translation cache key, so always prepare with the actual staged executable. The focused Rust test is `history_shader_receipts_bind_unique_keys_and_published_content`.

After preparation, the verifier checks every job class, writer accounting, compute key and driver name, sorted graphics pair digest, manifest framing and backing files. A graphics name may legitimately serve more than one title key. Reparse points, hardlinked cache entries, altered inherited entries, unexpected driver files, missing masks, run-specific samplers, profile drift and partial writes fail admission. The verifier checks `VICBLOB1` length and payload digest and validates the key-bound `VSH5` records. It reconstructs the manifest identity using the staged source's ordered shader switch names and runtime exclusions, the native 5070 Ti settings, the child environment, executable, absolute blob path, active replacement identity and the actual loaded module paths and hashes. Stage the frozen source as `stage.parent / "src"`. Without that folder, the verifier uses the checkout containing the script. Review the constants and supported switches against new trusted references before changing the lab profile.

The TSV supplies the resolved base graphics keys. The independent reader does not reimplement D3D12 graphics-state description or compile shaders. The proprietary driver payload has no portable embedded PSO identity. Its checksum can detect corruption but cannot independently authenticate its filename. The verifier relies on the trusted process's successful device calls and mapping receipts for that association. It cannot establish DXIL equivalence, hardware acceptance in the next process, or the exact set of translation cache hits during gameplay. Validate those separately.

Run the synthetic mutations with `python -IB -m unittest discover -s scripts/tests -p test_translation_history_audit.py`.
