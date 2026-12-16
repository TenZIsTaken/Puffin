"""Link the combined Windows SDK export to the six separately verified programs.

The original layout includes the module BLAKE3 for every base and quad file.
The independently checked transformed containers have full SHA-256 pins here.
This is a static composition check, with no inference about gameplay.
"""
import argparse
import csv
from hashlib import sha256
import json
from pathlib import Path
import re

from blake3 import blake3

LAYOUT = "b5d8b81f75e7b2ef6b5fead8801dcbfe9dfb8c2e49acaf07c6a2325f3942a2c7"
PROFILE = "881a4237ccc0541fffb47ab0a6954eb22572930472ab5e9f43994254895bb602"
SWITCHES = ("LARP_RECORD_ADDRESS=1", "LARP_MESH_PREDICATE=1", "LARP_CUBE_DIRECTION=1",
            "LARP_SCALAR_SELECTOR=routes", "LARP_WAVE_SELECTOR=1")
TARGETS = {
    "5cf00dc39042edaf.base": "fa97efbdaed308e3b2eaee427dcd849a29a1473d7ebfd0cefd6fc1be1e0bfb43",
    "940c2635dc1312f4.base": "a58bd17dd56ebcbe1d3a2228739e78a88f36344e5726cef225e450c94d7dfef8",
    "be6ce5d849d51127.base": "c27854d7b5bcb103959fed6c6550ef278bb384d11b9f778b99568db2e68e295b",
    "adc5c689b0552cc2.base": "9ea1be35a0ce26707173e8fee3ec98024073b68d4c31b4bddb9c008fd555172f",
    "1cd9bc634417a981.base": "5342cead0769ce95d25ae96501d25049c74541e8032191d6570455cfbc77aed0",
    "1cd9bc634417a981.quad": "078b652a52d0a5c0704325ae82c44949c10a1a0e184b9a8860c9d3955f560210",
}


def need(ok, message):
    if not ok:
        raise ValueError(message)


def read(directory, control):
    layout = (directory/"layout.tsv").read_bytes()
    profile = (directory/"settings.txt").read_bytes()
    if control:
        need(sha256(layout).hexdigest() == LAYOUT and sha256(profile).hexdigest() == PROFILE,
             "wrong original archive")
    need(not (directory/"declined.txt").read_bytes(), "declined translation")
    rows, binaries = {}, {}
    table = csv.DictReader(layout.decode("ascii").splitlines(), delimiter="\t")
    need(len(set(table.fieldnames)) == len(table.fieldnames), "duplicate columns")
    for row in table:
        need(None not in row and None not in row.values()
             and re.fullmatch("[0-9a-f]{64}", row["source"]) and row["form"] in {"base","quad"},
             "invalid module row")
        key = row["source"][:16]+"."+row["form"]
        need(key not in rows, "duplicate program")
        data = (directory/(key+".dxil")).read_bytes()
        need(blake3(data).hexdigest() == row.pop("module"), "stale module digest")
        rows[key] = row
        binaries[key] = sha256(data).hexdigest()
    need(len(rows) == 208 and len({r["source"] for r in rows.values()}) == 137
         and set(directory.glob("*.dxil")) == {directory/(k+".dxil") for k in rows},
         "unexpected module inventory")
    return rows, binaries, profile.decode("ascii").splitlines(), sha256(layout).hexdigest()


def audit(control, trial):
    a, originals, old, _ = read(control, True)
    b, outputs, new, digest = read(trial, False)
    need(a == b and sorted(new) == sorted([*old, *SWITCHES]), "interface or settings changed")
    log = trial.with_suffix(".log").read_bytes()
    lines = log.decode("utf-8-sig").splitlines()
    need(lines.count("observed bindings sources=137 validated=208") == 1
         and any(line.endswith("observed_bindings ... ok") for line in lines)
         and sum(line.startswith("test result: ok. 1 passed; 0 failed;") for line in lines) == 1,
         "missing full SDK result")
    delta = {k: v for k,v in outputs.items() if originals[k] != v}
    need(delta == TARGETS, "difference outside the six verified programs")
    return dict(score=False, original_layout=LAYOUT, combined_layout=digest, unchanged_layouts=len(a),
                sdk_sha256=sha256(log).hexdigest(), changes=delta,
                unchanged_binaries=len(a)-len(delta), switches=SWITCHES)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("control", type=Path)
    cli.add_argument("trial", type=Path)
    cli.add_argument("--out", type=Path)
    args = cli.parse_args()
    report = json.dumps(audit(args.control, args.trial), indent=2, sort_keys=True)
    if args.out:
        with args.out.open("x", encoding="ascii") as f:
            print(report, file=f)
    print(report)
