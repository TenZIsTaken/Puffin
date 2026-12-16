"""Private historical trial cache copies. No process launch or score authorization.

Use an existing, quiescent, private <lab>/variants/<trial> directory with no
other writers. All SHA-256 pins must come from independent prior receipts.
Keep returned receipt hashes outside this tree. Run outside timing windows.

  training TRIAL --receipt-sha256 H --after-sha256 H --snapshot-sha256 H
  check-training TRIAL --origin-sha256 H --arm A
  freeze TRIAL --origin-sha256 H --seal-sha256 H
  verify TRIAL --origin-sha256 H --seal-sha256 H --frozen-sha256 H --arm B
  restore TRIAL --origin-sha256 H --seal-sha256 H --frozen-sha256 H --arm B

Training forks the pinned seed and detached render07 B, omitting both
foreign manifests. Preserve plan.json and the independently validated
translation_historical.train output as seal.json. Freeze reconstructs
the opening six history files plus the exact trained compiler state in
trial-frozen. Verify inspects only the detached copy and pinned receipts.
Restore requires the exact original cache path to be VACANT. No command
moves, deletes, merges or overwrites. A failed destination must stay
untrusted. A separate run gate must still check each score and its seal.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_cache_snapshot as s
from translation_cache_snapshot import gate, v, require


SEED = dict(files=102801, bytes=3573050959,
            sha256="2d04fc0abfe18928281b4d8b7bf0ad861adb232afe65db132b35091d01471323")
SOURCE = "render07"
HISTORY = tuple(["pipelines/" + x for x in v.HISTORY] + ["dstorage/" + x for x in v.STORAGE])
BLOBS = "pipelines/blobs/"
ORIGIN = "trial-origin.json"
COMMON = "trial-history"
FOLDER = "trial-frozen"
INDEX = "frozen.json"


def paths(trial):
    s.root(trial)
    require(trial.parent.name == "variants" and trial != trial.parent / SOURCE,
            "expected a separate private trial in variants")
    return {a: trial / ("cache-" + a) for a in "AB"}


def vacant(*targets):
    for path in targets:
        s.root(path.parent)
        require(not os.path.lexists(path), f"destination must be vacant {path}")


def summary(data):
    files = data["files"]
    return dict(files=len(files), bytes=sum(x[0] for x in files.values()), sha256=v.fingerprint(data))


def work(trial, kind):
    return dict(schema=1, kind=kind, trial=str(trial), launch=False, score=False)


def document(path, digest=None):
    s.root(path.parent)
    require(0 < gate.plain(path) <= 16 << 20, "empty or oversized receipt")
    raw = path.read_bytes()
    if digest is not None:
        require(sha256(raw).hexdigest() == s.pin(digest), f"changed receipt {path}")
    return json.loads(raw.decode("utf-8-sig"), object_pairs_hook=v.unique)


def publish(path, record):
    raw = s.canonical(record)
    with path.open("xb") as f:
        require(f.write(raw) == len(raw), "short receipt write")
        f.flush()
        os.fsync(f.fileno())
    s.readonly(path)
    digest = sha256(raw).hexdigest()
    require(v.digest(path) == digest, "unverified receipt write")
    return digest


def checked(base, sealed=False):
    tree = s.scan(base, sealed)
    data = s.transfer(base, tree)
    require(s.scan(base, sealed) == tree, f"cache changed while hashing {base}")
    return tree, data


def unchanged(base, tree, data, sealed=False):
    require(s.scan(base, sealed) == tree and s.transfer(base, tree) == data
            and s.scan(base, sealed) == tree, f"input changed {base}")


def copy(base, dst, tree, data, *, sealed=False, history=None):
    """All names come from scanned plain trees. Never extract paths supplied in JSON."""
    dirs, files = tree
    require(dirs == data["directories"] and files.keys() == data["files"].keys(), "copy shape mismatch")
    vacant(dst)
    dst.mkdir()
    s.root(dst)
    for name in dirs:
        (dst / name).mkdir()
        gate.plain(dst / name, True)

    def one(name):
        source, stamps = history if history and name in HISTORY else (base, files)
        out = dst / name
        with out.open("xb") as f:
            s.stamp(os.fstat(f.fileno()), out)
            require(s.read(source / name, stamps[name], f) == data["files"][name], "copy digest mismatch")
        if sealed:
            s.readonly(out)
        else:
            require(out.lstat().st_mode & 0o200, "destination file not writable")

    names = sorted(files)
    with ThreadPoolExecutor(max_workers=4) as pool:
        for i in range(0, len(names), 512):
            list(pool.map(one, names[i:i+512]))
    result = s.scan(dst, sealed)
    require(s.transfer(dst, result) == data and s.scan(dst, sealed) == result, "copied bytes or tree differ")
    return result


def history_files(data):
    files = {name: data["files"][name] for name in HISTORY}
    require(all(row[0] > 0 for row in files.values()), "empty common history")
    return dict(directories=["dstorage", "pipelines"], files=files)


def ledger(history):
    return {name.split("/")[-1]: row[1] for name, row in history["files"].items()}


def state(base, data, manifest):
    """Match the historical scorer, including hashes of shard-relative bytes."""
    published, entries = gate.publication(base, manifest)
    info = None
    if published:
        info = {k: x for k, x in published.items() if k != "blake3"}
        name = BLOBS + "warm-manifest-v2-" + info["identity"] + ".bin"
        require(data["files"][name][1] == info["sha256"], "substituted active manifest")
    result = dict(history=ledger(history_files(data)), manifest=info, auxiliary=v.fingerprint(extras(data)))
    for kind, prefix, width in (("blobs", BLOBS, 32), ("shaders", "shaders/", 64)):
        tree = {n[len(prefix):]: row for n, row in data["files"].items()
                if n.startswith(prefix) and not n.startswith(BLOBS + "warm-manifest-v2-")}
        catalog, names = v.catalog(base / prefix, width)
        require(len(tree) == catalog["count"], "unexpected non-shard file")
        if kind == "blobs":
            require(set(entries.values()) <= names, "missing graphics blob")
        result[kind] = dict(catalog, content=v.fingerprint(tree))
    return result


def reduced(switches):
    compiler = dict(switches)
    batch = compiler.pop(gate.BATCH, None)
    require(batch and v.fingerprint(sorted(gate.batch_pairs(batch))) == gate.BATCH_PAIRS,
            "unexpected prepared mesh cohort")
    return v.validate_plan({"A": {}, "B": compiler})


def detached(source, pins):
    # Same detached proof as snapshot.verify, retaining the verified inventory
    # in memory. No reads of the old live cache or imports of lab scripts.
    cache, prep, folder = s.layout(source, "B")
    s.root(folder)
    index = folder / s.INDEX
    s.stamp(index.lstat(), index, True)
    require({p.name for p in folder.iterdir()} == {prep.name, cache.name, s.INDEX}
            and v.digest(index) == s.pin(pins[2]), "unexpected detached snapshot")
    record = s.inspect_copy(folder, cache, prep, "B", *pins[:2])
    require(sha256(s.canonical(record)).hexdigest() == pins[2] == v.digest(index), "snapshot changed")
    inputs = document(folder / prep.name / "inputs.json", record["evidence"]["files"]["inputs.json"][1])
    return folder / cache.name, record["cache"], reduced(inputs["switches"])


def strip(base, tree, data):
    manifest = gate.publication(base, True)[0]
    key = BLOBS + "warm-manifest-v2-" + manifest["identity"] + ".bin"
    require(data["files"][key][1] == manifest["sha256"], "wrong source manifest")
    clean = dict(directories=tree[0], files={k: r for k, r in data["files"].items() if k != key})
    return (tree[0], {k: r for k, r in tree[1].items() if k != key}), clean, manifest


def extras(data):
    return {k: row for k, row in data["files"].items()
            if k not in HISTORY and not k.startswith((BLOBS, "shaders/"))}


def training(trial, receipt_pin, after_pin, snapshot_pin):
    targets = paths(trial)
    common = trial / COMMON
    vacant(*targets.values(), common, trial / ORIGIN, trial / FOLDER, trial / "seal.json")
    source = trial.parent / SOURCE
    seed = source.parent.parent / "seed/cache"
    pins = (receipt_pin, after_pin, snapshot_pin)
    b, prepared, compiler = detached(source, pins)
    seed_tree, initial = checked(seed)
    require(summary(initial) == SEED, "wrong seed inventory")
    require(gate.ledger(seed) == gate.ledger(b), "different pipeline histories")
    history = history_files(initial)
    require(history == history_files(prepared), "different incoming storage or pipeline history")
    result = dict(work(trial, "trial-training-inputs"), seed=str(seed), seed_inventory=SEED,
                  snapshot=str(b.parent), receipt_sha256=receipt_pin, after_sha256=after_pin,
                  snapshot_sha256=snapshot_pin, expected_plan=compiler, expected_plan_sha256=v.fingerprint(compiler),
                  history=history, caches={a: str(p) for a, p in targets.items()}, initial={})
    a_tree, a_data, a_manifest = strip(seed, seed_tree, initial)
    b_tree, b_data, b_manifest = strip(b, s.scan(b, True), prepared)
    require(a_manifest["sha256"] == gate.PINS["manifest"] and a_manifest["titles"] == b_manifest["titles"]
            and a_data["files"].items() <= b_data["files"].items()
            and extras(a_data) == extras(b_data), "prepared inputs differ from inherited seed")
    require(shutil.disk_usage(trial).free > sum(row[0] for data in (history, a_data, b_data)
                                              for row in data["files"].values()), "insufficient space")
    sealed = s.transfer(seed, (history["directories"], {k: seed_tree[1][k] for k in HISTORY}), common)
    require(sealed == history, "opening history copy mismatch")
    copies = {}
    for arm, src, tree, data, removed in (("A", seed, a_tree, a_data, a_manifest),
                                          ("B", b, b_tree, b_data, b_manifest)):
        dst = targets[arm]
        copies[arm] = copy(src, dst, tree, data)
        result["initial"][arm] = dict(inventory=summary(data), removed=removed,
                                      state=state(dst, data, False), extras=extras(data))
    unchanged(seed, seed_tree, initial)
    del seed_tree, initial, a_tree, b_tree, a_data, b_data, prepared, tree, data
    s.verify(source, "B", *pins)
    require(checked(common, True)[1] == history
            and all(s.scan(dst) == copies[arm] for arm, dst in targets.items()), "changed training copy")
    digest = publish(trial / ORIGIN, result)
    return dict(work(trial, "training-copies"), origin_sha256=digest,
                expected_plan_sha256=result["expected_plan_sha256"],
                copies={a: result["initial"][a]["inventory"] for a in targets})


def origin(trial, origin_pin):
    targets = paths(trial)
    s.stamp((trial / ORIGIN).lstat(), trial / ORIGIN, True)
    data = document(trial / ORIGIN, s.pin(origin_pin))
    require(data["kind"] == "trial-training-inputs" and data["trial"] == str(trial)
            and data["caches"] == {a: str(p) for a, p in targets.items()}
            and data["seed_inventory"] == SEED
            and data["expected_plan_sha256"] == v.fingerprint(data["expected_plan"]), "wrong training origin")
    return data


def check_training(trial, arm, origin_pin):
    cache = paths(trial)[arm]
    initial = origin(trial, origin_pin)["initial"][arm]
    _, data = checked(cache)
    require(summary(data) == initial["inventory"] and state(cache, data, False) == initial["state"],
            "initial training inputs differ")
    return dict(work(trial, "training-verified"), arm=arm, inventory=initial["inventory"])


def receipts(trial, opening, seal_pin):
    seal = document(trial / "seal.json", s.pin(seal_pin))
    plan = document(trial / "plan.json")
    require(seal["schema"] == 1 and seal["score"] is False and seal["plan"] == v.fingerprint(plan)
            and plan["caches"] == opening["caches"], "training seal or plan mismatch")
    for arm in "AB":
        switches = plan["switches"][arm]
        require(gate.BATCH not in switches and {k: x for k, x in switches.items() if k in v.SWITCHES}
                == opening["expected_plan"][arm], "wrong compiler settings")
        require(seal[arm]["history"] == ledger(opening["history"]), "wrong opening history")
    return plan, seal


def validate_training(opening, plan, seal):
    import translation_historical as historical
    runs = [Path(p) for p in seal["warm_paths"]]
    require(len(runs) == 2, "expected two training runs")
    for run in runs:
        s.root(run)
    require(s.canonical(historical.train(plan, runs)) == s.canonical(seal), "stale training validation")
    closing = {}
    for arm, run in zip("AB", runs):
        before, after = (document(run / ("variant-" + phase + ".json")) for phase in ("before", "after"))
        require(before["state"] == opening["initial"][arm]["state"]
                and dict(after["state"], history=before["state"]["history"]) == seal[arm],
                "training did not use the verified opening data")
        closing[arm] = after["state"]
    return closing


def freeze(trial, origin_pin, seal_pin):
    targets = paths(trial)
    folder = trial / FOLDER
    vacant(folder)
    opening = origin(trial, origin_pin)
    plan, seal = receipts(trial, opening, seal_pin)
    closing = validate_training(opening, plan, seal)
    history = trial / COMMON
    stamps, data = checked(history, True)
    require(data == opening["history"], "detached opening history changed")
    result = dict(work(trial, "trained-copies"), origin_sha256=origin_pin, seal_sha256=seal_pin,
                  plan=seal["plan"], caches=opening["caches"], copies={})
    folder.mkdir()
    s.root(folder)
    copied = {}
    for arm, src in targets.items():
        tree, current = checked(src)
        require(state(src, current, True) == closing[arm]
                and extras(current) == opening["initial"][arm]["extras"], "cache differs from training exit")
        frozen = dict(current, files={**current["files"], **data["files"]})
        dst = folder / src.name
        copied[arm] = copy(src, dst, tree, frozen, sealed=True, history=(history, stamps[1]))
        require(state(dst, frozen, True) == seal[arm], "frozen state differs from training")
        for driver in (True, False):
            gate.shards(dst, driver, True)
        unchanged(src, tree, current)
        result["copies"][arm] = summary(frozen)
        del current, frozen, tree
    unchanged(history, stamps, data, True)
    require(receipts(trial, origin(trial, origin_pin), seal_pin) == (plan, seal)
            and all(s.scan(folder / src.name, True) == copied[arm] for arm, src in targets.items())
            and {p.name for p in folder.iterdir()} == {p.name for p in targets.values()}, "changed freeze inputs")
    digest = publish(folder / INDEX, result)
    return dict(result, frozen_sha256=digest)


def verified(trial, arm, origin_pin, seal_pin, frozen_pin, *, restore=False):
    targets = paths(trial)
    dst = targets[arm]
    if restore:
        vacant(dst)
    opening = origin(trial, origin_pin)
    _, seal = receipts(trial, opening, seal_pin)
    folder = trial / FOLDER
    src = folder / dst.name
    index = document(folder / INDEX, s.pin(frozen_pin))
    s.stamp((folder / INDEX).lstat(), folder / INDEX, True)
    require({p.name for p in folder.iterdir()} == {INDEX, "cache-A", "cache-B"}
            and index["kind"] == "trained-copies" and index["trial"] == str(trial)
            and index["origin_sha256"] == origin_pin and index["seal_sha256"] == seal_pin
            and index["caches"] == opening["caches"] and index["plan"] == seal["plan"],
            "wrong frozen cache binding")
    tree, data = checked(src, True)
    require(summary(data) == index["copies"][arm] and state(src, data, True) == seal[arm],
            "frozen contents differ")
    if restore:
        copied = copy(src, dst, tree, data)
        unchanged(src, tree, data, True)
        require(state(dst, data, True) == seal[arm] and v.digest(folder / INDEX) == frozen_pin,
                "restored state differs")
        require(receipts(trial, origin(trial, origin_pin), seal_pin)[1] == seal
                and s.scan(dst) == copied, "changed restore inputs or destination")
    return dict(work(trial, "restored" if restore else "frozen-verified"), arm=arm,
                frozen_sha256=frozen_pin, inventory=index["copies"][arm])


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    subs = parser.add_subparsers(dest="action", required=True)
    for name in ("training", "check-training", "freeze", "verify", "restore"):
        p = subs.add_parser(name, allow_abbrev=False)
        p.add_argument("trial", type=Path)
        if name == "training":
            for field in ("receipt", "after", "snapshot"):
                p.add_argument("--" + field + "-sha256", required=True)
        else:
            p.add_argument("--origin-sha256", required=True)
            if name != "freeze":
                p.add_argument("--arm", choices=("A", "B"), required=True)
            if name != "check-training":
                p.add_argument("--seal-sha256", required=True)
            if name in ("verify", "restore"):
                p.add_argument("--frozen-sha256", required=True)
    a = parser.parse_args()
    if a.action == "training":
        result = training(a.trial, a.receipt_sha256, a.after_sha256, a.snapshot_sha256)
    elif a.action == "check-training":
        result = check_training(a.trial, a.arm, a.origin_sha256)
    elif a.action == "freeze":
        result = freeze(a.trial, a.origin_sha256, a.seal_sha256)
    else:
        result = verified(a.trial, a.arm, a.origin_sha256, a.seal_sha256, a.frozen_sha256,
                          restore=a.action == "restore")
    print(json.dumps(result, sort_keys=True, indent=2))


if __name__ == "__main__":
    main()
