# Discovery01 startup and cache identity

**Excluded from performance and fidelity evidence.** The 16 December 2026 render02 diagnostic stopped before the compiled pipeline queue drained. Its last host sample at 01:02:02 UTC still showed 86,752 being made. Exit status zero coexists with an operator stop in `INVALID.txt`. No completed gameplay or startup timing can be inferred.

## Why the copied seed was cold

Discovery01 used the compiler control configuration. None of the [shader switches](../crates/larp-shader/src/lib.rs) were set in either recorded environment. The seven compiler settings in the planned render02 B arm were absent. Both hosts used NVIDIA wave 32 and a million view slots with the same 606,782 title limit. Both requested the same screen effects.

| Archived run | C02 | Discovery01 |
|---|---:|---:|
| Build | c5a200bb2360-lab-20261215221943 | 76a5e20c61e2-lab-20261216005332 |
| Hashed source files including shader_cache.rs | 53 | 58 |
| Hashed switch names including unset ones | 59 | 65 |
| Compatible manifest entries loaded | 87,870 | 0 |
| Historical creations queued | 83,501 | 83,499 |
| Quad-mask variants queued | 7,051 | 7,051 |
| Drawn preloads | 1,481 | 1,453 |
| Catalog shaders | 19,044 | 19,044 |
| Missing containers | 0 | 0 |

C02 reached its startup checkpoint with 6,912 shader hits, zero misses, 11,392 loads with a blob and zero host creations without one. Discovery01 did not reach that checkpoint. The C02 run had a slightly longer history. Its counts give context only.

[Shader cache construction](../crates/larp-gpu/src/shader_cache.rs) hashes normalized source, host decisions, every registered switch name and value, and the optimization mask. The compiler digest changed even on the default path. The independently reconstructed hashes are

| Snapshot | BLAKE3 compiler digest |
|---|---|
| C02 | `72551d8ee738f92ebe9dbd78951c60d6f03a7fb81f89df22f742f0d21c629bdf` |
| Discovery01 | `20a91d642ab0f4948c7f99028ffbb706e715a31bfc3639d9d5dd272821a0c0d7` |

The new compiler registered dense user data, indexed SRVs, mesh final indices, mesh early counts, mesh scheduling and packed records. Existing sources including lowering, the optimizer and shader cache implementation also changed. VSH5 binds a complete entry to its requested key. Do not copy records to a new name or recompute their digest to bypass invalidation.

The [warm manifest](../crates/larp-gpu/src/pipeline/manifest.rs) independently keys the executable, absolute blob directory, device and translation decisions, effects, diagnostics, shader replacements, samplers, runtime module paths and bytes, and relevant environment. Discovery01 deliberately omitted old manifests. A copied old manifest would also fail the new identity. [Host blob names](../crates/larp-gpu/src/pipeline/blobs.rs) hash the actual kind, serialized root, bytecode and state. Without a matching manifest the [pipeline worker](../crates/larp-gpu/src/pipeline/make.rs) must reconstruct even a warm-only description to discover its blob name. Compute and retained PSOs still need ordinary construction. These are distinct cache layers.

## Static evidence from the stopped run

* All 22,464 seed shader filenames remain. Discovery01 added 2,570. The independent check below matches 2,447 of these additions through the four known variant names and the all-zero per-program rule digest. All 2,385 ordinary and 62 replacement-base matches verified both key-bound trailers and had byte-identical VSH5 bodies. The remaining 123 are **unresolved**. The check makes no claim about them or unvisited permutations.
* Both inventories have the same 80,325 PSO blob names. The seed manifest has 87,868 mappings. Discovery01's partial manifest, written at 01:00:47 UTC, has 1,676. Both sorted manifests passed header, identity filename and BLAKE3 checks. All 1,676 mappings agree with the seed and name present blobs. This checks names and mappings only. Payload integrity and actual driver acceptance require separate checks.
* [Creation records](../crates/larp-gpu/src/pipeline/created.rs) contain 83,499 distinct raw bodies. Graphics streams occur on 55,962 vertex plus pixel, 21,853 mesh plus pixel, 2,957 mesh-only and 45 vertex-only rows. The [earlier resolved catalog](windows-pipeline-anticipation.md) also reported 80,817 distinct base graphics keys. All 2,682 compute-only bodies occupy 11 bytes and have no graphics state. The 19,044 container digest prefixes are unique, have one stage each and exactly cover the referenced names.
* The 1,505 distinct graphics state byte strings have 13 lengths from 560 to 825 bytes. The ordered subobjects, written as kind/payload bytes, are 8/332, 9/4, 10/44, 21/60, 17/12, optional 12/40–257, 14/4, 15/36 and 16/4. Input layouts occur in 51,029 records, with 29,788 lacking one. These counts characterize this private seed only.
* All 1,453 drawn history lines are unique. Comparing with the archived `seed-catalog.tsv` gives 1,323 direct graphics keys and 130 exact masked keys. Each of the 130 distinct quad history entries also occurs as a directly drawn graphics key. The check derives masked keys with the runtime BLAKE3 rule.

## Safe reacquisition

Warm each configuration in an isolated, final cache path under the **same staged executable** as its subsequent runs. Keep the frozen seed, stopped run and original history unchanged. Use a separate copy per configuration and retain the same hardware adapter, runtime modules, replacement pack, settings, sampler policy and relevant environment. Recompute under each identity. A new binary or changed cache path can require another manifest.

Use the normal full historical listing, shader selection and PSO creation path offline. Include compute, immutable graphics states, exact stage order, replacements, stripped and unpromoted choices, masked variants and original retry behavior. Reproduce mask expansion by target sets. The 130 quad history entries alone miss most of the 7,051 queued mask variants. Existing [prepare-shaders](../apps/larp/src/translate/prepare.rs) warms individual translations and can check stub pairs. The archived [ranked pipeline command](../crates/larp-gpu/src/pipeline/make/metal_prepare.rs) requires macOS hardware. Neither established a complete Windows warmup.

Require complete parsing, producer success, worker completion, successful blob publication and an atomic manifest flush. Validate that all four history files remain byte-identical. Reopen under the same identity, verify mappings and check misses, refusals, damage, skipped shaders and pending writes. Keep any failures explicit. No offline warmup or relaunch was performed for this analysis.

## Reproduce the static check

The following read-only Python uses the original private source snapshots, recorded environments and immutable seed and Discovery01 inventories under `$HOME\PuffinLab`. Run from the repository root in PowerShell with the lab interpreter and `blake3`. The byte scanner and packed settings apply to these two archived Windows builds. The fields after the source digest are loop limit, heap and title limits, wave-32 flag, maximum wave width, host float bits, NVIDIA flag, switch list and optimization mask. The catalog check uses the ordinary non-diagnostic rule domain only. It prints aggregate counts and hashes without listing payloads.

```powershell
$doc = Get-Content -Raw docs/windows-discovery-startup.md
$code = [regex]::Match($doc, '(?ms)^```python\r?\n(.*?)\r?\n```').Groups[1].Value
if (!$code) { throw 'Missing static check' }
$code | & "$HOME\PuffinLab\venv\Scripts\python.exe" -IB -
```

```python
from collections import Counter
from hashlib import sha256
from pathlib import Path
from blake3 import blake3
import json, os, re, struct

lab = Path.home() / "PuffinLab"
seed = lab / "seed/cache"
trial = lab / "variants/render02/cache-discovery"

def normalized(data):
    # Mirror the simple byte scanner embedded in both recorded builds.
    out = bytearray()
    i = depth = quote = 0
    def space():
        if out and out[-1] != 32:
            out.append(32)
    while i < len(data):
        ch = data[i]
        pair = data[i:i+2]
        if depth:
            if pair == b"/*":
                depth += 1
            elif pair == b"*/":
                depth -= 1
                if not depth:
                    space()
            else:
                i += 1
                continue
            i += 2
            continue
        if quote:
            out.append(ch)
            if ch == 92 and i+1 < len(data):
                i += 1
                out.append(data[i])
            elif ch == quote:
                quote = 0
        elif pair == b"//":
            end = data.find(b"\n", i)
            i = len(data) if end < 0 else end
            continue
        elif pair == b"/*":
            depth = 1
            i += 2
            continue
        elif ch in (9, 10, 12, 13, 32):
            space()
        else:
            if ch == 34 or (ch == 39 and i+2 < len(data) and (data[i+1] == 92 or data[i+2] == 39)):
                quote = ch
            out.append(ch)
        i += 1
    return out.rstrip(b" ")

def compiler(source, run):
    root = lab / source / "crates/larp-shader/src"
    lib = (root/"lib.rs").read_text(encoding="utf8")
    files = re.findall(r'include_str!\("([^"]+)"\)', lib.split("pub fn sources()", 1)[1].split("\n}", 1)[0])
    files.append("../../larp-gpu/src/shader_cache.rs")
    switches = re.findall(r'"(LARP_\w+)"', lib.split("pub const SWITCHES", 1)[1].split("];", 1)[0])
    env = json.loads((lab/"runs"/run/"run.json").read_text(encoding="utf-8-sig"))["env"]
    assert not set(switches).intersection(env)
    digest = blake3()
    for file in files:
        raw = normalized((root/file).read_bytes())
        digest.update(struct.pack("<Q", len(raw)))
        digest.update(raw)
    digest.update(struct.pack("<III?II?", 1 << 20, 999999, 606782, True, 32, 0, True))
    for name in switches:
        digest.update(name.encode() + b"=\0")
    digest.update(struct.pack("<I", 32767))
    print(run, len(files), len(switches), digest.hexdigest())
    return digest.digest()

old = compiler("candidate-src", "C02")
new = compiler("variants/render02/src", "Discovery01")

def names(folder, width):
    return {d.name + s.name for d in os.scandir(folder) if len(d.name) == 2 and d.is_dir()
            for s in os.scandir(d.path) if len(s.name) == width-2 and s.is_file()}

def pairs(folder):
    path, = (folder/"pipelines/blobs").glob("warm-manifest-v2-*.bin")
    d = path.read_bytes()
    assert d[:8] == b"VICMAN02" and d[8:40].hex() == path.stem[-64:]
    assert len(d) % 32 == 8 and blake3(d[:-32]).digest() == d[-32:]
    records = [(d[i:i+16], d[i+16:i+32]) for i in range(40, len(d)-32, 32)]
    assert len(records) == len(dict(records)) and sorted(records) == records
    return dict(records)

base, partial = pairs(seed), pairs(trial)
blobs = names(seed/"pipelines/blobs", 32)
assert blobs == names(trial/"pipelines/blobs", 32)
assert all(base.get(k) == v and v.hex() in blobs for k, v in partial.items())
print("manifests, blob names", len(base), len(partial), len(blobs))
a, b = names(seed/"shaders", 64), names(trial/"shaders", 64)
assert a <= b
print("shader names", len(a), len(b), len(b-a))

def key(raw, build, variant):
    prefix = variant.encode() + b"\0" + struct.pack("<I", 2) + build
    return blake3(prefix + b"\1\0" + bytes(32) + raw).hexdigest()

def read(folder, name):
    d = (folder/"shaders"/name[:2]/name[2:]).read_bytes()
    assert d[:4] == b"VSH5" and blake3(bytes.fromhex(name) + d[:-32]).digest() == d[-32:]
    return d[:-32]

def history(file, tag):
    with (seed/"pipelines"/file).open("rb") as src:
        assert src.read(8) == tag
        while header := src.read(4):
            size = int.from_bytes(header, "little")
            assert len(header) == 4 and 0 < size < 16*1024**2
            raw = src.read(size)
            assert len(raw) == size
            yield raw

combos, order, sizes = Counter(), Counter(), {}
shaders, streams, bodies = {}, set(), set()
for raw in history("created-pipelines.bin", b"VICPSOS1"):
    assert raw not in bodies
    bodies.add(raw)
    ids = []
    pos = 1
    for _ in range(raw[0]):
        stage, name = struct.unpack_from("<BQ", raw, pos)
        pos += 9
        ids.append(stage)
        assert shaders.setdefault(name, stage) == stage
    state = raw[pos]
    pos += 1
    combos[tuple(ids), state] += 1
    if not state:
        assert ids == [5] and pos == len(raw) == 11
        continue
    assert state == 1
    streams.add(raw[pos:])
    sequence = []
    while pos < len(raw):
        kind, length = struct.unpack_from("<II", raw, pos)
        pos += 8 + length
        assert pos <= len(raw)
        sequence.append(kind)
        sizes.setdefault(kind, set()).add(length)
    order[tuple(sequence)] += 1
print("unique raw bodies, streams", len(bodies), len(streams), combos)
print("stream bytes", sorted(set(map(len, streams))))
print("subobject order and bytes", order, sizes)

tally = Counter()
seen, names_used = set(), set()
for raw in history("created-shaders.bin", b"VICPSHD1"):
    tag = int(blake3(raw).hexdigest()[:16], 16)
    assert tag not in names_used
    names_used.add(tag)
    for variant in ("shader.dxil", "shader-quad-mask.dxil", "shader-replace-base.dxil",
                    "shader-quad-mask-lean.dxil"):
        name = key(raw, new, variant)
        if name not in b or name in a or name in seen:
            continue
        seen.add(name)
        original = key(raw, old, variant)
        body = read(trial, name)
        same = original in a and read(seed, original) == body
        tally[variant, "same" if same else "different or missing"] += 1
assert names_used == shaders.keys() and len(seen) > 0
print("records, covered, unresolved", len(names_used), len(seen), len(b-a)-len(seen), tally)

catalog = (lab/"seed-catalog.tsv").read_bytes()
assert sha256(catalog).hexdigest() == "a08fd58342a544a492b8b2dc1cf6c89ee86b61aead885c8becb0239b08b38ef2"
graphics = {line.split("\t")[1] for line in catalog.decode().splitlines()[1:-1]}
drawn = (seed/"pipelines/drawn-pipelines.txt").read_text().splitlines()
quads = (seed/"pipelines/quad-pipelines.txt").read_text().splitlines()
masked = {blake3((base + " quad mask").encode()).hexdigest()[:32] for base in quads}
assert len(drawn) == len(set(drawn)) and len(quads) == len(set(quads))
assert set(quads) <= graphics & set(drawn) and set(drawn) - graphics == masked
print("base graphics, drawn bases, drawn variants", len(graphics), len(set(drawn) & graphics), len(masked))
```
