"""Synthetic mesh staging checks without a compiler, GPU or local shader files."""
from copy import deepcopy
from hashlib import sha256
import importlib.util
from pathlib import Path
import sys
import unittest

src = Path(__file__).resolve().parents[1] / "native" / "mesh-grid"
old = sys.path.copy()
try:
    sys.path.insert(0, str(src))
    spec = importlib.util.spec_from_file_location("mesh_grid_pack", src / "pack.py")
    pack = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(pack)
finally:
    sys.path[:] = old


def synthetic():
    cases = []
    for typed in (False, True):
        for bias, counts in [
            (0, [(1, 1), (2, 1), (3, 1), (4, 2)]),
            (4, [(31, 33), (32, 32), (33, 31), (65, 63)]),
            (8, [(63, 65), (64, 64), (65, 64), (127, 128)]),
            (12, [(95, 97), (96, 96), (97, 95), (128, 128)]),
        ]:
            data = pack.model.pack(counts, typed, bias)
            stamp = pack.stamp([(k, r.kind, r.data) for k, r in sorted(data.resources.items())])
            groups = [dict(counts=pair, nondegenerate=pair[1] if pair[0] >= 3 else 0,
                           max_exclusive_bytes={}) for pair in counts]
            cases.append(dict(synthetic_sha256=stamp, typed=typed, bias=bias, groups=groups))
    return dict(cases=cases, groups=32)


class MeshGrid(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.report = synthetic()

    def test_exact_input_and_scanline_digests_bound_to_cpu_preflight(self):
        body = pack.encode(self.report)
        self.assertEqual(len(body), 1286024)
        self.assertEqual(sha256(body).hexdigest(), pack.SHA)
        program = (src / "mesh_grid.cpp").read_text(encoding="utf-8")
        self.assertIn(pack.SHA, program)
        for digest in pack.model.APPROVED:
            self.assertIn(digest, program)
        rasters = pack.scanline.compare_cases(self.report["cases"])
        self.assertEqual([r["peak"] for r in rasters], [3, 159, 321, 416])
        for r in rasters:
            self.assertIn(r["sha256"], program)

    def test_rejects_stale_payload_incomplete_groups_and_truncated_spans(self):
        report = deepcopy(self.report)
        case = report["cases"][0]
        case["typed"] = True
        with self.assertRaisesRegex(ValueError, "changed after"):
            pack.encode(report)
        case["typed"] = False
        for key in (pack.model.ROOT, pack.model.TABLE, 0, 1, 3, 10):
            case["groups"][1]["max_exclusive_bytes"] = {str(key): 1 + 4 * pack.WORDS[pack.HEAP.index(key)]}
            with self.assertRaisesRegex(ValueError, "view too short"):
                pack.encode(report)
        case["groups"].pop()
        with self.assertRaisesRegex(ValueError, "four groups"):
            pack.encode(report)

    def test_half_open_both_windings_overlap_degenerate_and_screen_edges(self):
        a, b, c, d = (0, 0), (4, 0), (4, 4), (0, 4)
        top, bottom = (a, b, c), (a, d, c)
        raster = pack.scanline.raster
        self.assertEqual(raster([top, bottom, (d, d, a)], 4), [1] * 16)
        self.assertEqual(raster([top, top[::-1]], 4),
                         [2 * int(x >= y) for y in range(4) for x in range(4)])
        self.assertEqual(raster([bottom], 4), [int(x < y) for y in range(4) for x in range(4)])
        with self.assertRaisesRegex(ValueError, "bounds"):
            raster([(a, b, (-1, 1))], 4)

    def test_rounded_address_provenance_is_rejected(self):
        code = """; Mesh Shader
; NumThreads=(128,1,1)
define void @main() {
%1 = call i32 @dx.op.groupId.i32(i32 94, i32 0)
%2 = uitofp i32 %1 to float
%3 = fptoui float %2 to i32
%4 = call %dx.types.Handle @dx.op.createHandleFromHeap(i32 218, i32 %3, i1 false, i1 false)
ret void
}"""
        with self.assertRaisesRegex(ValueError, "rounded arithmetic"):
            pack.address_check(code)


if __name__ == "__main__":
    unittest.main()
