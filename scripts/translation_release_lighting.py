"""Recheck the six combined programs with mesh prefix sharing disabled."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import sys
from blake3 import blake3

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_compiler_batch as batch
import translation_mesh_predicate as predicate
import translation_record_address as address
from translation_mesh_link_audit import require, parse

BASE = "83a513a1ada9aa05e7f9f886bf7feebcda1aae380900368a07b6e31f4b57e5b7"
INTERMEDIATE = "6ed988ff851f741696abf67f311beb59eb17342e06c87ae0bb6f6c81da015883"


def check(archive, control, intermediate, candidate):
    _, _, settings, _ = batch.read(archive, True)
    settings.remove("LARP_MESH_SHARED_PREFIX=1")
    data = []
    for folder, extra in ((control, []), (intermediate, ["LARP_RECORD_ADDRESS=1"]),
                          (candidate, batch.SWITCHES)):
        flags = (folder/"settings.txt").read_text(encoding="ascii").splitlines()
        require(sorted(flags) == sorted([*settings, *extra]), "unexpected profile")
        data.append((folder/address.NAME).read_bytes())
        predicate.receipt(folder, data[-1])
    a,b,c = data
    require(sha256(a).hexdigest() == BASE and sha256(b).hexdigest() == INTERMEDIATE,
            "wrong control or address-only module")
    rows = (candidate/"layout.tsv").read_text(encoding="ascii").splitlines()[1:]
    known = (archive/"layout.tsv").read_text(encoding="ascii").splitlines()[1:]
    originals = {r.split("\t")[0][:16]+"."+r.split("\t")[1]: r.split("\t") for r in known}
    found = {}
    for line in rows:
        row = line.split("\t")
        key = row[0][:16]+"."+row[1]
        require(key in batch.TARGETS and key not in found, "invalid module")
        raw = (candidate/(key+".dxil")).read_bytes()
        found[key] = sha256(raw).hexdigest()
        require(row[3] == blake3(raw).hexdigest() and row[:3]+row[4:] ==
                originals[key][:3]+originals[key][4:], "layout mismatch")
        if key+".dxil" != address.NAME:
            require(found[key] == batch.TARGETS[key], "non-mesh binary differs")
    require(found.keys() == batch.TARGETS.keys() and set(candidate.glob("*.dxil")) ==
            {candidate/(k+".dxil") for k in found}, "unexpected inventory")
    return dict(score=False, control=BASE, address_only=INTERMEDIATE, outputs=found,
                addresses=address.compare(parse(a, True), parse(b, True), shared=False),
                masks=predicate.compare(*predicate.modules(b, c), shared=False))


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for name in ("archive", "control", "intermediate", "candidate"):
        cli.add_argument(name, type=Path)
    cli.add_argument("--out", type=Path)
    args = cli.parse_args()
    text = json.dumps(check(args.archive, args.control, args.intermediate, args.candidate),
                      sort_keys=True, indent=2)
    if args.out:
        with args.out.open("x", encoding="utf-8") as f:
            print(text, file=f)
    print(text)
