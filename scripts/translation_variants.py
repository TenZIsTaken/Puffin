"""Audit warmed, same-build compiler ABBA/BAAB trials in the private Windows lab."""

import argparse
import csv
from datetime import datetime, timezone
from hashlib import sha256
import json
import os
from pathlib import Path, PureWindowsPath
import platform
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_pairs import check_order, paired, read as read_score
from translation_route import ANCHOR, MARK
from translation_stats import complete_report


SWITCHES = {
    "LARP_BOUNDED_STRIDE_LOADS": ("1",),
    "LARP_CUBE_DIRECTION": ("1",),
    "LARP_DENSE_USER_DATA": ("1",),
    "LARP_HOT_TABLES": ("loops",),
    "LARP_INDEXED_SRVS": ("1", "adaptive"),
    "LARP_MESH_EARLY_COUNTS": ("1",),
    "LARP_MESH_FINAL_INDICES": ("1",),
    "LARP_MESH_PREDICATE": ("1",),
    "LARP_MESH_SCHEDULE": ("1",),
    "LARP_MESH_SHARED_PREFIX": ("1",),
    "LARP_PACKED_RECORDS": ("1",),
    "LARP_RECORD_ADDRESS": ("1",),
    "LARP_SCALAR_SELECTOR": ("1", "routes"),
    "LARP_TABLE_FORWARD": ("1",),
    "LARP_WAVE_SELECTOR": ("1",),
}
# Pin the desktop runner's score profile. Any new probe or undeclared treatment
# must be reviewed before admission, even when set identically on both sides.
PROFILE = {
    "LOG": "info", "HITCH_MS": "33", "RESOLUTION": "2560x1440", "FRAME_GENERATION": "off",
    "NO_MODS": "1", "RT": "hardware", "ULTRAWIDE": "0", "DLSS_PRESET": "M", "SUBRENDER_WORKERS": "8",
    "LAZY_PIPELINES": "0", "PERF_OVERLAY": "1", "DS_TRIGGER_STRENGTH": "strong",
    "PRESENT_INTERVALS": "1", "WAIT_PIPELINES": "1", "QUAD_VARIANT_WAIT": "1",
}
ASSETS = {"SHADER_REPLACE": "shader-replace", "DLSS_PATH": "dlss", "STREAMLINE_DIR": "streamline",
          "FSR_PATH": "fsr", "XESS_PATH": "xess"}
LOCAL = {"INPUT_SCRIPT": "input.txt", "MNK_BINDINGS": "bindings.ini", "DATA_DIR": "data"}
HISTORY = ("created-pipelines.bin", "created-shaders.bin", "drawn-pipelines.txt", "quad-pipelines.txt")
STORAGE = ("data.bin", "index.bin")
HEX = re.compile("[a-f0-9]{64}")
MOUSE = re.compile(r"input script: mouse activity frame=(\d+) present=(\d+) movements=(\d+) "
                   r"releases=(\d+) dedicated_capture=(true|false)$")
COLD = ("shader_misses", "shader_store_failures", "made_without", "no_entry", "damaged", "refused",
        "written", "pending_writes", "write_failed", "no_blob_from_host", "not_kept_no_room")
SCORE_FILES = {"input.txt", "bindings.ini", "run.json", "data", "exit.json", "pid", "gpu.csv",
               "sampler.txt", "monitor.jsonl", "launcher.log", "variant-before.json", "variant-after.json",
               "variant-before.bin", "variant-after.bin", "guard.jsonl"}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def stamp(value):
    t = datetime.fromisoformat(value.replace("Z", "+00:00"))
    require(t.tzinfo is not None, "timestamp without time zone")
    return t


def unique(items):
    result = dict(items)
    require(len(result) == len(items), "duplicate JSON key")
    return result


def load(path):
    return json.loads(path.read_text(encoding="utf-8-sig"), object_pairs_hook=unique)


def digest(path):
    h = sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def fingerprint(obj):
    return sha256(json.dumps(obj, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


# Optional host PSOs have independent preparation receipts. Keep these
# separate from compiler SWITCHES and from every scored plan.
RAW_RECORD_MODES = frozenset(("fed", "fed0", "common", "biased", "biased-common", "pages"))


def draw_records(value):
    """Decode an exact LARP_DRAW_RECORDS plan. An empty set selects all meshes."""
    require(isinstance(value, str) and value, "empty draw record plan")
    head, colon, tail = value.partition(":")
    if head == "pages":
        require(colon and "+" in tail, "pages requires explicit mesh and pixel pairs")
    if head in RAW_RECORD_MODES or head in ("inline", "fixed"):
        mode = head
        targets = tail if colon else "1"
    else:
        require(not colon, "unknown draw record mode")
        mode, targets = "1", head
    if targets == "1":
        return mode, frozenset()
    hashes = targets.split(",")
    paired = "+" in targets
    term = r"[a-f0-9]{16}\+[a-f0-9]{16}" if paired else r"[a-f0-9]{16}"
    require(all(re.fullmatch(term, h) for h in hashes) and (not paired or hashes == sorted(hashes))
            and len(set(hashes)) == len(hashes), "bad mesh hash list")
    return mode, frozenset(hashes)


def validate_plan(plan):
    require(isinstance(plan, dict) and set(plan) == {"A", "B"} and plan["A"] != plan["B"],
            "declare distinct, exact A and B compiler switch maps")
    for switches in plan.values():
        require(isinstance(switches, dict)
                and all(v in SWITCHES.get(k, ()) for k, v in switches.items()), "unsupported compiler switch or value")
        require("LARP_INDEXED_SRVS" not in switches or switches.get("LARP_DENSE_USER_DATA") == "1",
                "indexed SRVs require dense user data")
        require("LARP_HOT_TABLES" not in switches or switches.get("LARP_INDEXED_SRVS") == "adaptive",
                "hot tables require adaptive indexing")
    return plan


def identify(meta, plan):
    env = meta["env"]
    require(meta["kind"] == "score", "only clean score runs are admissible")
    switches = {k: env[k] for k in SWITCHES if k in env}
    arms = [arm for arm, wanted in validate_plan(plan).items() if wanted == switches]
    require(len(arms) == 1, "compiler configuration does not match either exact arm")
    expected = {"LARP_" + k: v for k, v in PROFILE.items()}
    if "LARP_MEM_LOG" in env:
        expected["LARP_MEM_LOG"] = "1"
    paths = {"LARP_" + k for k in (*LOCAL, *ASSETS, "GAME_DIR", "CACHE_DIR")}
    require({k: v for k, v in env.items() if k not in paths} == {**expected, **switches}
            and all(isinstance(env.get(k), str) and env[k] for k in paths),
            "non-score profile, probe or undeclared environment switch")
    return arms[0]


def windows(path):
    value = PureWindowsPath(path)
    require(value.is_absolute() and ".." not in value.parts, "expected absolute Windows path")
    return value


def inventory(items):
    return isinstance(items, dict) and bool(items) and all(HEX.fullmatch(v) for v in items.values())


def runner_identity(root, meta):
    """Allow byte-identical stage copies, with the launcher's fixed sibling layout."""
    env = meta["env"]
    exe, action, title, *tail = meta["command"]
    stage = windows(exe).parent
    require(windows(exe).name.lower() == "puffin.exe" and action == "run" and
            windows(title) == windows(env["LARP_GAME_DIR"]) / "game_scarlett_master.exe" and
            tail == ["--execute", "--console", "series-x", "--", "-skipToIIS"], "unexpected command")
    require(all(windows(env["LARP_" + k]) == stage / v for k, v in ASSETS.items()), "unexpected runtime location")
    local = windows(env["LARP_INPUT_SCRIPT"]).parent
    require(meta["run"] == root.name == local.name and
            all(windows(env["LARP_" + k]) == local / v for k, v in LOCAL.items()), "run input path mismatch")
    require(all(HEX.fullmatch(meta[k]) for k in ("title", "exe_sha256", "script"))
            and inventory(meta["data"]) and inventory(meta["shaders"])
            and set(meta["runtime"]) == {"dlss", "streamline", "D3D12"}
            and all(inventory(v) for v in meta["runtime"].values()), "missing baseline inventory")
    require(any(k.endswith("settings.ini") for k in meta["data"])
            and any("saves" in PureWindowsPath(k).parts for k in meta["data"]), "missing settings or save")
    return str(stage)


def manifest(raw):
    """Match pipeline/manifest.rs decode, including the trailing BLAKE3 digest."""
    try:
        from blake3 import blake3
    except ImportError as e:
        raise ValueError("VICMAN02 verification requires the Python blake3 package") from e
    require(raw[:8] == b"VICMAN02" and len(raw) >= 104 and (len(raw) - 72) % 32 == 0
            and blake3(raw[:-32]).digest() == raw[-32:], "invalid or empty warm manifest")
    records = {}
    previous = b""
    for i in range(40, len(raw) - 32, 32):
        key = raw[i:i + 16]
        require(key > previous, "unordered or duplicate title key")
        records[key] = raw[i + 16:i + 32]
        previous = key
    info = dict(identity=raw[8:40].hex(), entries=len(records), sha256=sha256(raw).hexdigest(),
                titles=sha256(b"".join(records)).hexdigest())
    return info, records


def catalog(directory, width):
    """Key and byte-length inventory. Avoid reading all driver payloads before a trial."""
    sizes = {}
    for shard in directory.iterdir():
        if not re.fullmatch("[a-f0-9]{2}", shard.name):
            continue
        with os.scandir(shard) as files:
            for entry in files:
                name = shard.name + entry.name
                require(re.fullmatch("[a-f0-9]+", name) and len(name) == width
                        and entry.is_file(follow_symlinks=False), f"unexpected cache entry {entry.name}")
                size = entry.stat().st_size
                require(size > 32, "empty or truncated cache file")
                sizes[name] = size
    require(sizes, f"empty catalog {directory}")
    return dict(count=len(sizes), sha256=fingerprint(sizes)), sizes.keys()


def cache_state(cache):
    pipelines = cache / "pipelines"
    blobs = pipelines / "blobs"
    manifests = list(blobs.glob("warm-manifest-v2-*.bin"))
    require(len(manifests) == 1, "require exactly one warmed VICMAN02 identity in this dedicated cache")
    raw = manifests[0].read_bytes()
    info, records = manifest(raw)
    require(manifests[0].name == f"warm-manifest-v2-{info['identity']}.bin", "manifest filename mismatch")
    blob_catalog, names = catalog(blobs, 32)
    require(all(name.hex() in names for name in records.values()), "missing referenced graphics blob")
    shader_catalog, _ = catalog(cache / "shaders", 64)
    history = {k: digest(pipelines / k) for k in HISTORY}
    history.update({k: digest(cache / "dstorage" / k) for k in STORAGE})
    return dict(manifest=info, history=history, shaders=shader_catalog, blobs=blob_catalog), raw


def snapshot(root, plan, phase):
    """Run under the exact child environment, before launch and after exit only."""
    root = root.resolve()
    meta = load(root / "run.json")
    arm = identify(meta, plan)
    stage = Path(runner_identity(root, meta))
    require(phase in ("before", "after"), "invalid phase")
    before = phase == "before"
    require(before == (not (root / "pid").exists()) == (not (root / "exit.json").exists()),
            "snapshot must bracket the entire process")
    if not before:
        require((root / "variant-before.json").is_file(), "missing pre-launch snapshot")
    actual = {k: v for k, v in os.environ.items() if k.startswith(("LARP_", "PUFFIN_", "RUST_LOG", "VKD3D_"))}
    require(actual == meta["env"], "run snapshot with the same sanitized environment as the game")
    require(Path(actual["LARP_INPUT_SCRIPT"]).resolve() == root / "input.txt", "wrong run directory")
    require(digest(Path(meta["command"][0])) == meta["exe_sha256"], "executable digest mismatch")
    cache = Path(actual["LARP_CACHE_DIR"]).resolve(strict=True)
    state, raw = cache_state(cache)
    extras = {d: {str(p.relative_to(stage / d)): digest(p) for p in (stage / d).rglob("*") if p.is_file()}
              for d in ("fsr", "xess")}
    extras["stage"] = {p.name: digest(p) for p in stage.glob("*.dll") if p.is_file()}
    record = dict(version=1, run=digest(root / "run.json"), plan=fingerprint(plan), arm=arm, phase=phase,
                  cache=str(cache), state=state, machine=platform.node(), extras=fingerprint(extras),
                  environment=fingerprint({k: v for k, v in os.environ.items() if not k.startswith("LARP_")}),
                  utc=datetime.now(timezone.utc).isoformat())
    with (root / f"variant-{phase}.bin").open("xb") as out:
        out.write(raw)
    with (root / f"variant-{phase}.json").open("x", encoding="utf-8") as out:
        json.dump(record, out, indent=2)
    return dict(arm=arm, phase=phase, manifest=state["manifest"])


def snapshots(root, plan, meta, arm):
    evidence = []
    for phase in ("before", "after"):
        receipt = load(root / f"variant-{phase}.json")
        info, records = manifest((root / f"variant-{phase}.bin").read_bytes())
        require(receipt["version"] == 1 and receipt["run"] == digest(root / "run.json")
                and receipt["arm"] == arm and receipt["plan"] == fingerprint(plan)
                and receipt["phase"] == phase and receipt["state"]["manifest"] == info,
                "receipt does not match run, plan or retained manifest")
        require(windows(receipt["cache"]) == windows(meta["env"]["LARP_CACHE_DIR"]),
                "cache location differs from resolved snapshot path")
        state = receipt["state"]
        require(set(state["history"]) == set(HISTORY + STORAGE) and inventory(state["history"])
                and all(state[k]["count"] > 0 and HEX.fullmatch(state[k]["sha256"]) for k in ("blobs", "shaders"))
                and receipt["machine"] and HEX.fullmatch(receipt["environment"]) and HEX.fullmatch(receipt["extras"]),
                "incomplete cache or host evidence")
        evidence.append(receipt)
    pre, post = evidence
    for k in ("cache", "machine", "environment", "extras"):
        require(pre[k] == post[k], f"{k} changed during run")
    for k in ("manifest", "shaders", "blobs"):
        require(pre["state"][k] == post["state"][k], f"{k} changed during run, retain as unscored training")
    require(stamp(meta["utc"]) <= stamp(pre["utc"]) < stamp(post["utc"]), "invalid snapshot chronology")
    return pre, post, records


def one(lines, text):
    selected = [line for line in lines if text in line]
    require(len(selected) == 1, f"require one {text!r} record")
    return selected[0]


def check_route(lines, script):
    actions = [s.strip() for s in script.splitlines() if s.strip() and not s.lstrip().startswith("#")]
    logged = [s for s in lines if "input script: frame" in s]
    require(len(actions) == len(logged), "missing or extra scripted action")
    marks = []
    origin = None
    for action, line in zip(actions, logged):
        at, value = action.split(" ", 1)
        if at == "f700":
            require(value == "press A 350" and "input script: frame 700," in line and line.endswith(": press A 350 ms"),
                    "startup action differs")
            continue
        require(re.fullmatch(r"foot\+\d+s", at) and value.startswith("stick ") and line.endswith(": " + value),
                "scripted action differs")
        t = stamp(line.split()[0])
        second = int(at[5:-1])
        if origin is None:
            origin = (t, second)
        require(abs((t - origin[0]).total_seconds() - (second - origin[1])) <= .5, "script timing drift")
        if value.startswith("stick r "):
            marks.append(t)
    require(len(marks) == 6 and all(abs((b-a).total_seconds()-duration) <= .5
            for a, b, duration in zip(marks, marks[1:], (30, 10, 30, 10, 30)))
            and abs((marks[-1]-marks[0]).total_seconds()-110) <= .5, "expected the complete 110 s route")
    return marks[0], marks[-1]


def check_mouse_activity(lines):
    """Match in-app cumulative event counts to the exact six route boundaries."""
    rows = [s for s in lines if "input script: mouse activity" in s or "input script: right stick anchor" in s
            or ("input script: frame" in s and "stick r " in s)]
    require(len(rows) == 18, "missing or extra mouse activity or right-stick evidence")
    counts = []
    previous = (0, 0)
    for i in range(0, len(rows), 3):
        sample, anchor, action = rows[i:i+3]
        observed, boundary, mark = MOUSE.search(sample), ANCHOR.search(anchor), MARK.search(action)
        require(observed and boundary and mark and observed.groups()[:2] == boundary.groups()
                and observed[1] == mark[1], "mismatched mouse activity and right-stick anchor")
        frame, present, movements, releases = map(int, observed.groups()[:4])
        require(frame > previous[0] and present > previous[1] and max(frame, present, movements, releases) < 2**64,
                "invalid mouse activity counters or anchor order")
        previous = frame, present
        times = [stamp(line.split()[0]) for line in (sample, anchor, action)]
        require(times[0] <= times[1] <= times[2] and (times[2] - times[0]).total_seconds() <= .5,
                "mouse activity did not accompany the right-stick step")
        require(observed[5] == "true", "dedicated mouse capture unavailable at route boundary")
        counts.append((movements, releases))
    require(all(releases == counts[0][1] for _, releases in counts), "mouse capture released during route")
    require(all(moves == counts[0][0] for moves, _ in counts), "unscripted mouse movement during route")
    return dict(anchors=len(counts), movements=counts[-1][0] - counts[0][0],
                capture_releases=counts[-1][1] - counts[0][1])


def check_log(lines, entries, first, last, cache):
    storage = one(lines, "dstorage store: read dir=")
    require(f"dir={windows(cache) / 'dstorage'} entries=" in storage
            and "bad_records=0 torn_index_bytes=0 unindexed_data_bytes=0" in storage,
            "active cache location or storage history unconfirmed")
    loaded = one(lines, "pipeline warm manifest:")
    require("pipeline warm manifest: loaded," in loaded and f' entries={entries} file="current" mode=On ' in loaded,
            "missing, cold or mismatched active manifest")
    require(not any(x in line for line in lines for x in (
        "shader replacement refused", "host pipeline: retrying without", "host pipeline: refused",
        "host pipeline: none for this pipeline", "shader: does not translate", "frame program selection",
        "the card's time by what ran (LARP_CARD_TIMES)", "LARP_SUBMIT_TIMINGS", "mesh schedule report",
    )), "fallback, missing work or diagnostic mode")
    checkpoints = [line for line in lines if "cache reuse checkpoint=" in line]
    require(len(checkpoints) == 2, "missing or ambiguous cache checkpoints")
    prior = stamp(loaded.split()[0])
    for label, line in zip(("startup", "render phases"), checkpoints):
        now = stamp(line.split()[0])
        stats = complete_report(line, (*COLD, "shader_hits", "loaded_with_blob"))
        require(prior < now < first and f'checkpoint="{label}"' in line and stats
                and stats["shader_hits"] > 0 and stats["loaded_with_blob"] > 0
                and all(stats[k] == 0 for k in COLD), f"cold or incomplete {label} cache report")
        prior = now
    reports = [line for line in lines if "send as prepared (" in line
               and first <= stamp(line.split()[0]) <= last]
    require(len(reports) >= 20 and all("order_violations=0 sent_with_unsent_dependency=0" in s for s in reports),
            "incomplete route order reports")
    guard = one(lines, "NVIDIA sun-tile guard active")
    require(re.search(r"using unpromoted bindings shaders=\[compute (?:9991e29feaa26e3e|2f03a2df10503cef)\]$", guard)
            and stamp(guard.split()[0]) < first, "unconfirmed NVIDIA guard")
    replacements = complete_report(one(lines, "shader replacements: folder read"),
                                   ("usable", "with_structure_views", "with_interface", "refused"))
    require(replacements and replacements["usable"] and not replacements["refused"], "incomplete replacement pack")
    settings = one(lines, "options set:").split("options set:", 1)[1]
    require("upscaler=dlss" in settings and "upscaler_mode=quality" in settings
            and "ray_reconstruction=on" in settings and "frame_generation=off" in settings, "unexpected graphics settings")
    build = re.search(r'PUFFIN-BUILD-ID:([^;"]+)', one(lines, "puffin: puffin build"))
    require(build, "missing build identity")
    tags = ("host device: selected hardware adapter", "host device: wave lanes", "thread placement:",
            "the title's first settings apply:", "DLSS: first frame evaluated")
    return dict(build=build[1], settings=settings,
                runtime=[one(lines, tag).split(tag)[-1] for tag in tags],
                replacements=[replacements[k] for k in ("usable", "with_structure_views", "with_interface")])


def check_observers(root, first, last):
    require(not (root / "INVALID.txt").exists(), "operator invalidated this run")
    for path in root.iterdir():
        require(path.name in SCORE_FILES or re.fullmatch(r"memory-[\d-]+\.csv", path.name),
                f"unexpected file or observer {path.name}")
    monitors = [json.loads(line) for line in (root / "monitor.jsonl").read_text().splitlines()]
    states = [(stamp(t), windows) for t, windows in monitors]
    require(states and states[0][0] <= first and all(a[0] < b[0] for a, b in zip(states, states[1:])),
            "missing initial or unordered foreground state")
    display = [w for t, w in states if t <= first][-1:] + [w for t, w in states if first < t <= last]
    require(all(len(w) == 1 and w[0][0] > 0 and w[0][1:] == [0, 0, 3840, 2160, True] for w in display),
            "lost 4K foreground")
    memory = list(root.glob("memory-*.csv"))
    require(len(memory) == 1, "expected one process sampler")
    pid = (root / "pid").read_text().strip()
    with memory[0].open(encoding="utf-8-sig", newline="") as f:
        require(pid.isdecimal() and int(pid) > 0 and {r["pid"] for r in csv.DictReader(f)} == {pid},
                "memory sampler PID mismatch")
    with (root / "gpu.csv").open(encoding="utf-8-sig", newline="") as f:
        limits = {float(r["power.limit [W]"]) for r in csv.DictReader(f, skipinitialspace=True)}
    require(len(limits) == 1 and 0 < min(limits) < float("inf"), "inconsistent power limit")
    return limits.pop()


def runner_guard(root, first, last):
    """Require the isolated runner's periodic observations throughout the route."""
    guard = [json.loads(row) for row in (root / "guard.jsonl").read_text().splitlines()]
    monitor = [json.loads(row) for row in (root / "monitor.jsonl").read_text().splitlines()]
    for records in (guard, monitor):
        times = [stamp(row[0]) for row in records]
        require(times and times[0] <= first and times[-1] >= last and
                all(a < b and ((b-a).total_seconds() < 2 or b < first or a > last)
                    for a, b in zip(times, times[1:])), "operator guard coverage gap")
    pid = int((root / "pid").read_text())
    identities = set()
    for _, sampled_pid, primary, conflicts, profile in guard:
        require(sampled_pid == pid and primary == [0, 0, 3840, 2160] and conflicts == [] and HEX.fullmatch(profile),
                "operator guard found the wrong process, primary display or competing work")
        identities.add(profile)
    require(len(identities) == 1, "runner profile changed")
    return identities.pop()


def audit(root, offset, plan):
    meta = load(root / "run.json")
    arm = identify(meta, plan)
    stage = runner_identity(root, meta)
    pre, post, records = snapshots(root, plan, meta, arm)
    lines = (root / "launcher.log").read_text(encoding="utf-8-sig").splitlines()
    first, last = check_route(lines, (root / "input.txt").read_text(encoding="utf-8-sig"))
    mouse = check_mouse_activity(lines)
    build_time = stamp(one(lines, "puffin: puffin build").split()[0])
    require(stamp(pre["utc"]) < build_time < first < last < stamp(post["utc"]), "snapshots do not bracket process")
    limits = check_observers(root, first, last)
    profile = runner_guard(root, first, last)
    runtime = check_log(lines, len(records), first, last, pre["cache"])

    # Reuse unchanged score, loss, queue, Ray Reconstruction and sampler checks.
    # The runtime helper strips one binary flag. The exact arm was checked above.
    key, run = read_score(root, offset, "DENSE_USER_DATA")
    require(key["settings"] == ["1712x960", "2560x1440", "60", "boost"], "DLSS or pacing settings differ")
    require(key["device"][0] in runtime["runtime"][0] and key["device"][1], "GPU sampler differs from game adapter")
    require(run["metrics"]["fps"] > 0 and run["workload"]["draws_per_frame"] >= 1000
            and run["workload"]["windows"] >= 20
            and abs(run["intervals"] / run["metrics"]["fps"] - (last-first).total_seconds()) <= .5,
            "insufficient complete gameplay workload")
    key["command"] = key["command"][1:]
    key["env"] = {k: v for k, v in key["env"].items()
                  if k not in SWITCHES and k != "LARP_CACHE_DIR" and k.removeprefix("LARP_") not in ASSETS}
    state = pre["state"]
    key.update(actual=runtime, machine=pre["machine"], extras=pre["extras"], inherited=pre["environment"], runner=profile,
               power_limit_w=limits, history=state["history"], titles=state["manifest"]["titles"])
    run.update(arm=arm, before=pre["utc"], after=post["utc"], mouse=mouse,
               history_updated=[k for k in HISTORY + STORAGE if state["history"][k] != post["state"]["history"][k]])
    return key, dict(stage=stage, cache=pre["cache"], **state), run, records


def compare(paths, offset, plan):
    validate_plan(plan)
    baseline = None
    frozen, runs, mappings = {}, [], {}
    for root in paths:
        try:
            key, state, run, records = audit(root, offset, plan)
            arm = run["arm"]
            if baseline is None:
                baseline = key
            require(key == baseline, f"baseline differs in {[k for k in key if key[k] != baseline.get(k)]}")
            require(frozen.setdefault(arm, state) == state, f"{arm} warmed state or executable path changed")
            mappings.setdefault(arm, records)
            require(not runs or stamp(run["before"]) > stamp(runs[-1]["after"]), "reused or overlapping process")
            require(all(old["name"] != run["name"] for old in runs), "duplicate run name")
            runs.append(run)
        except (KeyError, TypeError, IndexError, ValueError, AttributeError, OSError, csv.Error) as exc:
            raise ValueError(f"{root}: {exc}") from exc
    arms = [run["arm"] for run in runs]
    check_order(arms)
    a, b = (windows(frozen[x]["cache"]) for x in "AB")
    require(a != b and a not in b.parents and b not in a.parents, "cache roots must be separate")
    require(frozen["A"]["manifest"]["identity"] != frozen["B"]["manifest"]["identity"]
            and frozen["A"]["shaders"]["sha256"] != frozen["B"]["shaders"]["sha256"],
            "no distinct warmed compiler identities")
    require(mappings["A"].keys() == mappings["B"].keys(), "different title pipeline keys")
    changed = sum(mapping != mappings["B"][k] for k, mapping in mappings["A"].items())
    require(changed, "no changed graphics pipeline mappings")
    draws = [run["workload"]["draws_per_frame"] for run in runs]
    require(max(draws) <= min(draws) * 1.05, "draw density differs by more than 5 percent across processes")
    return dict(compiler=plan, baseline_sha256=fingerprint(baseline), exe_sha256=baseline["exe_sha256"],
                script=baseline["script"], gpu=baseline["device"], gpu_utc_offset_minutes=offset,
                frozen=frozen, changed_graphics_mappings=changed, runs=runs,
                scope="Paired requested compiler settings only. Verify active stages, visuals and independent native costs separately.",
                effects={k: paired(arms, [r["metrics"][k] for r in runs]) for k in runs[0]["metrics"]})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("before", "after", "compare"):
        command = commands.add_parser(name)
        command.add_argument("plan", type=Path)
        if name == "compare":
            command.add_argument("--gpu-utc-offset-minutes", required=True, type=int)
            command.add_argument("runs", type=Path, nargs="+")
        else:
            command.add_argument("run", type=Path)
    args = parser.parse_args()
    try:
        plan = validate_plan(load(args.plan))
        if args.command == "compare":
            out = compare(args.runs, args.gpu_utc_offset_minutes, plan)
        else:
            out = snapshot(args.run, plan, args.command)
        print(json.dumps(out, indent=2, allow_nan=False))
    except (KeyError, TypeError, IndexError, ValueError, AttributeError, OSError, csv.Error) as e:
        parser.error(str(e))


if __name__ == "__main__":
    main()
