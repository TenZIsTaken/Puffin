"""CPU-only synthetic mutation tests for the frozen mesh binding audit."""

from collections import defaultdict
from pathlib import Path
import struct
import sys
from types import SimpleNamespace
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_mesh_bind as audit
import translation_packed_audit as packed


def manifest(mode):
    root, width, indices, count = dict(
        adaptive=(17, 12, 3, 0), singles=(16, 8, 0, 0), bundle=(14, 8, 0, 3)
    )[mode]
    lines = [f"source={audit.SOURCE}", f"module={'d'*64}", f"root={root}", f"width={width}",
             f"indexed={indices}", f"bundle={count}", "packed=true",
             "table=[(0, 0, 40, 11), (1, 0, 43, 11), (2, 0, 60, 11)]",
             "roots=[252, 3, 128]", "promoted=[(128, 0, 79, 252)]"]
    lines += ["row=" + x for x in audit.ROWS]
    lines += [f"row={6+j},0,Other(268),{j}" for j in range(indices)]
    lines += [f"{k}={v}" for k, v in audit.profile(mode).items()]
    return "\n".join(lines) + "\n"


def graph(defs):
    obj = object.__new__(audit.Bindings)
    obj.defs = defs.copy()
    obj.registry, obj.names, obj.walk = {}, {}, {}
    obj.hidden_header, obj.hidden_walk = set(), set()
    obj.indexed, obj.width = False, 8
    obj.uses = defaultdict(list)
    obj.owners = {v: (0, i) for i, v in enumerate(defs)}
    for v, expr in defs.items():
        for ref in packed.REF.findall(expr):
            obj.uses[int(ref)].append(v)
    return obj


def load(n, mask=1):
    return ("call %dx.types.ResRet.f32 @dx.op.rawBufferLoad.f32(i32 139, "
            f"%dx.types.Handle %40, i32 %{n}, i32 undef, i8 {mask}, i32 4)")


def split_walk():
    obj = graph({
        1: "phi i32 [ 0, %70 ], [ %21, %90 ]",
        2: "phi i32 [ 0, %70 ], [ %22, %90 ]",
        3: "shl i32 %1, 4",
        4: "add i32 %3, 148",
        5: "add i32 %44, %4",
        6: packed.UMIN + "i32 %5, i32 %41)",
        7: "add i32 %6, %42",
        8: load(7),
        9: packed.PART + "%8, 0",
        10: "bitcast float %9 to i32",
        11: "add i32 %5, 4",
        12: packed.UMIN + "i32 %11, i32 %41)",
        13: "add i32 %12, %42",
        14: load(13),
        15: packed.PART + "%14, 0",
        16: "bitcast float %15 to i32",
        17: packed.PART + "%45, 3",
        18: "bitcast float %17 to i32",
        21: "add i32 %1, 1",
        22: "add i32 %2, 1",
        23: "icmp sge i32 %21, %18",
        24: "icmp uge i32 %22, 256",
        25: "or i1 %23, %24",
    })
    obj.registry = {"16-byte counter": 1, ("fixed", 25): 45, "source base": 44}
    obj.walk = {(36, False): 8, (36, True): 14, (37, False): 50, (37, True): 51}
    obj.pred = {80: {70, 90}}
    obj.loops = {80: {80}}
    obj.order = {70: 35, 80: 36, 90: 38}
    obj.owners = {v: (80 if v <= 16 else 90, j) for j, v in enumerate(obj.defs)}
    obj.g = SimpleNamespace(succ={70: (80,), 90: (91, 80)}, code={
        80: [(v, expr, ()) for v, expr in obj.defs.items() if v <= 16],
        90: [(None, "br i1 %25, ", ())],
    })
    return obj


def clamped_handles():
    call = packed.HANDLE + "createHandleFromHeap(i32 218, i32 "
    ops = {
        1: "icmp slt i32 %1000, 0",
        2: "and i32 %1000, 268435455",
        3: "select i1 %1, i32 606783, i32 %2",
        4: "and i32 %1000, 134217727",
    }
    for index, source in enumerate([3]*34 + [2]*12 + [4]*2):
        limit = 606782 if source == 4 else 999999
        ops[100+index] = packed.UMIN + f"i32 %{source}, i32 {limit})"
        ops[200+index] = call + f"%{100+index}, i1 false, i1 false)"
    for index, sampler in enumerate([65] + [66]*3 + [67]*4):
        ops[300+index] = call + f"{sampler}, i1 true, i1 false)"
    return ops


class MetadataTests(unittest.TestCase):
    def test_exact_profiles(self):
        for mode in audit.MODES:
            text = manifest(mode)
            audit.metadata(text, mode, "d" * 64)
            for other in audit.MODES:
                if other != mode:
                    with self.assertRaises(ValueError):
                        audit.metadata(text, other, "d"*64)

    def test_mutations(self):
        text = manifest("bundle")
        for old, new in [
                ("packed=true", "packed=false"), ("0, 40, 11", "0, 41, 11"),
                ("roots=[252", "roots=[253"), ("79, 252", "78, 252"),
                ("width=8", "width=12"), ("root=14", "root=16"),
                ("bundle=3", "bundle=2"), ("indexed=0", "indexed=1"),
                ("Other(267)", "Other(268)"), ("module=d", "module=f"),
                ("source=4d", "source=4e"), ("SRVS=adaptive", "SRVS=1"),
                ("PACKED_RECORDS", "UNKNOWN"), ("root=14", "root=14\nroot=14"),
                ("root=14", "root=14\nLARP_DRAW_RECORDS=1")]:
            with self.subTest(old=old), self.assertRaises(ValueError):
                audit.metadata(text.replace(old, new), "bundle", "d"*64)

    def test_psv_resource_order_and_flags(self):
        regs = [(1, 252), (1, 3), (1, 128), (2, 2), (2, 1), (2, 0)]
        data = bytes(52) + struct.pack("<8I", 7, 24, 2, 0, 0, 0, 13, 0)
        data += b"".join(struct.pack("<6I", 4, s, r, r, 11, 0) for s, r in regs)
        self.assertEqual(audit.checked_psv(data + b"abc", regs), (bytes(52), b"abc"))
        for pos in range(52, len(data)):
            with self.subTest(pos=pos), self.assertRaises(ValueError):
                audit.checked_psv(data[:pos] + bytes([data[pos] ^ 1]) + data[pos+1:], regs)

    def test_resource_kind_cbsize_and_extra_rows(self):
        def i(n):
            return 4, 3, (n*2,)

        srv = (i(0), (3, 71, ()), "", i(2), i(1), i(1), i(11), i(0), None)
        cb = (i(0), (3, 66, ()), "", i(0), i(0), i(1), i(32), None)
        metadata = (srv,), None, (cb,), None
        audit.checked_resources(metadata, [(2, 1)], 32)
        for data, regs, size in [
                (metadata, [(1, 2)], 32), (metadata, [(2, 1)], 48),
                (((srv,), (), (cb,), None), [(2, 1)], 32),
                (((srv, srv), None, (cb,), None), [(2, 1)], 32),
                ((((*srv[:6], i(12), *srv[7:]),), None, (cb,), None), [(2, 1)], 32)]:
            with self.assertRaises(ValueError):
                audit.checked_resources(data, regs, size)


class OperationTests(unittest.TestCase):
    def test_driver_clamps_and_sampler_domains(self):
        ops = clamped_handles()
        stats = graph(ops).heaps(True)
        self.assertEqual((stats["heap_masked"], stats["heap_null_select"], stats["title"]),
                         (12, 34, 2))
        for pos, old, new in [
                (1, "slt", "ult"), (2, "%1000", "%1001"), (3, "606783", "606782"),
                (4, "134217727", "268435455"), (100, "999999", "1000000"),
                (146, "606782", "606783"), (200, "%100", "%3"),
                (201, "false)", "true)"), (300, "65", "66")]:
            with self.subTest(pos=pos), self.assertRaises(ValueError):
                graph(ops | {pos: ops[pos].replace(old, new)}).heaps(True)

    def test_shift_and_clamp(self):
        ops = {
            1: "lshr i32 %47, 24",
            2: "and i32 %1, 12",
            3: "sub i32 2147483584, %2",
            4: packed.UMIN + "i32 %55, i32 %3)",
            5: "add i32 %4, %2",
        }
        self.assertEqual(graph(ops).shifted(5, 24, True), 55)
        for pos, old, new in [(1, "24", "26"), (2, "12", "15"), (3, "3584", "3588"),
                              (4, "%3", "%2"), (5, "%2", "%3")]:
            with self.subTest(pos=pos), self.assertRaises(ValueError):
                graph(ops | {pos: ops[pos].replace(old, new)}).shifted(5, 24, True)

    def test_fixed_shift_word(self):
        ops = {
            1: packed.HANDLE + "createHandleFromBinding(i32 217, %dx.types.ResBind "
               "{ i32 0, i32 0, i32 0, i8 2 }, i32 0, i1 false)",
            2: packed.HANDLE + "annotateHandle(i32 216, %dx.types.Handle %1, "
               "%dx.types.ResourceProperties { i32 13, i32 32 })",
            3: packed.CBLOAD + "%2, i32 1)",
            4: packed.CBPART + "%3, 0",
            5: "add i32 1, %4",
            6: packed.CBLOAD + "%2, i32 %5)",
            7: packed.CBPART + "%6, 1",
        }
        graph(ops).user_word(7, False, 18)
        for pos, old, new in [(1, "false", "true"), (2, "32", "48"), (3, "1)", "0)"),
                              (4, ", 0", ", 1"), (5, "1,", "2,"), (7, ", 1", ", 2")]:
            with self.assertRaises(ValueError):
                graph(ops | {pos: ops[pos].replace(old, new)}).user_word(7, False, 18)

    def test_raw_lanes(self):
        ops = {1: load(99, 3), 2: packed.PART + "%1, 0", 3: packed.PART + "%1, 1",
               4: "fadd float %2, %3"}
        self.assertEqual(audit.validate_lanes(graph(ops), 1), (40, 99, (0, 1)))
        for changes in [{1: load(99, 1)}, {1: load(99, 7)}, {3: packed.PART + "%1, 0"},
                        {3: packed.PART + "%1, 4"}, {4: "fadd float %2, %2"}]:
            with self.assertRaises(ValueError):
                audit.validate_lanes(graph(ops | changes), 1)

    def test_walk_bounds_and_addresses(self):
        obj = split_walk()
        obj.walk_proof()
        self.assertEqual(obj.hidden_walk, {11, 12, 13, 14})
        for n, old, new in [(1, "0,", "1,"), (2, "%22", "%21"), (11, ", 4", ", 8"),
                            (12, "%41", "%46"), (13, "%42", "%43"), (14, "%40", "%41"),
                            (17, ", 3", ", 2"), (21, ", 1", ", 2"), (23, "sge", "eq"),
                            (24, "256", "257"), (25, "or", "and")]:
            obj = split_walk()
            obj.defs[n] = obj.defs[n].replace(old, new)
            with self.subTest(n=n), self.assertRaises(ValueError):
                obj.walk_proof()
        obj = split_walk()
        obj.uses[13].append(30)
        with self.assertRaises(ValueError):
            obj.walk_proof()

    def test_orphan_chain(self):
        obj = graph({1: "add i32 1, 1", 2: "add i32 %1, 1"})
        obj.g = SimpleNamespace(code={0: [(None, "br i1 %2, ", ())]})
        obj.live()
        obj.g.code[0][0] = (None, "br i1 %1, ", ())
        with self.assertRaises(ValueError):
            obj.live()


if __name__ == "__main__":
    unittest.main()
