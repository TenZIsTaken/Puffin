"""Stage an instrumented historical archive in an empty private directory."""
import argparse
from hashlib import sha1, sha256
import json
from pathlib import Path
import subprocess
import sys
import tarfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
import generate as g


def files_in_head():
    files = {}
    for entry in g.git("ls-tree", "-rz", g.BASE).rstrip(b"\0").split(b"\0"):
        head, name = entry.split(b"\t", 1)
        mode, kind, oid = head.split()
        g.require(kind == b"blob" and mode in (b"100644", b"100755"), "unexpected tree entry")
        files[name.decode("utf-8")] = oid.decode("ascii")
    return files


def inventory(src, originals=None):
    record = {}
    for p in src.rglob("*"):
        g.require(not p.is_symlink() and p.resolve().is_relative_to(src), "tree contains link")
        if p.is_dir():
            continue
        name = p.relative_to(src).as_posix()
        raw = p.read_bytes()
        if originals is not None:
            header = b"blob " + str(len(raw)).encode("ascii") + b"\0"
            g.require(sha1(header + raw).hexdigest() == originals.get(name), f"unexpected blob {name}")
        record[name] = sha256(raw).hexdigest()
    if originals is not None:
        g.require(record.keys() == originals.keys(), "archive and Git tree differ")
    return record


def save(out, name, data):
    raw = json.dumps(data, sort_keys=True, indent=2).encode("utf-8") + b"\n"
    with (out/name).open("xb") as f:
        f.write(raw)
    return sha256(raw).hexdigest()


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("destination", type=Path, help="new directory outside this checkout")
    out = args.parse_args().destination
    g.require(out.is_absolute() and out.resolve() == out and not out.is_relative_to(g.ROOT),
              "expected an absolute private destination")
    diff, receipts = g.generate()
    blobs = files_in_head()
    out.mkdir()
    src = out/"src"
    src.mkdir()
    archive = out/"source.tar"
    g.git("-c", "core.autocrlf=false", "archive", "--format=tar", "--output=" + str(archive), g.BASE)
    with tarfile.open(archive, "r:") as tar:
        for entry in tar:
            if entry.isdir():
                continue
            g.require(entry.isfile() and entry.name in blobs, "unexpected archive entry")
            path = src/entry.name
            g.require(path.resolve().is_relative_to(src), "invalid destination")
            path.parent.mkdir(parents=True, exist_ok=True)
            with tar.extractfile(entry) as f, path.open("xb") as dst:
                dst.write(f.read())
    expected = inventory(src, blobs)
    before = save(out, "original-files.json", expected)
    for path, proof in receipts["files"].items():
        g.require(expected[path] == proof["base_sha256"], "base file differs")
        expected[path] = proof["patched_sha256"]
    with (out/"metering.diff").open("xb") as f:
        f.write(diff)
    subprocess.run(["git", "--no-replace-objects", "-c", "core.autocrlf=false", "apply", "--whitespace=error", "-"],
                   cwd=src, input=diff, check=True)
    result = inventory(src)
    g.require(result == expected, "instrumented tree differs")
    after = save(out, "instrumented-files.json", result)
    receipts.update(original_files_sha256=before, instrumented_files_sha256=after,
                    archive_sha256=sha256(archive.read_bytes()).hexdigest(),
                    total_files=len(result), validated="entire staged source tree")
    print(save(out, "metering.json", receipts))


if __name__ == "__main__":
    main()
