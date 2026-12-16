"""Audit original b7a8 reads and coverage when every typed row selects header 3.

Run before the grouped device fixture. This checks the synthetic workload,
not the separate proof that the grouped shader uses the correct b0 row.
"""
import argparse
from hashlib import sha256
from pathlib import Path
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pack
import scanline
import translation_mesh_exports as model
from translation_mesh_prefix_audit import require


COUNTS = (
    ((1, 1), (2, 1), (3, 1), (4, 2)),
    ((31, 33), (32, 32), (33, 31), (65, 63)),
    ((63, 65), (64, 64), (65, 64), (127, 128)),
    ((95, 97), (96, 96), (97, 95), (128, 128)),
)
# Active prefix, typed-row mask, whether the typed lookup is redirected.
TESTS = ((4, 10, False), (4, 0, True), (4, 15, True), (4, 5, True), (4, 10, True),
         (4, 1, True), (4, 2, True), (4, 4, True), (4, 8, True),
         (1, 1, True), (2, 2, True), (3, 4, True))


def source_bytes():
    # Independently join both generated b0 records and all thirteen resources
    # to the byte-for-byte archive, including the unchanged typed lookup.
    data = bytearray(b"MSGRID01")
    for typed in (False, True):
        for shift, counts in enumerate(COUNTS):
            resources = model.pack(counts, typed, 4*shift).resources
            data += pack.u32(int(typed), 4*shift, *resources[model.USER].data)
            for pair in counts:
                data += pack.u32(*pair)
            for key in pack.HEAP:
                r = resources[key]
                data += pack.u32(r.kind, len(r.data), *r.data)
    return data


def normalized_reads(state):
    # Buffer<float4> has one typed lookup per lane in the typed path.
    # Compare all downstream addresses, including the texture coordinates.
    result = {}
    for key, reads in state.read_trace.items():
        result[key] = []
        for op, args in reads:
            if op == 68:
                require(args == (1, state.group, None), "typed address or descriptor")
                args = (1, 3, None)
            result[key].append((op, args))
    return result


def prove(program, shift, counts):
    direct, typed = [model.pack(counts, t, 4*shift) for t in (False, True)]
    require(all(direct.resources[k] == typed.resources[k] for k in pack.HEAP), "different non-b0 inputs")
    mapped = list(typed.resources[1].data)
    require(len(mapped) == 64 and mapped[:16:4] == [0, 1, 2, 3], "unexpected typed input")
    mapped[:16:4] = [3]*4
    lookup = model.Resource(10, tuple(mapped))
    # Keep the original four geometry headers and data. Only the expected
    # outputs passed to the interpreter change for the remapped typed path.
    typed_counts = (counts[-1],)*4
    ordinary = model.Pack({**direct.resources, 1: lookup}, counts, False, direct.bias)
    remapped = model.Pack({**typed.resources, 1: lookup}, typed_counts, True, typed.bias)
    reference = program.run(typed, 3)
    model.geometry(reference, typed)
    for x in range(4):
        original = program.run(direct, x)
        identity = program.run(typed, x)
        model.geometry(original, direct)
        model.geometry(identity, typed)
        first, second = program.run(ordinary, x), program.run(remapped, x)
        model.geometry(first, ordinary)
        model.geometry(second, remapped)
        require(not first.reads[1] and first.exports == original.exports
                and first.read_trace == original.read_trace and first.branches == original.branches,
                "direct path depends on typed resource")
        require(second.reads[1] == 128 and second.high[1] == 4*(x+1)
                and second.heap_indices == reference.heap_indices
                and second.wave_values == reference.wave_values
                and second.exports == reference.exports and second.branches == reference.branches
                and normalized_reads(second) == normalized_reads(reference), "unsafe group remap")

    for index, (rows, mask, redirect) in enumerate(TESTS):
        words = []
        emitted = []
        for y in range(4):
            use_typed = bool(mask & (1 << y))
            words.extend((typed if use_typed else direct).resources[model.USER].data)
            if y < rows:
                emitted.extend(typed_counts if redirect and use_typed else counts)
        image = scanline.expected(emitted, 4*shift)
        active = sum(p for v, p in emitted if v >= 3)
        require(image["peak"] == active <= 2048, "coverage precision")
        table = mapped if redirect else typed.resources[1].data
        print(f"grid={shift*len(TESTS)+index} rows={rows} mask={mask} remap={int(redirect)} "
              f"triangles={sum(p for _, p in emitted)} nondegenerate={active} "
              f"lookup={sha256(pack.u32(*table)).hexdigest()} b0={sha256(pack.u32(*words)).hexdigest()} "
              f"image={image['sha256']}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inputs", type=Path)
    parser.add_argument("control", type=Path)
    parser.add_argument("--dxc", type=Path, default=shutil.which("dxc"))
    args = parser.parse_args()
    require(args.inputs.stat().st_size == 1286024 and args.control.stat().st_size == 12736, "size")
    require(args.dxc and Path(args.dxc).is_file(), "SDK dxc required")
    archive = args.inputs.read_bytes()
    require(sha256(archive).hexdigest() == pack.SHA and archive == source_bytes(), "input archive")
    require(sha256(args.control.read_bytes()).hexdigest() == model.APPROVED[0], "wrong original MS")
    text = subprocess.run([str(args.dxc), "-dumpbin", str(args.control)], capture_output=True,
                          text=True, timeout=20, check=True).stdout
    pack.address_check(text)
    program = model.Program(text, 0)
    for shift, counts in enumerate(COUNTS):
        prove(program, shift, counts)


if __name__ == "__main__":
    main()
