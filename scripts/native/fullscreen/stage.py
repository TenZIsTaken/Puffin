"""Assemble a new complete trial pack from a baseline and matching FSP1 outputs."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import summarize
import variants


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inventory(directory):
    files = {}
    for path in directory.rglob("*"):
        if path.is_symlink() or (hasattr(path, "is_junction") and path.is_junction()):
            raise ValueError(f"cannot verify linked input {path}")
        if path.is_file():
            files[path.relative_to(directory).as_posix()] = digest(path)
    return files


def approved(folder, name, baseline_sha):
    """Match sidecars to generated source and all four preflight packs to the candidate."""
    typed = name == "cbv-typed"
    candidate = folder / name
    manifest = json.loads((folder / f"{name}.json").read_text(encoding="utf-8"))
    files = inventory(candidate)
    stem = variants.STEM
    allowed = {stem + "." + ext for ext in (("dxil", "cbvs", "tsrvs") if typed else ("dxil", "cbvs"))}
    if set(files) != allowed or files != manifest["files"]:
        raise ValueError("candidate manifest mismatch")
    code, cbvs, tsrvs = variants.variant(variants.ref.SHADER.read_text(encoding="utf-8"), typed)
    if (folder / f"{name}.hlsl").read_text(encoding="utf-8") != code:
        raise ValueError("candidate source mismatch")
    for ext, expected in (("cbvs", cbvs), ("tsrvs", tsrvs)):
        if expected and (candidate / f"{stem}.{ext}").read_text(encoding="ascii").splitlines() != expected:
            raise ValueError("candidate sidecar mismatch")
    if digest(folder / "translated.dxil") != baseline_sha:
        raise ValueError("baseline replacement differs from replay")
    groups = set()
    for mode in ("legacy", "filmic"):
        hashes = set()
        for inline in (False, True):
            label = f"{name}-" + ("inline-" if inline else "") + mode
            result = json.loads((folder / f"{label}-result.json").read_text(encoding="utf-8-sig"))
            if (result["format"] != "FSP1" or result["synthetic"] is not True
                    or result["variant"] != (2 if typed else 1) or result["inline_cb"] != int(inline)
                    or result["filmic"] != int(mode == "filmic") or result["negative_control_rejected"] is not True
                    or result["exact_match"] is not True or result["replacement_sha256"] != baseline_sha
                    or result["native_sha256"] != files[stem + ".dxil"] or result["blocks"] != 0
                    or result["samples"] != []):
                raise ValueError("expected matching successful FSP1 preflight")
            summarize.match_pack((folder / f"{label}.fsr").read_bytes(), result)
            if not re.fullmatch("[0-9a-f]{64}", result["output_sha256"]):
                raise ValueError("invalid output digest")
            hashes.add(result["output_sha256"])
            groups.add((result["width"], result["height"], result["seed"]))
        if len(hashes) != 1:
            raise ValueError("inconsistent inline and separate CBV outputs")
    if len(groups) != 1:
        raise ValueError("mixed grids or seeds")
    return files, groups.pop()


def assemble(source, small, full, name, destination):
    if name not in ("cbv", "cbv-typed"):
        raise ValueError("expected cbv or cbv-typed")
    target = variants.STEM + ".dxil"
    if destination.exists() or any(directory.resolve() in destination.resolve().parents
                                   for directory in (source, small, full)):
        raise ValueError("use a fresh destination separate from inputs")
    before = inventory(source)
    if {key for key in before if key.startswith(variants.STEM + ".")} != {target}:
        raise ValueError("expected a single baseline replacement with no earlier sidecars")
    checks = [approved(folder, name, before[target]) for folder in (small, full)]
    if checks[0][0] != checks[1][0] or [item[1][:2] for item in checks] != [(257, 193), (2560, 1440)]:
        raise ValueError("need the same variant verified on small and full grids")
    changed = checks[1][0]
    if before[target] == changed[target]:
        raise ValueError("identical shader")
    _, cbvs, tsrvs = variants.variant(variants.ref.SHADER.read_text(encoding="utf-8"), name == "cbv-typed")
    variants.audit_psv((source / target).read_bytes(), [], [])
    variants.audit_psv((full / name / target).read_bytes(), cbvs, tsrvs)
    destination.mkdir(parents=True, exist_ok=False)
    after = {**before, **changed}
    # Copy into new files only. A failed preparation cannot modify any input.
    for file in sorted(after):
        old = (full / name if file in changed else source) / file
        new = destination / file
        new.parent.mkdir(parents=True, exist_ok=True)
        with old.open("rb") as src, new.open("xb") as dst:
            shutil.copyfileobj(src, dst)
    if inventory(destination) != after:
        raise ValueError("output digest mismatch, discard the new directory")
    return {"directory": str(destination.resolve()), "files": len(after), "baseline_sha256": before[target],
            "changed": changed, "preflight_grids": [item[1] for item in checks]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="read-only baseline shader-replace directory")
    parser.add_argument("small", type=Path)
    parser.add_argument("full", type=Path)
    parser.add_argument("variant", choices=("cbv", "cbv-typed"))
    parser.add_argument("destination", type=Path, help="fresh directory in scratch storage")
    args = parser.parse_args()
    print(json.dumps(assemble(args.source, args.small, args.full, args.variant, args.destination), indent=2))


if __name__ == "__main__":
    main()
