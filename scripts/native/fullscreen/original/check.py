"""Check one immutable FS_PROBE_4 input set using only the archived original programs."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from native.fullscreen import inventory, physical, pso


def need(ok, message):
    if not ok:
        raise ValueError(message)


def stream(root):
    """In-memory input to the original-only checker. No external file names in the stream."""
    from blake3 import blake3
    file = root / "inventory.txt"
    physical.regular(root, directory=True)
    physical.regular(file)
    need(file.stat().st_size <= 65536, "oversize receipt")
    raw = file.read_bytes()
    need(raw.startswith(b"FS_PROBE_4\n"), "requires the physical original-input format")
    verified = inventory.inspect(root, require_physical=True)
    need(verified.get("original_input_check") is True and verified["missing"] == ["original_output_replay"]
         and verified["recording"]["inventory_blake3"] == blake3(raw).hexdigest(), "incomplete evidence")
    f = inventory.parse(raw.decode("utf-8"))
    dynamic = verified["dynamic"]
    indexed = verified["pipeline"]["vs_addressing"] == "indexed"
    stride = int(re.search(r" stride=(\d+) ", f["vs_position"])[1])
    data = bytearray(b"PFGOR001")

    def words(*values):
        data.extend(struct.pack(f"<{len(values)}I", *values))

    def segment(name, key, expected=0):
        if expected:
            size, digest = expected, f[key]
        else:
            row, rows, digest = f[key].split(",")
            size = int(row) * int(rows)
        path = root / name
        need(0 < size <= 128 << 20 and len(data) + size + 4 <= 640 << 20
             and physical.regular(path).st_size == size, "invalid private segment")
        payload = path.read_bytes()
        need(len(payload) == size and blake3(payload).hexdigest() == digest, "segment changed")
        words(size)
        data.extend(payload)

    def descriptor(prefix, suffix):
        r = physical.array(f, prefix + "srv" + suffix, 14)
        v = physical.array(f, prefix + "view" + suffix, 10, physical.MAX32)
        data.extend(struct.pack("<14Q10I", *r, *v))
        return v[7] if v[1] == 5 else 1

    width, height = verified["size"]
    words(width, height, int(indexed), stride, dynamic["stencil"], *dynamic["blend"])
    words(dynamic["target_flags"])
    words(*dynamic["vertex"], *([0]*8 if indexed else []))
    for name, n in (("pixel_words", 12), ("table_indices", 26), ("table_words", 26), ("physical_gpu_shifts", 3)):
        words(*inventory.dwords(f[name], n))
    for name in ("before", "after"):
        segment(name+".bin", name+"_blake3", width*height*4)
    segment("vs_positions.bin", "vs_file[positions]")
    segment("vs_b128.bin", "vs_file[b128]")
    descriptor("vs_physical_", "")
    segment("vs_texel.bin", "vs_file[texel]")
    for i in range(26):
        count = 1 if i < 3 else descriptor("physical_", f"[{i-3}]")
        for j in range(count):
            segment(f"ps_{i:02}_{j:03}.bin", f"physical_file[{i},{j}]")
    need(file.read_bytes() == raw, "inventory changed during assembly")
    return data, verified


def run(root, exe, static):
    need(exe.is_absolute() and exe.is_file(), "absolute private executable required")
    if static:
        fields = pso.receipt(root)
        proof = pso.inspect(root, fields)
        payload = b""
    else:
        payload, proof = stream(root)
    executable = hashlib.sha256(exe.read_bytes()).hexdigest()
    proc = subprocess.run([str(exe), "--pso" if static else "--original", str(root)],
                          input=payload, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=90)
    need(proc.returncode in ((0,) if static else (0, 2)) and not proc.stderr,
         "checker failed " + proc.stderr.decode(errors="replace")[:512])
    result = json.loads(proc.stdout)
    need(hashlib.sha256(exe.read_bytes()).hexdigest() == executable, "checker changed")
    need(result.get("fixture") is False and result["vendor"] == 0x10DE
         and len(result["different"]) == 2 and all(type(n) is int and 0 <= n <= result["bytes"]
                                                 for n in result["different"])
         and (result["different"] == [0, 0]) == (proc.returncode == 0), "inconsistent checker output")
    if static:
        need(proof == pso.inspect(root, pso.receipt(root)) and result["draws"] == 0
             and result["bytes"] == 0 and result["indexed"] == (proof["vs_addressing"] == "indexed"),
             "pipeline changed")
    else:
        need(proof == inventory.inspect(root, require_physical=True) and result["draws"] == 2
             and result["bytes"] == 4*proof["size"][0]*proof["size"][1]
             and result["indexed"] == (proof["pipeline"]["vs_addressing"] == "indexed"), "input or mode changed")
    return dict(scope="original PSO creation only" if static else "one original draw replayed twice from the same seed",
                output_exact=None if static else proc.returncode == 0,
                score=False, executable_sha256=executable, input_sha256=hashlib.sha256(payload).hexdigest(),
                result=result, evidence=proof)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("directory", type=Path)
    cli.add_argument("exe", type=Path)
    cli.add_argument("--pso-only", action="store_true")
    cli.add_argument("--out", type=Path, required=True)
    args = cli.parse_args()
    report = run(args.directory.absolute(), args.exe, args.pso_only)
    with args.out.open("x", encoding="utf-8") as out:
        json.dump(report, out, indent=2, sort_keys=True)
    print(json.dumps(report["result"]))
    if report["output_exact"] is False:
        raise SystemExit("original draw differs from captured output")
