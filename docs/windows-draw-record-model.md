# Cost of one shared graphics binding

The [offline model](../scripts/translation_draw_records.py) asks what a fresh binding would require if each recorded base graphics state were used for **one direct triangle draw or direct mesh dispatch**. The primary comparison is a 256-byte root CBV record against one combined span of inline constants. They remove the same number of parameters. The record uses fewer root DWORDs and requires additional storage and GPU-visible memory reads. Include both alternatives when measuring the cost of that exchange.

## Reproduction

Run in the checkout with Python and `blake3` installed. All private inputs are read only. The default command needs only the shader keys referenced by previously drawn states. The last command also reports the creation census. The two populations overlap.

```powershell
$lab = "$HOME\PuffinLab"
$python = "$lab\venv\Scripts\python.exe"
& $python -IB scripts/tests/test_translation_draw_records.py
& $python -IB scripts/translation_draw_records.py $lab
& $python -IB scripts/translation_draw_records.py $lab --all-created
```

On 16 December 2026 the nine synthetic checks passed. The canonical SHA-256 of the full JSON result using `translation_variants.fingerprint` was `329bdba8ba197582da5eba5eeec8cf6afdd20617f256a6642ce6a79df05b5649`. Preserve the private seed and original profile for reproduction.

## Observed inputs

* Verify the four [seed ledgers](windows-prepare-history.md) and resolved graphics catalog by digest. Join each catalog index to its raw creation record. Decode stage types, shader prefixes and topology. Verify every drawn key against base and exact quad-mask keys. Of 83,499 creations, 80,817 are base graphics states. The drawn ledger contains 1,323 distinct base states and 130 distinct quad variants. Exclude all masked variants.
* Reconstruct the ordinary `shader.dxil` key from each source container with the frozen [stats01 compiler](windows-shader-work.md), including the known special rule for 1cd9. Verify the key-bound VSH5 digest. Unique graphics inputs number 1,540 in the drawn subset and 16,362 in the full census. Respectively 24 and 30 lack a matching ordinary key. This can include other nonzero rules, unpromoted or replacement variants. Keep them unclassified. The script pins a second digest over the key, presence bit and entry digest if present, in creation-stream order. Refuse any drift.
* Pin the original shader pack, retirement list and stats01 profile. Exclude all 95 possible active replacement hashes even when a particular replacement could fail. Fourteen additional files in this installation were already retired and ignored by the frozen loader. The three leading mesh pairs below use ordinary translations. A cached module alone cannot tell whether that module was ultimately selected.

Filter single-stage states, active replacement candidates, non-triangle topology, missing keys, mandatory mesh relinks, missing b0, unsupported interfaces and oversized original roots, in that order. Detect mandatory mesh relinks through the same original versus translated OSG1 element-count comparison as [link_mesh](../crates/larp-shader/src/emit/mod.rs). Require two nonempty b0 blocks of constants, table words, NVIDIA zero and optional packed shifts with recognized shapes and disjoint bias fields. Model ordinary unmasked shaders with projected table siblings and mesh column rewriting disabled. The mesh path is the pilot. VS+PS is a separate potential extension.

| Population | Base states | Modeled states | Distinct modeled pairs |
| --- | ---: | ---: | ---: |
| Drawn MS | 831 | 570 | 421 |
| Drawn VS | 492 | 140 | 125 |
| Created MS | 24,810 | 21,298 | 8,620 |
| Created VS | 56,007 | 2,992 | 1,111 |

The drawn mesh exclusions comprise 240 single stages, 12 missing ordinary keys and nine missing b0 blocks. Of the drawn VS states, seven lack a pixel stage, two have potential replacements, 255 use non-triangle topology, six lack ordinary keys and 82 lack a b0 block. In the larger creation set 180 MS states require relinking and 150 VS states exceed the ordinary root budget. The JSON retains each exclusion and reports both one binding per unique state and one per distinct source pair.

## Calculations and projections

Follow the parameter classes in [HostPipeline::build](../crates/larp-gpu/src/pipeline/host.rs). A root descriptor costs two DWORDs. A table costs one, including an entire bundle even when its registers have gaps. Count a single common instance of each system SRV shared by both stages. Keep the scratch list SRV and guest UAVs as tables, with the system UAVs as descriptors. Include promoted CBVs and constant-offset SRVs once through their actual root registers. Static samplers consume no parameters.

Each stage's physical width rounds the highest live index plus one up to four words. For each admitted pair with widths M and P, the combined binding places the pixel block at offset M. Both approaches require M + P ≤ 64 and a final root of at most 64 DWORDs. Combined constants retain M + P root DWORDs. A single all-visible root CBV costs two. Each record reserves 256 aligned bytes and writes 4 × (M + P) bytes including both stages' existing padding. The unused reservation tail is outside both shader images. These byte counts exclude allocator slack, failed reservations, simultaneous in-flight lists, retained PSOs and driver memory.

The adaptive estimate assumes each size-reducing [dense relocation](windows-dense-user-data.md) succeeds and [indexed SRVs](windows-indexed-srvs.md) move every table member that fits the original stage budget. If moving the entire list would exceed that budget, try just the complete single-table prefix and leave the bundle intact. The full-index alternative relaxes the per-stage budget, retains the final combined limits and keeps the adaptive layout on overflow. It needs separate compiler work. None of these projections establishes safe instruction rewriting, driver acceptance, or actual binder selection.

### One fresh bind for each of the 570 drawn mesh states

| Interface | Root DWORD sum | Fresh setters | Tables | Indices | Record payload bytes | Stride bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Ordinary, separate | 33,306 | 7,847 | 2,736 | 0 | 0 | 0 |
| Ordinary, combined constants | 33,306 | 7,277 | 2,736 | 0 | 0 | 0 |
| Ordinary, CBV | 11,818 | 7,277 | 2,736 | 0 | 90,512 | 145,920 |
| Adaptive, separate | 20,138 | 6,063 | 952 | 3,877 | 0 | 0 |
| Adaptive, combined constants | 20,138 | 5,493 | 952 | 3,877 | 0 | 0 |
| Adaptive, CBV | 10,034 | 5,493 | 952 | 3,877 | 44,976 | 145,920 |
| Full index, combined constants | 20,494 | 5,473 | 932 | 4,254 | 0 | 0 |
| Full index, CBV | 9,989 | 5,448 | 907 | 5,314 | 50,640 | 145,920 |

The all-index CBV proposal adds 1,437 indices to remove only 45 additional table setters. Full indexing with combined constants falls back to adaptive for 25 states. With equal weight per distinct mesh pair, separate adaptive, combined constants and CBV yield 4,541, 4,120 and 4,120 setters. The adaptive CBV uses 33,232 payload bytes and 107,776 reserved bytes in that population.

For VS+PS, separate adaptive and the two shared forms give 1,617 and 1,477 setters across the 140 drawn states, with 8,816 payload bytes and 35,840 reserved bytes for the CBV. Do not apply this ratio to rectangle expansion, single-stage programs or indirect draws.

### Leading stats01 pairs, one hypothetical unmasked direct command each

| Pair prefixes | Ordinary setters | Adaptive setters | Shared setters | Adaptive root DWORDs, separate → CBV | Adaptive payload |
| --- | ---: | ---: | ---: | ---: | ---: |
| 4d13 + 0fb6 | 16 | 12 | 11 | 38 → 20 | 80 B |
| b7a8 + 43e2 | 15 | 11 | 10 | 37 → 19 | 80 B |
| adc5 + 64ea | 16 | 13 | 12 | 40 → 22 | 80 B |

The profile supplies only pair identities for this table. The 7aff + 7c64 pair has a replacement and 25eb + 1cd9 uses topology 19. The separate archived table-sibling experiment widened the mesh block to 16 DWORDs for 4d13 and adc5. That configuration cannot be used to validate these projected widths.

### Remaining work

* The 3,971 non-record views comprise 2,028 promoted constant-offset SRVs, 1,043 promoted CBVs, 345 system SRVs and 555 other views. Across stages, only one promoted SRV and 40 promoted CBV plans have identical register and selector tuples including the SRV read extent. Even these tuples cannot prove identical live bindings. Of the projected 952 tables, 697 hold scratch lists, 190 samplers, 20 UAVs and 45 remaining SRV bundles.
* A prospective alternate ABI could pass a retained host raw descriptor index and aligned byte offset per promoted root SRV. Appending these pairs after each rounded adaptive block, with separate four-word rounding, would add 19,184 payload bytes over 527 states. All fit one 256-byte record by size. The other 43 have no such views. This is a space calculation only. It does not establish any safe reuse. First require exact resource identity, generation, current heap and list ownership, complete bounds for every access including bias, no offset overflow, descriptor lifetime, barriers and unchanged shape. Keep [promoted_srv_gpu](../crates/larp-gpu/src/draw.rs) resolution including zero, short, padded and indirect-epoch behavior. Fall back before selecting a sibling if any proof is unavailable. Count descriptor allocation and extra loads.
* The modeled 570 mesh states have 14 adaptive producer/pixel width combinations and six sums. An all-visible CBV removes the width distinction from b0 alone. Other descriptors, flags, static samplers and PSO state remain. There are 383 distinct pixel sources and 402 distinct pixel-source/producer-width combinations. Cache relocated bytecode only with complete stage and variant identity. Neither width counts nor these combinations measure actual root or PSO changes.

## Limits and next decision

[C02](graphics-root-replay.md) counted 37,285 tables, 34,686 root views and 17,302 constant setters per frame across graphics and compute after suppression. Those counters and stats01's sampled work cannot weight these static populations. The ledgers have no adjacency, command type, value deltas, allocation success or per-command PSO selection. A repeated constant block can cost zero setters. Changed blocks can transmit just a subrange. A newly reserved CBV changes address even when both blocks were equal. Combining two partial updates into one span can transmit the unchanged words between them. None of the totals measures time, GPU traffic, residency, gameplay coverage or native parity.

Compare both shared forms against the same adaptive control. Verify actual final DXIL and signature selection, unmodified fallback and replacement paths, every word after binding and GPU output, including padding boundaries, changing signatures, rejected reservations and repeated identical inputs. Collect fresh and suppressed setter counts, changed DWORDs, payload and reservation bytes, peak list lifetime and PSO costs separately. Time independent CPU and GPU replays with matched output and later use counterbalanced gameplay and visual checks. Prefer the smaller signature only if the total observed costs justify it.
