"""Write a narrow c5a200b metering patch or its provenance to stdout only."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[3]
BASE = "c5a200bb23606815ef489acc675af7bafcfb0554"
BASE_TREE = "ab72eff55e5d168f9c1f1c0dc792ef89fc304d16"
INTERVALS = "388310dcad61262904b528ef3506eeaa4bf74469"
MOTION = "701178e1298471bc9d12c97e173060b92b41e496"
COMPARISON = "8239189a886b7c1e5fa2272de4fd8e3b038155e8"
PATCH_SHA256 = "7cd2e26a5fbe13dfb562c0ffe7e8528c37ca2f951ef1b79cb0fb90c067559541"
GPU = "crates/larp-gpu/src/"
HLE = "crates/larp-hle/src/"

# Each triple is (insert AFTER this base line, first donor line, length).
# Line numbers are one-based, among the Git blob's LF-delimited lines.
# The hashes cover the original and the *entire* instrumented file, so
# changed offsets, other hunks and accidental deletions cannot pass.
FILES = {
    GPU + "frame.rs": (
        INTERVALS, [(89, 90, 14)],
        "8f5ea8c70757832c263f91f471f286daf4759d5e610e706efa9ec2d5cff46f37",
        "c534ddc8c451944ee6448cb9290598f374b6fb5b231d6c1f568bca8aae9dfe04"),
    GPU + "host.rs": (
        INTERVALS, [(15913, 15936, 1), (15932, 15956, 2), (15949, 15975, 8),
                    (15987, 16021, 3), (16082, 16119, 1)],
        "4aac0879f783bd84c00f430ac82d7c7b5988901ff47bef418aa70e72f81afa80",
        "006fd22c276deb0b2bfbd012590a51bc04a71dae1d1264ec91002f01809c408b"),
    GPU + "host/framecost.rs": (
        INTERVALS, [(12, 13, 1)],
        "5d041869d85238932c4a9875ecb2840ea5e8651f119d609f2c9bacbd1c9f6a43",
        "135c1a4b54ee3b882b2cb0ca7c316e9b2b8e18d834727cf83ea9fb64ccd2e015"),
    GPU + "pipeline/manifest.rs": (
        INTERVALS, [(119, 125, 1)],
        "926f04fcc90f83cff83234f50e738f5c3f272b2d51719053e4e9de1907096b90",
        "da55596dba36d9a6bdb892be38023147a2146deb2531afe02b872cf7739c08cd"),
    HLE + "modules/gameinput/mnk.rs": (
        MOTION, [(2063, 2064, 1), (2530, 2532, 4)],
        "41e803d3b727e960f16508a2468983de23ee7fe9efecee7eb8c4e8852c8b4558",
        "c4d4725d6b51bf25a0497748f8079a6c08030ae0e0cabe15094fbe7516852e1f"),
    HLE + "modules/gameinput/script.rs": (
        MOTION, [(29, 30, 2), (250, 253, 6), (266, 275, 3), (269, 281, 1)],
        "03a27b8565cfedd31489c6b9f7bb7a604fd10602e76d80a708311e4fc5d18887",
        "71b70c14dfd1db52d666555cf481dca8c36b253f286ec799b8a6cf88e1e23189"),
    HLE + "mouselook.rs": (
        MOTION, [(167, 168, 46), (523, 570, 1), (865, 913, 1)],
        "c3638dda10e2b7989bed9be91ad48a2f4843c13939168d296392c72b8530f6c7",
        "4b7defd62a741018262b12f9f28fe2a26c58bee4ad951657d1d7982e0d4c565c"),
}


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def digest(raw):
    return sha256(raw).hexdigest()


def git(*args):
    return subprocess.check_output(["git", "--no-replace-objects", *args], cwd=ROOT,
                                   stdin=subprocess.DEVNULL)


def blob(commit, path):
    raw = git("cat-file", "blob", commit + ":" + path)
    require(raw.endswith(b"\n") and b"\r" not in raw, f"unexpected line endings in {path}")
    return raw


def checkpoints():
    """Already present. Bind these to both revisions without editing cache code."""
    functions = {}
    for revision in (BASE, COMPARISON):
        blobs = blob(revision, GPU + "pipeline/blobs.rs")
        make = blob(revision, GPU + "pipeline/make.rs")
        for name in ("report_cache_reuse", "startup_drained"):
            pattern = rb"(?ms)^pub\(super\) fn " + name.encode() + rb"\(.*?^\}\n"
            found = re.findall(pattern, blobs)
            require(len(found) == 1, "missing or ambiguous cache meter")
            value = digest(found[0])
            require(functions.setdefault(name, value) == value, "cache meter changed")
        require(blobs.count(b'report_cache_reuse("startup");') == 1
                and make.count(b'super::blobs::report_cache_reuse("render phases");') == 1
                and make.count(b'super::blobs::startup_drained();') == 1,
                "unexpected cache checkpoint call sites")
    return functions


def header(path):
    return (f"diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n").encode()


def fragment(path, original, donor):
    _, spans, before, after = FILES[path]
    require(digest(original) == before, f"wrong original {path}")
    lines = original.splitlines(keepends=True)
    source = donor.splitlines(keepends=True)
    rows = lines.copy()
    groups = []
    changes = {}
    for pos, first, n in spans:
        require(3 <= pos <= len(lines) - 3 and 0 < first and n > 0
                and first + n - 1 <= len(source) and pos not in changes, "invalid insertion")
        changes[pos] = source[first-1:first-1+n]
        # Join nearby edits into a single unified-diff hunk.
        if groups and groups[-1][1] >= pos - 3:
            groups[-1][1] = pos + 3
        else:
            groups.append([pos - 3, pos + 3])
    for pos in sorted(changes, reverse=True):
        rows[pos:pos] = changes[pos]
    require(digest(b"".join(rows)) == after, f"wrong donor or edit {path}")

    patch = [header(path)]
    inserted = 0
    for start, end in groups:
        added = sum(len(block) for pos, block in changes.items() if start <= pos < end)
        patch.append(f"@@ -{start+1},{end-start} +{start+1+inserted},{end-start+added} @@\n".encode())
        for i in range(start, end):
            patch.extend(b"+" + row for row in changes.get(i, ()))
            patch.append(b" " + lines[i])
        inserted += added
    return b"".join(patch)


def check_patch(patch, originals):
    """Apply the serialized hunks to the original blobs in memory, with zero fuzz."""
    rows = patch.splitlines(keepends=True)
    i = 0
    total = 0
    for path, (_, _, before, after) in FILES.items():
        require(b"".join(rows[i:i+3]) == header(path), "wrong file or order")
        i += 3
        require(digest(originals[path]) == before, "base SHA-256 mismatch")
        base = originals[path].splitlines(keepends=True)
        out = []
        consumed = 0
        while i < len(rows) and rows[i].startswith(b"@@"):
            m = re.fullmatch(rb"@@ -([0-9]+),([0-9]+) \+([0-9]+),([0-9]+) @@\n", rows[i])
            require(m, "bad unified hunk header")
            start, old, target, new = map(int, m.groups())
            require(consumed < start and 0 < old < new and start - 1 + old <= len(base),
                    "overlap, deletion or hunk outside source")
            out.extend(base[consumed:start-1])
            consumed = start-1
            require(len(out) == target-1 and i+new < len(rows), "wrong insertion position or short patch")
            for row in rows[i+1:i+1+new]:
                if row.startswith(b" "):
                    require(consumed < len(base) and row[1:] == base[consumed], "context mismatch")
                    consumed += 1
                else:
                    require(row.startswith(b"+"), "only insertions permitted")
                    total += 1
                out.append(row[1:])
            require(consumed == start-1+old, "context count mismatch")
            i += new+1
        out.extend(base[consumed:])
        require(digest(b"".join(out)) == after, f"postimage mismatch {path}")
    require(i == len(rows) and total == 96, "unaccounted patch records")
    return total


def generate():
    require(git("rev-parse", BASE + "^{tree}").decode().strip() == BASE_TREE,
            "wrong historical tree")
    meters = checkpoints()
    originals, files, chunks = {}, {}, []
    for path, (commit, spans, before, after) in FILES.items():
        originals[path] = blob(BASE, path)
        donor = blob(commit, path)
        chunk = fragment(path, originals[path], donor)
        chunks.append(chunk)
        files[path] = dict(base_sha256=before, patched_sha256=after, donor_commit=commit,
                           donor_sha256=digest(donor), insert_after_first_donor_line_count=spans,
                           patch_sha256=digest(chunk))
    patch = b"".join(chunks)
    count = check_patch(patch, originals)
    require(digest(patch) == PATCH_SHA256, "unrecognized patch serialization")
    return patch, dict(schema=1, base=BASE, tree=BASE_TREE, comparison=COMPARISON,
                       patch_sha256=digest(patch), files=files, inserted=count, removed=0,
                       unchanged_cache_meters=meters, validated="in-memory source only",
                       build=False, launch=False, score=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--patch", action="store_true", help="emit unified LF patch instead of receipt")
    args = parser.parse_args()
    patch, receipt = generate()
    if args.patch:
        sys.stdout.buffer.write(patch)
    else:
        print(json.dumps(receipt, sort_keys=True, indent=2))


if __name__ == "__main__":
    main()
