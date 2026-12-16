r"""Seal a verified full private preparation before its single diagnostic launch.

Run the campaign's unchanged full verification first. Use its independently
recorded receipt.json and after.json SHA-256 pins, not values discovered here.
Keep the campaign quiescent, in a private local directory with no other
writers, for the entire operation. Run this offline, outside measurements.

    python -IB scripts/translation_cache_snapshot.py ABSOLUTE_CAMPAIGN --arm B \
        --receipt-sha256 HASH --after-sha256 HASH --create

Retain the printed snapshot_sha256 outside the snapshot. Replace --create
with --verify --snapshot-sha256 HASH to verify the sealed copy alone, even
after the original cache changes. A partial or failed destination stays in
place and must never be reused. Ordinary byte copies, exclusive creation,
read-only files and a pinned canonical SHA-256 inventory provide write-once
semantics and tamper detection. They cannot prevent a privileged writer from
changing the tree. This is neither a launch gate nor a relocation mechanism.

Future restoration must be a separate, explicitly authorized operation.
Reverify this seal and the original preparation evidence. Require that the
exact original absolute cache path is vacant, including dangling links, and
that ancestors are private, plain and unredirected. Refuse to move, remove or
merge with any existing entry. Exclusively copy the bytes to a fresh writable
tree at that exact path, verify every file and directory against the seal and
recheck the unchanged full preparation verifier, dry run and launch gates.
The original manifest identity incorporates the absolute blobs path. Never
run from this copy, rewrite the manifest, or recycle an old run directory.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import stat
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_history_audit as gate
import translation_variants as v
from translation_variants import require


OUTPUTS = ("inputs.json", "before.json", "warm.log", "exit.json", "after.json")
EVIDENCE = (*OUTPUTS, "receipt.json", "data/settings.ini")
INDEX = "snapshot.json"
CHUNK = 1 << 20


def canonical(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False) + "\n").encode()


def pin(value):
    require(isinstance(value, str) and v.HEX.fullmatch(value), "expected lowercase SHA-256")
    return value


def plain_name(name):
    require(name not in ("", ".", "..") and not name.endswith((" ", "."))
            and not re.search(r'[\\/:*?"<>|\x00-\x1f]', name)
            and not re.fullmatch(r"(?i)(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\..*)?", name),
            "nonportable or redirected path component")


def root(p):
    require(p.is_absolute() and not p.drive.startswith("\\\\") and ".." not in p.parts,
            f"expected absolute local path {p}")
    for part in p.parts[1:]:
        plain_name(part)
    gate.root(p)


def layout(campaign, arm):
    root(campaign)
    require(arm in ("A", "B", "control"), "bad arm")
    return (campaign / ("cache-" + arm), campaign / ("prepare-full-" + arm),
            campaign / ("snapshot-full-" + arm))


def stamp(s, path, sealed=False):
    require(stat.S_ISREG(s.st_mode) and s.st_nlink == 1
            and not getattr(s, "st_file_attributes", 0) & 0x400, f"not a private plain file {path}")
    require(not sealed or not s.st_mode & 0o222, f"writable snapshot file {path}")
    return s.st_dev, s.st_ino, s.st_size, s.st_mtime_ns


def read(path, expected, dst=None):
    """Hash one opened file and, optionally, duplicate the same byte stream."""
    h = sha256()
    with path.open("rb") as src:
        require(stamp(os.fstat(src.fileno()), path) == expected, f"substituted file {path}")
        remaining = expected[2]
        while remaining:
            chunk = src.read(min(CHUNK, remaining))
            require(chunk, f"truncated file {path}")
            remaining -= len(chunk)
            h.update(chunk)
            if dst is not None:
                require(dst.write(chunk) == len(chunk), "short copy")
        require(not src.read(1) and stamp(os.fstat(src.fileno()), path) == expected,
                f"file changed during read {path}")
    return [expected[2], h.hexdigest()]


def scan(base, sealed=False):
    """Preserve empty directories. Fail closed on scan errors and case collisions."""
    root(base)
    dirs, files = [], {}

    def visit(here, prefix, depth):
        require(depth <= 32, "excessive cache nesting")
        gate.plain(here, True)
        seen = set()
        with os.scandir(here) as entries:
            for entry in entries:
                name = entry.name
                plain_name(name)
                require(name.casefold() not in seen, f"ambiguous names in {here}")
                seen.add(name.casefold())
                p = here / name
                rel = prefix + name
                s = p.lstat()
                if stat.S_ISDIR(s.st_mode):
                    dirs.append(rel)
                    visit(p, rel + "/", depth + 1)
                else:
                    files[rel] = stamp(s, p, sealed)

    visit(base, "", 0)
    return sorted(dirs), files


def evidence(base):
    root(base)
    root(base / "data")
    require(not os.path.lexists(base / "quarantine.json"), "quarantined preparation")
    return ["data"], {name: stamp((base / name).lstat(), base / name) for name in EVIDENCE}


def readonly(p):
    gate.plain(p)
    p.chmod(stat.S_IREAD)
    stamp(p.lstat(), p, True)


def transfer(src, tree, target=None):
    dirs, files = tree
    if target is not None:
        target.mkdir()
        root(target)
        for d in dirs:
            (target / d).mkdir()
            gate.plain(target / d, True)

    def one(name):
        path = src / name
        if target is None:
            return name, read(path, files[name])
        out = target / name
        with out.open("xb") as dst:
            stamp(os.fstat(dst.fileno()), out)
            info = read(path, files[name], dst)
        readonly(out)
        return name, info

    # Keep the in-flight job count bounded even with hundreds of thousands
    # of tiny driver blobs. Exclude this work from any timing window.
    results = {}
    names = sorted(files)
    with ThreadPoolExecutor(max_workers=4) as workers:
        for i in range(0, len(names), 512):
            results.update(workers.map(one, names[i:i+512]))
    return {"directories": dirs, "files": results}


def documents(prep, files, receipt_pin, after_pin):
    require(files["receipt.json"][1] == pin(receipt_pin) and files["after.json"][1] == pin(after_pin),
            "wrong preparation receipt or result pin")
    require(0 < files["warm.log"][0] <= 128 << 20, "empty or oversized warm log")
    docs = {}
    for name in (*OUTPUTS, "receipt.json"):
        if name == "warm.log":
            continue
        require(0 < files[name][0] <= 16 << 20, "empty or oversized receipt")
        raw = (prep / name).read_bytes()
        require(sha256(raw).hexdigest() == files[name][1], "changed receipt")
        docs[name] = json.loads(raw.decode("utf-8-sig"), object_pairs_hook=v.unique)
    receipt = docs["receipt.json"]
    require(receipt["sha256"] == {k: files[k][1] for k in OUTPUTS}, "inconsistent output hashes")
    return (receipt, docs["inputs.json"], docs["before.json"], docs["after.json"], docs["exit.json"])


def bind(cache, prep, arm, records, docs):
    receipt, meta, before, after, status = docs
    campaign = cache.parent
    stage = campaign / "stage"
    settings = prep / "data/settings.ini"
    for data, kind in ((meta, "offline-history"), (receipt, "verified-offline-history")):
        require(data["schema"] == 1 and data["kind"] == kind and data["mode"] == "full"
                and data["score"] is False and data["arm"] == arm
                and data["version"] == campaign.name and data["cache"] == str(cache)
                and data["stage"] == str(stage), "wrong preparation origin")
    require(receipt["launch_eligible"] is True and after["launch_eligible"] is True
            and after["score"] is False and after["version"] == 1
            and type(status["status"]) is int and status["status"] == 0 and status["timeout"] is False
            and status["log_sha256"] == receipt["sha256"]["warm.log"]
            and v.stamp(status["started"]) <= v.stamp(status["stopped"]) <= v.stamp(receipt["completed"]),
            "incomplete full preparation")
    require(meta["command"] == [str(stage / "puffin.exe"), "prepare-history", "--private-cache",
                                str(cache), "--settings", str(settings), "--jobs", str(meta["jobs"]), "--warm"]
            and meta["env"]["LARP_CACHE_DIR"] == str(cache)
            and meta["env"]["LARP_DATA_DIR"] == str(settings.parent)
            and meta["tmp"] == str(prep / "temp")
            and meta["settings_sha256"] == gate.PINS["settings"] == records["data/settings.ini"][1]
            and meta["plan_sha256"] == v.fingerprint(meta["plan"])
            and meta["switches"] == ({} if arm == "control" else meta["plan"][arm])
            and meta["switches"] == {k: value for k, value in meta["env"].items()
                                    if gate.supported_switch(k, value)}, "altered preparation inputs")
    require(before["limit"] is None and before["launch_eligible"] is False
            and before["history"] == meta["history"] and before["pins"] == v.fingerprint(gate.PINS)
            and before["command"] == v.fingerprint(meta["command"])
            and before["config"]["blob_env"]["LARP_CACHE_DIR"] == str(cache)
            and before["selected"] == before["jobs"] == after["accepted"]
            and after["before"] == v.fingerprint(before), "unbound history or incomplete census")
    return dict(campaign=str(campaign), cache=str(cache), stage=str(stage), preparation=str(prep),
                arm=arm, receipt=records["receipt.json"][1], after=records["after.json"][1],
                manifest=after["manifest"], history=meta["history"], release=meta["release"],
                translation=before["config"]["translation"], plan_sha256=meta["plan_sha256"],
                audit_stage_sha256=pin(before["config"]["stage"]))


def publication(base, files, docs):
    _, meta, _, after, _ = docs
    require(gate.ledger(base) == meta["history"] and gate.publication(base, True)[0] == after["manifest"],
            "wrong history or published manifest")
    extra = {k: item[1] for k, item in files.items() if not k.startswith(("shaders/", "pipelines/"))}
    require(extra == meta["other_cache_files"]
            and all(files["dstorage/" + k][0] > 0 for k in v.STORAGE), "storage or other cache data changed")


def check_stage(build, release, audit_hash):
    # The release receipt hashes Windows relative paths. The history
    # auditor serializes the *same* inventory with POSIX separators.
    # Bind both to the pinned build without weakening either comparison.
    stage_files = v.unique([(row["path"], row["sha256"].lower()) for row in build["files"]])
    normalized = v.unique([(k.replace("\\", "/"), pin(h)) for k, h in stage_files.items()])
    for name in normalized:
        for component in name.split("/"):
            plain_name(component)
    require(len({name.casefold() for name in normalized}) == len(normalized)
            and v.fingerprint(normalized) == audit_hash, "history stage inventory mismatch")
    require(release["build"] == build["build"] and release["revision"] == build["revision"]
            and release["receipts"]["source.tar"] == build["archive"].lower()
            and release["exe_sha256"] == build["exe"].lower() == stage_files["puffin.exe"]
            and release["stage_sha256"] == v.fingerprint(stage_files)
            and release["runtime"] == v.fingerprint({k: h for k, h in stage_files.items() if k != "puffin.exe"}),
            "release, stage or executable mismatch")


def authoritative(cache, prep, docs):
    """Replay the frozen gate at its original absolute path. Never import lab code."""
    _, meta, before, after, status = docs
    campaign = cache.parent
    lab = campaign.parent.parent
    stage = campaign / "stage"
    seed, catalog = lab / "seed/cache", lab / "seed-catalog.tsv"
    require(str(seed) == meta["seed"] and str(catalog) == meta["catalog"], "foreign seed")
    for path in (seed, stage, campaign / "src"):
        root(path)
    for file in ("larp-gpu/src/pipeline/manifest.rs", "larp-shader/src/lib.rs"):
        p = campaign / "src/crates" / file
        root(p.parent)
        gate.plain(p)
    gate.plain(catalog)
    release = meta["release"]
    names = ("build.json", "source.json", "plan.json", "source.tar")
    for name in names:
        gate.plain(campaign / name)
    require(release["receipts"] == {name: v.digest(campaign / name) for name in names}
            and meta["plan"] == v.load(campaign / "plan.json"), "release receipts changed")
    build = v.load(campaign / "build.json")
    require(v.load(campaign / "source.json")
            == {k: value for k, value in build.items() if k not in ("exe", "files", "completed")},
            "changed source metadata")
    check_stage(build, release, before["config"]["stage"])
    lines = (prep / "warm.log").read_text(encoding="utf-8-sig").splitlines()
    require(f"PUFFIN-BUILD-ID:{build['build']};" in v.one(lines, "puffin build build="),
            "wrong preparation binary")
    tools = release["tools"]
    for module in (gate, v, gate.shaders, gate.anticipation, gate.streams):
        path = Path(module.__file__)
        require(tools[path.name] == v.digest(path), "history verifier changed")
    for name, digest in tools.items():
        plain_name(name)
        locations = [p for p in (lab / name, Path(__file__).resolve().parent / name) if os.path.lexists(p)]
        require(len(locations) == 1 and gate.plain(locations[0]) and v.digest(locations[0]) == digest,
                f"changed or ambiguous preparation tool {name}")
    env = dict(meta["env"], SYSTEMROOT=os.environ["SYSTEMROOT"])
    actual = gate.after(seed, catalog, env, meta["command"], before, prep / "warm.log", status["status"])
    require(canonical(after) == canonical(actual), "live full history no longer matches")


def report(folder, index, digest):
    data = index["cache"]["files"]
    return dict(snapshot=str(folder), snapshot_sha256=digest, cache=index["origin"]["cache"],
                cache_files=len(data), cache_bytes=sum(row[0] for row in data.values()),
                receipt_sha256=index["origin"]["receipt"], after_sha256=index["origin"]["after"],
                manifest_identity=index["origin"]["manifest"]["identity"], score=False, launch=False)


def inspect_copy(folder, cache, prep, arm, receipt_pin, after_pin):
    root(folder)
    cached, evidence_dir = folder / cache.name, folder / prep.name
    cache_tree = scan(cached, sealed=True)
    evidence_tree = scan(evidence_dir, sealed=True)
    cache_files = transfer(cached, cache_tree)
    evidence_files = transfer(evidence_dir, evidence_tree)
    require(set(evidence_files["files"]) == set(EVIDENCE) and evidence_files["directories"] == ["data"],
            "unexpected preparation evidence")
    docs = documents(evidence_dir, evidence_files["files"], receipt_pin, after_pin)
    origin = bind(cache, prep, arm, evidence_files["files"], docs)
    publication(cached, cache_files["files"], docs)
    require(scan(cached, sealed=True) == cache_tree and scan(evidence_dir, sealed=True) == evidence_tree,
            "copy changed during inspection")
    return dict(schema=1, kind="offline-cache-snapshot", launch=False, score=False, origin=origin,
                snapshot=str(folder), cache=cache_files, evidence=evidence_files)


def create(campaign, arm, receipt_pin, after_pin):
    cache, prep, folder = layout(campaign, arm)
    require(not os.path.lexists(folder), "single-use snapshot destination exists")
    evidence_tree = evidence(prep)
    proof = transfer(prep, evidence_tree)
    docs = documents(prep, proof["files"], receipt_pin, after_pin)
    origin = bind(cache, prep, arm, proof["files"], docs)
    tree = scan(cache)
    minimum = sum(t[2] for _, files in (tree, evidence_tree) for t in files.values())
    require(shutil.disk_usage(campaign).free > minimum, "insufficient space even for byte payloads")
    original = transfer(cache, tree)
    publication(cache, original["files"], docs)
    authoritative(cache, prep, docs)
    require(scan(cache) == tree and evidence(prep) == evidence_tree, "inputs changed during verification")

    folder.mkdir()
    root(folder)
    for source, shape, expected in ((prep, evidence_tree, proof), (cache, tree, original)):
        require(transfer(source, shape, folder / source.name) == expected, "changed during copy")
    require(scan(cache) == tree and transfer(cache, tree) == original
            and evidence(prep) == evidence_tree and transfer(prep, evidence_tree) == proof
            and scan(cache) == tree and evidence(prep) == evidence_tree, "source changed after copy")
    del tree
    actual = inspect_copy(folder, cache, prep, arm, receipt_pin, after_pin)
    require(actual["cache"] == original and actual["evidence"] == proof and actual["origin"] == origin,
            "snapshot byte or directory mismatch")
    require({p.name for p in folder.iterdir()} == {prep.name, cache.name}, "unexpected snapshot contents")
    raw = canonical(actual)
    seal = folder / INDEX
    with seal.open("xb") as dst:
        require(dst.write(raw) == len(raw), "short seal write")
        dst.flush()
        os.fsync(dst.fileno())
    readonly(seal)
    digest = sha256(raw).hexdigest()
    require(v.digest(seal) == digest, "seal write mismatch")
    return report(folder, actual, digest)


def verify(campaign, arm, receipt_pin, after_pin, snapshot_pin):
    """Verify the detached, sealed tree. Never read or authorize the live cache."""
    cache, prep, folder = layout(campaign, arm)
    root(folder)
    seal = folder / INDEX
    stamp(seal.lstat(), seal, True)
    require({p.name for p in folder.iterdir()} == {prep.name, cache.name, INDEX}
            and v.digest(seal) == pin(snapshot_pin), "unexpected snapshot contents or seal")
    actual = inspect_copy(folder, cache, prep, arm, receipt_pin, after_pin)
    require(sha256(canonical(actual)).hexdigest() == snapshot_pin == v.digest(seal)
            and {p.name for p in folder.iterdir()} == {prep.name, cache.name, INDEX},
            "snapshot no longer matches its seal")
    return report(folder, actual, snapshot_pin)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("campaign", type=Path)
    parser.add_argument("--arm", required=True, choices=("A", "B", "control"))
    parser.add_argument("--receipt-sha256", required=True)
    parser.add_argument("--after-sha256", required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--create", action="store_true")
    mode.add_argument("--verify", action="store_true")
    parser.add_argument("--snapshot-sha256")
    args = parser.parse_args()
    if (args.snapshot_sha256 is not None) != args.verify:
        parser.error("supply --snapshot-sha256 only and always with --verify")
    base = args.campaign, args.arm, args.receipt_sha256, args.after_sha256
    result = create(*base) if args.create else verify(*base, args.snapshot_sha256)
    print(json.dumps(result, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
