"""Read-only Windows prepare-history gate. Neither invokes a process nor grants a score.

Call before() on a fresh clone and retain its receipt outside the clone. Call
after() with that receipt and the actual subprocess outputs. Only a full,
successful, independently checked publication can be launch_eligible.
"""
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import stat
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_anticipation as anticipation
import translation_indexed_srvs as shaders
import translation_link_candidates as streams
import translation_variants as v
from translation_variants import require


# Frozen seed, catalog, private profile and active NVIDIA replacements. Review
# any change against a new trusted capture. Never learn these from the candidate.
PINS = dict(
    history="33bca4cd8835fb264837cb22e298645ce1cf3d404088671f351290e74b57d0e7",
    manifest="5b0a8b93b29a00d38de558ec774977378aa8359b155c5c468a5918836c088d59",
    catalog="a08fd58342a544a492b8b2dc1cf6c89ee86b61aead885c8becb0239b08b38ef2",
    settings="26a9cb7de933787487bf8f4b5da7db99539a6041a68b54ee79be7eac3e8b8e0d",
    pack="7921d6a7f0a1bc4b8914b155374483b629443c90e34c9e4b6a842661f44a51f6",
    replacements="37f6915524ab4a177dd1d7afd3ccc803b33abcdb6d044e5a8cba75d33b0836a1",
    usable=95, matching=94,
)
CLASSES = ("compute", "vertex", "mesh", "vertex_quad", "mesh_quad")
HEX = "[a-f0-9]{32}"
CAPS = (128, 512, 16, 16)
SWITCHES = v.SWITCHES
RECORDS = "LARP_DRAW_RECORDS"
BATCH = "LARP_MESH_BATCH"
# Chosen render04 experiment only. SHA-256 of the sorted MS allowlist
# and of the frozen mapping from all twelve matching nonquad PSO keys
# to [mesh, pixel]. Five distinct pairs share those three mesh hashes.
PILOT_MESHES = "412cca5ea001e0337072f8f05982e9fd03abae5be72703fb76008a0f7d5a9f69"
PILOT_PAIRS = "324753a1ba0e1b7b6acff303c673cd123b5affa70481888165829477eac2cd3b"
PILOT_STATES = "0d7be1f3cd4eda40025bf3691d2e5cfa69ce7f58c1e754788b317f5c140305ee"
# Independent mesh-batch-driver-03 receipt. Three exact pairs, eight
# ordinary PSOs. Pin selection and the full key-to-pair map even for smoke.
BATCH_PAIRS = "e41ae6b19456a6d16521f94defcb451ed7f63a2410b6bc03991f54d2591c2123"
BATCH_STATES = "8ccdf79dcc2e87a335de25cff1d79ffc3dfc51a218f093ce2460299675aa7f32"


def batch_pairs(value):
    """Only explicit, canonical, nonempty MS+PS allowlists."""
    require(isinstance(value, str) and value, "missing batch pairs")
    pairs = value.split(",")
    require(all(re.fullmatch(r"[a-f0-9]{16}\+[a-f0-9]{16}", pair) for pair in pairs)
            and pairs == sorted(set(pairs)), "invalid or noncanonical mesh batch pairs")
    return frozenset(pairs)


def supported_switch(key, value):
    """Offline preparation only. Host siblings change blob_env, not the shader key."""
    if key in (RECORDS, BATCH):
        try:
            (batch_pairs if key == BATCH else v.draw_records)(value)
        except ValueError:
            return False
        return True
    return value in SWITCHES.get(key, ())


def b3(data=b""):
    from blake3 import blake3
    return blake3(data)


def file_hash(path):
    h = b3()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def plain(path, directory=False):
    s = path.lstat()
    require(not getattr(s, "st_file_attributes", 0) & 0x400 and
            (stat.S_ISDIR(s.st_mode) if directory else stat.S_ISREG(s.st_mode) and s.st_nlink == 1),
            f"linked or unexpected path {path}")
    return s.st_size


def root(path):
    require(path.is_absolute() and path.resolve(strict=True) == path, f"redirected path {path}")
    for p in (path, *path.parents):
        plain(p, True)


def inventory(base):
    result = {}
    for current, directories, files in os.walk(base, followlinks=False, onerror=raise_io):
        for name in directories:
            plain(Path(current) / name, True)
        for name in files:
            path = Path(current) / name
            plain(path)
            result[path.relative_to(base).as_posix()] = v.digest(path)
    return result


def raise_io(error):
    raise error


def ledger(cache):
    directory = cache / "pipelines"
    plain(directory, True)
    require({p.name for p in directory.iterdir()} == {*v.HISTORY, "blobs"}, "unexpected pipeline ledger")
    proof = {}
    for name, mib in zip(v.HISTORY, CAPS):
        path = directory / name
        require(0 < plain(path) <= mib << 20, f"invalid ledger size {name}")
        proof[name] = file_hash(path)
    require(v.fingerprint(proof) == PINS["history"], "changed ledger or untrusted seed")
    return proof


def publication(cache, expected):
    folder = cache / "pipelines/blobs"
    plain(folder, True)
    files = [p for p in folder.iterdir() if not re.fullmatch("[0-9a-f]{2}", p.name)]
    require(len(files) == int(expected), "missing, stale or unexpected manifest")
    if not expected:
        return None, {}
    path, = files
    require(104 <= plain(path) <= 72 + 400_000 * 32, "invalid manifest length")
    data = path.read_bytes()
    info, pairs = v.manifest(data)
    require(path.name == f"warm-manifest-v2-{info['identity']}.bin", "manifest filename mismatch")
    return {**info, "blake3": b3(data).hexdigest()}, {k.hex(): n.hex() for k, n in pairs.items()}


def shards(cache, driver, validate):
    """Inherit the trusted seed's exact names, sizes and embedded digests.
    Independently verify all candidate bytes both before and after execution.
    """
    folder = cache / ("pipelines/blobs" if driver else "shaders")
    plain(folder, True)

    def scan(shard):
        if driver and re.fullmatch(r"warm-manifest-v2-[0-9a-f]{64}\.bin", shard.name):
            return {}  # separately checked by publication()
        require(re.fullmatch("[0-9a-f]{2}", shard.name), f"invalid shard {shard}")
        plain(shard, True)
        result = {}
        for path in shard.iterdir():
            name = shard.name + path.name
            size = plain(path)
            require(32 < size <= (512 << 20 if driver else shaders.MAX_ENTRY)
                    and re.fullmatch(HEX if driver else v.HEX, name) and name not in result,
                    f"unexpected cache entry {path}")
            with path.open("rb") as f:
                if driver:
                    tag, length, check = struct.unpack("<8sQ16s", f.read(32))
                    require(tag == b"VICBLOB1" and length == size - 32, f"bad driver header {name}")
                    if validate:
                        h = b3()
                        while f.tell() < size:
                            chunk = f.read(min(size - f.tell(), 1 << 20))
                            require(chunk, f"truncated driver payload {name}")
                            h.update(chunk)
                        require(h.digest()[:16] == check and not f.read(1), f"bad driver payload {name}")
                elif validate:
                    data = f.read()
                    shaders.verify(data, bytes.fromhex(name))
                    check = data[-32:]
                else:
                    require(f.read(4) == b"VSH5", "unexpected shader format")
                    f.seek(-32, 2)
                    check = f.read()
            result[name] = (size, check.hex())
        return result

    # Do not interleave the offline audit with measurements. The frozen cache
    # has more than 100k small files. Keep a bound on simultaneous readers.
    result = {}
    with ThreadPoolExecutor(max_workers=6) as workers:
        for group in workers.map(scan, folder.iterdir()):
            result.update(group)
    require(result, f"empty cache {folder}")
    return result


def quad(base):
    return b3(f"{base} quad mask".encode()).hexdigest()[:32]


def targets(data):
    parts = {}
    while data:
        require(len(data) >= 8, "truncated subobject")
        kind, n = struct.unpack_from("<II", data)
        require(kind not in parts and 0 < n <= len(data) - 8, "invalid subobject")
        parts[kind], data = data[8:8+n], data[8+n:]
    require(len(parts.get(15, b"")) == 36 and len(parts.get(16, b"")) == 4, "missing formats")
    formats = struct.unpack("<10I", parts[15] + parts[16])
    require(formats[8] <= 8, "too many render targets")
    return tuple({118: 45, 119: 46, 120: 47}.get(x, x) for x in formats)


def expand(groups, masks, published):
    # Match the frozen hardware's coverage. Only three optional render target
    # substitutions exist. No fallback is permitted on the depth format.
    require(masks <= groups.keys(), "unresolved quad history")
    options = ((86, 28), (115, 28), (67, 10))
    distinct = set(groups.values())
    for combination in range(8):
        table = dict(pair for i, pair in enumerate(options) if combination & (1 << i))
        lookup = {s: tuple(table.get(x, x) for x in s[:8]) + s[8:] for s in distinct}
        requested = {lookup[groups[k]] for k in masks}
        expanded = {k for k, t in groups.items() if lookup[t] in requested}
        if groups.keys() | {quad(k) for k in expanded} == published:
            return expanded
    raise ValueError("frozen manifest disagrees with base or quad target expansion")


def census(seed, catalog, published):
    """Use a frozen resolved graphics catalog. Rebuild compute and quad keys."""
    directory = seed / "pipelines"
    plain(catalog)
    require(v.digest(catalog) == PINS["catalog"], "untrusted graphics catalog")
    with catalog.open(encoding="ascii") as f:
        rows, footer = anticipation.catalog(iter(f))
    graphics = {r.index: r for r in rows}

    def keys(name):
        lines = (directory / name).read_bytes().decode("ascii").splitlines()
        require(len(set(lines)) == len(lines) and all(re.fullmatch(HEX, line) for line in lines),
                "invalid or repeated ledger key")
        return set(lines)

    drawn, masks = map(keys, v.HISTORY[2:])
    containers = {}
    for data in streams.records(directory / v.HISTORY[1], b"VICPSHD1"):
        short = b3(data).hexdigest()[:16]
        require(short not in containers and data.startswith(b"DXBC"), "ambiguous shader prefix or bad tag")
        containers[short] = None
    groups, base, mesh_pairs = {}, [], {}
    for i, body in enumerate(streams.records(directory / v.HISTORY[0], b"VICPSOS1")):
        pair = streams.pair(body)
        end = 1 + 9 * body[0]
        stages = dict(struct.iter_unpack("<BQ", body[1:end]))
        for stage, h in stages.items():
            name = f"{h:016x}"
            require(name in containers and containers[name] in (None, stage), "unresolved shader or stage alias")
            containers[name] = stage
        if not body[end]:
            require(stages.keys() == {5} and i not in graphics, "compute catalog mismatch")
            base.append((b3(f"compute{stages[5]:016x}".encode()).hexdigest()[:32], "compute"))
            continue
        require(stages.keys() in ({0}, {7}, {0, 1}, {1, 7}) and i in graphics, "graphics catalog mismatch")
        row = graphics[i]
        require(row.known == (row.key in drawn or row.key in masks or quad(row.key) in drawn),
                "drawn history disagrees with graphics catalog")
        groups[row.key] = targets(body[end+1:])
        if pair is not None:
            mesh_pairs[row.key] = pair
        base.append((row.key, "mesh" if 7 in stages else "vertex"))
    require(None not in containers.values() and
            footer == dict(records=len(base), keys=len(groups), draws=len(drawn), masks=len(masks)),
            "incomplete creation census")
    expanded = expand(groups, masks, published.keys())
    work = []
    for key, kind in base:
        work.append((key, kind))
        if key in expanded:
            work.append((quad(key), kind + "_quad"))
    require(len(dict(work)) == len(work) and drawn <= dict(work).keys(), "ambiguous or missing title key")
    counts = dict(records=len(base), compute=len(base)-len(groups), graphics=len(groups),
                  containers=len(containers), drawn=len(drawn), quad_keys=len(masks))
    return counts, work, mesh_pairs


def select(work, limit):
    if limit is None:
        return work
    first = {}
    for k, kind in work:
        first.setdefault(kind, k)
    picks = [(first[c], c) for c in CLASSES if c in first]
    return (picks + [(k, c) for k, c in work if k != first[c]])[:limit]


def options(argv, env):
    require(all(isinstance(a, str) for a in argv) and len(argv) >= 8 and argv[1] == "prepare-history"
            and argv.count("--warm") == 1, "expected prepare-history --warm")
    flags = [a for a in argv[2:] if a != "--warm"]
    options = v.unique(list(zip(flags[::2], flags[1::2])))
    required = {"--private-cache", "--settings", "--jobs"}
    require(len(flags) == 2 * len(options) and options.keys() in (required, required | {"--limit"}),
            "ambiguous prepare-history arguments")
    exe, cache, settings = map(Path, (argv[0], options["--private-cache"], options["--settings"]))
    stage = exe.parent
    jobs = int(options["--jobs"])
    limit = int(options["--limit"]) if "--limit" in options else None
    require(1 <= jobs <= 16 and (limit is None or 1 <= limit <= 32), "unsupported job or smoke count")
    require(exe.name == "puffin.exe" and settings.name == "settings.ini", "unexpected inputs")
    for path in (cache, stage, settings.parent):
        root(path)
    plain(settings)
    actual = {k: val for k, val in env.items() if k.upper().startswith(("LARP_", "PUFFIN_", "VKD3D_", "RUST_LOG"))}
    expected = {"LARP_" + k: val for k, val in v.PROFILE.items()}
    expected.update({"LARP_" + k: str(stage / rel) for k, rel in v.ASSETS.items()})
    expected.update(LARP_DATA_DIR=str(settings.parent), LARP_CACHE_DIR=str(cache), LARP_MEM_LOG="1")
    for key in ("LARP_GAME_DIR", "LARP_MNK_BINDINGS"):
        if key in actual:
            require(Path(actual[key]).is_absolute(), "nonabsolute path")
            expected[key] = actual[key]
    treatment = {k: val for k, val in actual.items() if supported_switch(k, val)}
    require(actual == {**expected, **treatment} and
            not (BATCH in treatment and RECORDS in treatment) and
            ("LARP_INDEXED_SRVS" not in treatment or "LARP_DENSE_USER_DATA" in treatment) and
            ("LARP_HOT_TABLES" not in treatment or treatment.get("LARP_INDEXED_SRVS") == "adaptive"),
            "unexpected profile or experiment")
    return exe, cache, settings, jobs, limit, actual


def source_settings(stage, env):
    # Follow the frozen source's ordered declarations, never the launcher's
    # list of expected non-default flags. Absent switch names also contribute.
    source = stage.parent / "src"
    if not source.is_dir():
        source = Path(__file__).resolve().parents[1]
    gpu = source / "crates/larp-gpu/src/pipeline/manifest.rs"
    shader = source / "crates/larp-shader/src/lib.rs"

    def names(path, label):
        text = re.sub(r"//[^\n]*", "", path.read_text(encoding="utf-8"))
        section = text.split("const " + label + ":", 1)[1].split("];", 1)[0].split("=", 1)[1]
        items = re.findall(r'"([A-Z0-9_]+)"', section)
        require(items and len(items) == section.count('"') / 2 and len(items) == len(set(items)),
                "unrecognized switch declaration")
        return items

    ignored = {*names(gpu, "RUNTIME_ONLY"), "LARP_AMD_FAST_FP"}
    prefixes = tuple(names(gpu, "RUNTIME_ONLY_PREFIXES"))
    switches = names(shader, "SWITCHES")
    require(env.keys() & SWITCHES.keys() <= set(switches), "experiment missing from staged shader switches")
    # Native RTX 5070 Ti, replay without diagnostics, no device fallback.
    h = b3(struct.pack("<IIIBIIBI", 1 << 20, 999999, 606782, 1, 32, 0, 1, 32767))
    h.update(word(len(switches)))
    for name in switches:
        h.update(part(name.encode()))
        h.update(b"\1" + part(env[name].encode()) if name in env else b"\0")
    pairs = sorted((k, value) for k, value in env.items() if k not in ignored and not k.startswith(prefixes))
    extras = env.keys() & {RECORDS, BATCH}
    require(len(extras) <= 1, "conflicting supplemental PSO settings")
    for key in extras:
        require(supported_switch(key, env[key]) and key not in switches and key not in SWITCHES
                and key in dict(pairs), f"{key} must be a manifest-specific host setting")
    return dict(translation=h.hexdigest(), source=[v.digest(gpu), v.digest(shader)], blob_env=dict(pairs))


def word(n):
    return struct.pack("<Q", n)


def part(data):
    return word(len(data)) + data


def modules(stage, env):
    system, = (Path(val) for k, val in env.items() if k.upper() == "SYSTEMROOT")
    require(system.is_absolute(), "missing Windows system folder")
    return (system / "System32/d3d12.dll", stage / "D3D12/D3D12Core.dll")


def configuration(exe, settings, env, active):
    stage = exe.parent
    files = inventory(stage)
    require(files.get(exe.name) and v.digest(settings) == PINS["settings"]
            and v.fingerprint(inventory(stage / "shader-replace")) == PINS["pack"],
            "stale executable, settings or replacement pack")
    return dict(stage=v.fingerprint(files), exe=file_hash(exe), settings=file_hash(settings),
                module_hashes=[file_hash(p) for p in modules(stage, env)],
                **source_settings(stage, active))


def verify_identity(baseline, env, exe, cache, raw):
    config = baseline["config"]
    parts = dict(zip(("translation", "postfx", "replacements", "samplers", "d3d12", "core"), raw, strict=True))
    require(parts["translation"].hex() == config["translation"] and
            parts["postfx"] == bytes([0, 0, 1, 0]) and parts["replacements"].hex() == PINS["replacements"]
            and parts["samplers"] == b"title places", "wrong compiler, effect, replacement or sampler identity")
    for key, path, digest in zip(("d3d12", "core"), modules(exe.parent, env), config["module_hashes"]):
        prefix = (path.name + ": ").encode()
        data = parts[key]
        require(data.startswith(prefix) and data.endswith(b"\1" + bytes.fromhex(digest))
                and Path(data[len(prefix):-33].decode()) == path, f"unexpected loaded module {key}")
    pairs = sorted(config["blob_env"].items())
    values = [b"warm-manifest-v2", str(cache / "pipelines/blobs").encode(), bytes.fromhex(config["exe"]),
              parts["translation"], parts["postfx"], b"\0", parts["replacements"], parts["samplers"],
              parts["d3d12"], parts["core"], word(len(pairs))]
    for key, value in pairs:
        values.extend([key.encode(), value.encode()])
    return b3(b"".join(map(part, values))).hexdigest()


def check(seed, catalog, env, argv, post):
    seed, catalog = Path(seed), Path(catalog)
    root(seed)
    exe, cache, settings, jobs, limit, active = options(argv, env)
    for other in (seed, exe.parent, settings.parent, catalog):
        require(not (other.is_relative_to(cache) or cache.is_relative_to(other)), "cache aliases input")
    proof = ledger(seed)
    require(proof == ledger(cache), "different ledgers")
    frozen, original = publication(seed, True)
    require(frozen["sha256"] == PINS["manifest"], "unexpected seed manifest")
    counts, work, mesh_pairs = census(seed, catalog, original)
    selected = select(work, limit)
    eligible = {}
    if RECORDS in active or BATCH in active:
        batch = BATCH in active
        targets = batch_pairs(active[BATCH]) if batch else v.draw_records(active[RECORDS])[1]
        paired = batch or "+" in active[RECORDS]
        labels = {k: "+".join(pair) if paired else pair[0] for k, pair in mesh_pairs.items()}
        require(targets <= set(labels.values()), "requested mesh or pair absent from MS+PS history")
        if batch and v.fingerprint(sorted(targets)) == BATCH_PAIRS:
            matched = {k: pair for k, pair in mesh_pairs.items() if labels[k] in targets}
            require(v.fingerprint(matched) == BATCH_STATES, "wrong mesh batch state cohort")
        elif not batch and v.fingerprint(sorted(targets)) in (PILOT_MESHES, PILOT_PAIRS):
            matched = {k: pair for k, pair in mesh_pairs.items() if labels[k] in targets}
            require(v.fingerprint(matched) == PILOT_STATES, "wrong render04 mesh/pixel state cohort")
        # Start with the selected *jobs*. In particular, never authorize
        # their quad siblings, unselected smoke jobs or single-stage meshes.
        eligible = {k: labels[k] for k, kind in selected
                    if kind == "mesh" and k in labels and (not targets or labels[k] in targets)}
    cfg = configuration(exe, settings, env, active)
    published, graphics = publication(cache, post and limit is None)
    base = dict(version=1, command=v.fingerprint(argv), profile=v.fingerprint(active), pins=v.fingerprint(PINS),
                seed=str(seed), catalog=str(catalog), history=proof, config=cfg, counts=counts, jobs=len(work),
                classes=dict(Counter(kind for _, kind in work)), selected=len(selected), limit=limit,
                launch_eligible=False)
    if RECORDS in active:
        base["record_states_sha256"] = v.fingerprint({k: mesh_pairs[k] for k in eligible})
    if BATCH in active:
        base["batch_states_sha256"] = v.fingerprint({k: mesh_pairs[k] for k in eligible})
    update = {}
    for driver in (True, False):
        kind = "blobs" if driver else "shaders"
        expected = shards(seed, driver, False)
        actual = shards(cache, driver, True)
        if driver:
            require(set(original.values()) <= expected.keys(), "missing seed graphics blobs")
        require(expected.items() <= actual.items(), f"missing or changed inherited {kind}")
        new = actual.keys() - expected.keys()
        require(post or not new, f"nonempty added {kind} before start")
        base[kind] = dict(count=len(expected), digest=v.fingerprint(expected))
        update[kind] = dict(count=len(actual), added=len(new), digest=v.fingerprint(actual))
        if driver:
            all_names, added = actual.keys(), new
        else:
            update[kind]["keys_blake3"] = b3("".join(k + "\n" for k in sorted(new)).encode()).hexdigest()
            update[kind]["entries_blake3"] = mapping({k: actual[k][1] for k in new})
    return base, selected, original, published, graphics, all_names, added, update, eligible


def before(seed, catalog, env, argv):
    """Persist this JSON-safe receipt outside either cache before child creation."""
    return check(seed, catalog, env, argv, False)[0]


WRITER = ("shader_hits", "shader_misses", "shader_store_failures", "loaded_with_blob", "made_without",
          "no_entry", "damaged", "refused", "written", "pending_writes", "write_failed", "no_blob_from_host",
          "not_kept_no_room")


def mapping(pairs):
    return b3("".join(f"{k}\t{n}\n" for k, n in sorted(pairs.items())).encode()).hexdigest()


def supplementals(read, spec, eligible, graphics, ordinary, count, smoke, *, batch=False):
    """Verify per-creation coverage separately from deduplicated files."""
    mode, targets = ("batch", batch_pairs(spec)) if batch else v.draw_records(spec)
    raw = mode in v.RAW_RECORD_MODES
    require(0 <= count <= len(eligible) * (2 if raw else 1), "impossible supplemental creation count")
    if batch:
        # Even smoke must cover every selected nonquad job. An empty
        # intersection is possible only for a bounded smoke selection.
        covered = set(eligible.values())
        require(count == len(eligible) and covered <= targets and (smoke or targets == covered),
                "incomplete mesh batch coverage")
    previous = None
    digest = b3()
    rows = {"batch": {}} if batch else {"record": {}, "raw": {}}
    roles = "|".join(rows)
    for _ in range(count):
        key, role, name = read(fr"supplemental_mapping=({HEX})\t({roles})\t({HEX})")
        require(previous is None or previous < (key, role), "duplicate or unsorted host PSO mapping")
        require(key in eligible and key in graphics and name not in ordinary,
                "unselected or aliased host PSO")
        previous = key, role
        rows[role][key] = name
        digest.update(f"{key}\t{role}\t{name}\n".encode("ascii"))
    value = digest.hexdigest()
    read(fr"supplemental_count={count} supplemental_blake3={value}")
    if batch:
        require(rows["batch"].keys() == eligible.keys(), "wrong mesh batch states")
        names = set(rows["batch"].values())
        hits = Counter(eligible.values())
        return names, dict(count=count, blake3=value, mode=mode, candidates=len(eligible),
                           batch=len(rows["batch"]), record=0, raw=0, distinct_driver_names=len(names),
                           by_mesh={h: {"batch": hits[h]} for h in sorted(targets)})
    records, projected = rows["record"], rows["raw"]
    require((raw or not projected) and projected.keys() <= records.keys(),
            "projected PSO without shared record or matching mode")
    names = set(records.values())
    require(names.isdisjoint(projected.values()), "projected PSO aliases a shared record")
    names.update(projected.values())
    if not smoke:
        # A requested mesh can have many states, only some of which admit
        # this ABI. Require an actual PSO of the requested kind for each
        # explicit hash, without treating ineligible states as covered.
        jobs = projected if raw else records
        reached = {eligible[k] for k in jobs}
        require(reached and targets <= reached, "missing requested host PSO coverage")
        if v.fingerprint(sorted(targets)) in (PILOT_MESHES, PILOT_PAIRS):
            require(jobs.keys() == eligible.keys(), "partial render04 host PSO coverage")
    info = dict(count=count, blake3=value, mode=mode, candidates=len(eligible),
                record=len(records), raw=len(projected), distinct_driver_names=len(names))
    if targets:
        counts = {role: Counter(eligible[k] for k in jobs) for role, jobs in rows.items()}
        info["by_mesh"] = {h: {role: hits[h] for role, hits in counts.items()} for h in sorted(targets)}
    return names, info


def reports(lines, argv, env, baseline, selected, published, graphics, all_names, added, shader_entries, eligible):
    exe, cache, settings, jobs, limit, active = options(argv, env)
    require(not any(re.search(r"\bERROR\b|panicked at", line) for line in lines), "process errors")
    device = v.one(lines, "host device: selected hardware adapter")
    require('name="NVIDIA GeForce RTX 5070 Ti" vendor=0x10de device=0x2c05 ' in device
            and "darwin=false rdna2=false" in device, "wrong device")
    folder = v.one(lines, "shader replacements: folder read")
    pack = active["LARP_SHADER_REPLACE"]
    require(f"folder={pack} usable={PINS['usable']} " in folder and folder.endswith(" refused=0"),
            "wrong staged replacement folder")
    effects = v.one(lines, "screen effects left out (F10")
    require(effects.endswith("depth_of_field=false vignette=true dark_edges=true heat_haze=true"),
            "wrong screen effects")
    require("fixed order (NVIDIA)" in v.one(lines, "static samplers: made first"), "unexpected sampler policy")
    evidence = iter(line[8:] for line in lines if line.startswith("history "))

    def read(pattern):
        line = next(evidence, "")
        match = re.fullmatch(pattern, line)
        require(match, f"expected {pattern[:64]} but got {line[:120]}")
        return match.groups()

    def exact(value):
        read(re.escape(value))

    def fields(data):
        return " ".join(f"{k}={n}" for k, n in data.items())

    exact(f"inputs cache={cache} pack={pack} settings_blake3={baseline['config']['settings']}")
    for file in v.HISTORY:
        size = (cache / "pipelines" / file).stat().st_size
        exact(f"file={file} bytes={size} blake3={baseline['history'][file]}")
    exact("checked " + fields(baseline["counts"]))
    exact("adapter view_heap_limit=999999 view_title_limit=606782 wave32=true wave_max=32 "
          f"replacement_blake3={PINS['replacements']}")
    quads = sum(baseline["classes"].get(k, 0) for k in CLASSES[3:])
    exact(f"plan jobs={baseline['jobs']} quad_mask_variants={quads} matching_replacements={PINS['matching']}")
    n = len(selected)
    workers, = read(fr"selected={n} workers=(\d+) smoke={str(limit is not None).lower()}")
    require(1 <= int(workers) <= min(n, jobs), "invalid worker count")
    for i in range(1024, n + 1, 1024):
        read(fr"progress completed={i} of={n} seconds=\d+")
    classes = Counter(kind for _, kind in selected)
    counts = {kind: classes[kind] for kind in CLASSES}
    expected = {k for k, kind in selected if kind != "compute"}
    compute = sorted(k for k, kind in selected if kind == "compute")
    choices = ("replacement_stages", "fallback_stages", "lean_stages")
    pattern = (f"requested={n} accepted={n} {fields(counts)} "
               + " ".join(fr"{k}=(\d+)" for k in choices) + f" run_own=0 reusable_names={len(expected)}")
    stages = dict(zip(choices, map(int, read(pattern))))
    require(max(stages.values()) <= 2*n and (limit or stages["replacement_stages"]), "unexpected stage counts")
    pattern = r"writer unsent=0 CacheSummary \{ " + ", ".join(fr"{k}: (\d+)" for k in WRITER) + r" \}"
    writer = dict(zip(WRITER, map(int, read(pattern))))
    extra = writer["loaded_with_blob"] + writer["made_without"] - n
    require(not any(writer[k] for k in WRITER if k not in (
        "shader_hits", "shader_misses", "loaded_with_blob", "made_without", "no_entry", "written"))
        and (extra == 0 or ((RECORDS in active or BATCH in active) and extra > 0))
        and writer["made_without"] == writer["no_entry"] and writer["no_entry"] >= writer["written"] == len(added),
        "incomplete writer receipts")
    replaced, = read(r"replacements replaced=(\d+) refused=0 untranslated=0")
    misses = writer["shader_misses"]
    unique = shader_entries["added"]
    require(unique <= misses and bool(unique) == bool(misses), "missing or unexpected shader stores")
    exact(f"shader_stores attempts={misses} keys={unique} blake3={shader_entries['keys_blake3']} "
          f"entries_blake3={shader_entries['entries_blake3']}")
    if limit:
        require(not published and not graphics, "smoke must not publish")
        for key in sorted(expected):
            graphics[key], = read(fr"smoke_graphics={key}\t({HEX})")
    require(graphics.keys() == expected, "wrong graphics job set")
    binds = {}
    for key in compute:
        binds[key], = read(fr"compute_mapping={key}\t({HEX})")
        if limit:
            exact(f"smoke_compute={key}")
    compute_mapping = mapping(binds)
    exact(f"compute_mapping_blake3={compute_mapping}")
    compute_keys = b3("".join(k + "\n" for k in compute).encode()).hexdigest()
    pairs = mapping(graphics)
    exact(f"mapping_blake3={pairs} compute_blake3={compute_keys}")
    names = set(graphics.values()) | set(binds.values())
    optional = {}
    if RECORDS in active or BATCH in active:
        batch = BATCH in active
        more, optional["supplemental"] = supplementals(
            read, active[BATCH if batch else RECORDS], eligible, graphics, names, extra,
            limit is not None, batch=batch)
        # This trusted seed predates the batch sibling. A pre-existing file
        # cannot attest its publication, even if absent from the new manifest.
        if batch:
            require(more <= added, "inherited or missing mesh batch blob")
        state_key = "batch_states_sha256" if batch else "record_states_sha256"
        optional["supplemental"]["states_sha256"] = baseline[state_key]
        optional["supplemental"]["switches_sha256"] = v.fingerprint(
            {k: value for k, value in active.items() if supported_switch(k, value)})
        names.update(more)
    require(added <= names <= all_names, "unbacked mapping or unaccounted driver file")
    if limit:
        exact("smoke complete manifest_entries=0")
    else:
        parts = read("manifest_parts " + " ".join(fr"{k}=([0-9a-f]+)" for k in (
            "translation", "postfx", "replacements", "samplers", "d3d12", "core")))
        identity = verify_identity(baseline, env, exe, cache, list(map(bytes.fromhex, parts)))
        require(identity == published["identity"], "stale manifest identity")
        exact(f"manifest identity={identity} blake3={published['blake3']}")
        exact(f"complete manifest_entries={len(expected)}")
    require(next(evidence, None) is None, "unexpected trailing history record")
    return dict(accepted=n, classes=counts, choices=stages, replaced=int(replaced), writer=writer,
                workers=int(workers), mapping_blake3=pairs, compute_mapping_blake3=compute_mapping,
                compute_blake3=compute_keys, distinct_driver_names=len(names), **optional)


def after(seed, catalog, env, argv, baseline, log, returncode):
    """Verify a completed run and its current on-disk result or raise. No launch."""
    require(type(returncode) is int and returncode == 0, "preparation failed")
    log = Path(log)
    require(0 < plain(log) <= 128 << 20, "empty or oversized log")
    raw = log.read_bytes()
    base, selected, original, published, graphics, names, added, update, eligible = check(
        seed, catalog, env, argv, True)
    require(base == baseline, "trusted preparation inputs changed")
    info = reports(raw.decode("utf-8-sig").splitlines(), argv, env, base, selected, published,
                   graphics, names, added, update["shaders"], eligible)
    stable = sum(original[k] == value for k, value in graphics.items())
    return dict(version=1, launch_eligible=published is not None, score=False, before=v.fingerprint(base),
                log_blake3=b3(raw).hexdigest(), manifest=published, graphics_unchanged=stable,
                graphics_changed=len(graphics)-stable, **update, **info)
