"""Small synthetic SDK-text fixtures. These are never compiled, submitted or timed."""
from itertools import count
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_packed_audit as audit


def fixture(packed, dense=False, integer=False):
    # Independent layouts in DWORDs. This synthetic CFG has all its groups in
    # sequence, so it exercises the address checker without real shader text.
    lines = ["; Mesh Shader", "define void @main() {"]
    ids = count(1000)

    def emit(op, dst=None):
        dst = dst or next(ids)
        lines.append(f"%{dst} = {op}")
        return f"%{dst}"

    def binding(n, space, kind):
        return emit("call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, "
                    f"%dx.types.ResBind {{ i32 {n}, i32 {n}, i32 {space}, i8 {kind} }}, i32 {n}, i1 false)")

    def annotate(v, kind, size):
        return emit("call %dx.types.Handle @dx.op.annotateHandle(i32 216, "
                    f"%dx.types.Handle {v}, %dx.types.ResourceProperties {{ i32 {kind}, i32 {size} }})")

    def cb(row, component):
        buf = emit(f"call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle {user}, i32 {row})")
        return emit(f"extractvalue %dx.types.CBufRet.i32 {buf}, {component}")

    def read(handle, address, width):
        v = emit("call %dx.types.ResRet.f32 @dx.op.rawBufferLoad.f32(i32 139, "
                 f"%dx.types.Handle {handle}, i32 {address}, i32 undef, i8 {(1 << width)-1}, i32 4)")
        return [emit(f"extractvalue %dx.types.ResRet.f32 {v}, {lane}") for lane in range(width)]

    def address(base, shift, clamp):
        s = emit(f"lshr i32 {bias}, {shift}")
        b = emit(f"and i32 {s}, 12")
        if clamp:
            bound = emit(f"sub i32 2147483584, {b}")
            base = emit(f"call i32 @dx.op.binary.i32(i32 40, i32 {base}, i32 {bound})")
        return emit(f"add i32 {base}, {b}")

    user = annotate(binding(0, 0, 2), 13, 48 if dense else 80)
    zero = cb(1, 0) if dense else cb(4, 1)
    bias = cb(emit(f"add i32 {1 if dense else 4}, {zero}"), 1 if dense else 2)
    srv = []
    for slot in range(3):
        if dense:
            word = cb(emit(f"add i32 {(slot+6)//4}, {zero}"), (slot+6) % 4)
            h = emit(f"call %dx.types.Handle @dx.op.createHandleFromHeap(i32 218, i32 {word}, i1 false, i1 false)")
        else:
            h = binding(slot, 2, 0)
        srv.append(annotate(h, 11, 0))
    aux = annotate(binding(128, 1, 0), 11, 0)
    high = emit(f"lshr i32 {bias}, 16")
    root = emit(f"mul i32 {high}, 912")
    lines.append("br label %1")
    for head, slot, offset, size in [(1, 1, 24, 15), (16, 1, 4, 7), (23, 0, 64, 15), (38, 0, 44, 7)]:
        tail = head+size-1
        lines.append(f"; <label>:{head}")
        next_i, next_w = next(ids), next(ids)
        i = emit(f"phi i32 [ 0, %{head-1} ], [ %{next_i}, %{tail} ]")
        w = emit(f"phi i32 [ 0, %{head-1} ], [ %{next_w}, %{tail} ]")
        j = i
        if not packed:
            negative = emit(f"ashr i32 {i}, 31")
            correction = emit(f"lshr i32 {negative}, 30")
            j = emit(f"add i32 {i}, {correction}")
        multiple = emit(f"and i32 {j}, -4")
        displacement = emit(f"add i32 {multiple}, {offset}")
        loc = emit(f"add i32 {root}, {displacement}")
        value, = read(srv[2], address(loc, 24, True), 1)
        data = emit(f"bitcast float {value} to i32")
        if packed:
            rem = emit(f"and i32 {i}, 3")
        else:
            masked = emit(f"and i32 {j}, 536870908")
            rem = emit(f"sub i32 {i}, {masked}")
        shift = emit(f"shl i32 {rem}, 3")
        desc = emit(f"or i32 {shift}, 524288")
        bits = emit(f"and i32 {desc}, 31")
        if packed and integer:
            shifted = emit(f"lshr i32 {data}, {bits}")
            idx = emit(f"and i32 {shifted}, 255")
        elif packed:
            idx = emit(f"call i32 @dx.op.tertiary.i32(i32 52, i32 8, i32 {bits}, i32 {data})")
        else:
            shifted = emit(f"lshr i32 {data}, {bits}")
            n = emit(f"call i32 @dx.op.tertiary.i32(i32 52, i32 7, i32 16, i32 {desc})")
            k = emit(f"call i32 @dx.op.tertiary.i32(i32 52, i32 5, i32 16, i32 {desc})")
            big = emit(f"icmp uge i32 {n}, 32")
            one = emit(f"shl i32 1, {k}")
            low = emit(f"sub i32 {one}, 1")
            mask = emit(f"select i1 {big}, i32 -1, i32 {low}")
            idx = emit(f"and i32 {shifted}, {mask}")
        base = emit(f"mul i32 {idx}, 60")
        sets = ({0: [(14, 1), (0, 3)], 5: [(3, 4), (11, 2)], 8: [(7, 1)],
                 10: [(3, 4), (11, 2)], 13: [(7, 1)]} if size == 15
                else {0: [(14, 1)], 1: [(0, 4), (4, 4), (8, 2), (13, 1)]})
        for block in range(head, tail+1):
            if block != head:
                lines.extend((f"br label %{block}", f"; <label>:{block}"))
            for start, width in sets.get(block-head, []):
                for pos in range(start, start+width, width if packed else 1):
                    addr = emit(f"add i32 {base}, {pos*4}") if pos else base
                    for value in read(srv[slot], address(addr, 28-2*slot, not packed), width if packed else 1):
                        emit(f"bitcast float {value} to i32")
            if size == 7 and block == head+1:
                low = emit(f"and i32 {bias}, 3")
                inc = emit(f"shl i32 {low}, 2")
                read(aux, emit(f"add i32 148, {inc}"), 1)
        emit(f"add i32 {i}, 1", next_i)
        emit(f"add i32 {w}, 1", next_w)
        eq = emit(f"icmp eq i32 %{next_i}, {high}")
        guard = emit(f"icmp uge i32 %{next_w}, 256")
        done = emit(f"or i1 {eq}, {guard}")
        lines.append(f"br i1 {done}, label %{tail+1}, label %{head}")
    lines.extend(("; <label>:45", "ret void", "}"))
    return "\n".join(lines)


class AuditTests(unittest.TestCase):
    def setUp(self):
        self.a = fixture(False)
        self.b = fixture(True)

    def test_addresses_and_masks_in_both_domains(self):
        for dense in (False, True):
            report = audit.compare(fixture(False, dense), fixture(True, dense))
            a, b = report["before"], report["after"]
            self.assertEqual((a["record_calls"], b["record_calls"]), (60, 26))
            self.assertEqual((a["raw_calls"], b["raw_calls"]), (66, 32))
            self.assertEqual(a["record_dwords"], b["record_dwords"])
            self.assertTrue(report["residual"]["equal"])
            self.assertEqual([row["calls"] for row in b["loops"]], [8, 5, 8, 5])

    def test_integer_path_proves_every_shift_and_low_byte(self):
        for dense in (False, True):
            base = fixture(False, dense)
            integer = fixture(True, dense, integer=True)
            report = audit.compare(base, integer)
            self.assertEqual(report["after"]["byte_selection"], "lshr_and_255")
            self.assertTrue(report["residual"]["equal"])
            for old, new in [(", 255\n", ", 254\n"), (", 255\n", ", 511\n"),
                             (", 31\n", ", 15\n"), ("shl i32", "ashr i32")]:
                self.assertIn(old, integer)
                with self.subTest(field=old, value=new), self.assertRaises(ValueError):
                    audit.compare(base, integer.replace(old, new, 1))

    def test_reject_address_changes(self):
        for old, new in [(", 56\n", ", 52\n"), (", 912\n", ", 913\n"), (", 60\n", ", 56\n"),
                         (", 24\n", ", 20\n"), (", 26\n", ", 28\n"), ("2147483584", "2147483583"),
                         (", 524288\n", ", 262144\n"), ("i32 52, i32 8", "i32 52, i32 7")]:
            self.assertIn(old, self.b)
            with self.subTest(field=old), self.assertRaises(ValueError):
                audit.compare(self.a, self.b.replace(old, new, 1))

    def test_reject_unproven_base_extraction(self):
        for old, new in [("536870908", "536870904"), ("i32 52, i32 5", "i32 52, i32 4"),
                         (", 31\n", ", 30\n"), (", 30\n", ", 31\n"), ("icmp uge", "icmp ugt")]:
            self.assertIn(old, self.a)
            with self.subTest(field=old), self.assertRaises(ValueError):
                audit.compare(self.a.replace(old, new, 1), self.b)

    def test_reject_unknown_handle_and_mixed_domains(self):
        with self.assertRaises(ValueError):
            audit.compare(self.a, fixture(True, True))
        with self.assertRaisesRegex(ValueError, "metadata"):
            audit.compare(self.a, self.b + "\n!dx.resources = !{!0}\n")
        for old, new in [("i32 11, i32 0", "i32 4107, i32 0"), ("i8 0 },", "i8 1 },"),
                         ("i32 13, i32 80", "i32 13, i32 64")]:
            with self.subTest(field=old), self.assertRaises(ValueError):
                audit.compare(self.a, self.b.replace(old, new, 1))
        dense = fixture(True, True)
        with self.assertRaises(ValueError):
            audit.compare(fixture(False, True), dense.replace("i1 false, i1 false", "i1 false, i1 true", 1))

    def test_reject_masks_status_and_overfetch(self):
        for old, new in [("i8 7, i32 4)", "i8 5, i32 4)"), ("i8 7, i32 4)", "i8 15, i32 4)"),
                         ("i8 15, i32 4)", "i8 15, i32 8)"), ("i32 undef", "i32 0")]:
            with self.subTest(field=old), self.assertRaises(ValueError):
                audit.compare(self.a, self.b.replace(old, new, 1))
        with self.assertRaises(ValueError):
            audit.record_fields(56, (0, 1))
        line = next(s for s in self.b.splitlines() if "extractvalue %dx.types.ResRet" in s and s.endswith(", 1"))
        for c in ("0", "4"):
            with self.assertRaises(ValueError):
                audit.compare(self.a, self.b.replace(line, line[:-1]+c, 1))

    def test_reject_extra_or_repeated_read(self):
        load = next(s for s in self.b.splitlines() if "rawBufferLoad" in s and "i8 15" in s)
        more = "%90000 = " + load.split(" = ")[1]
        with self.assertRaises(ValueError):
            audit.compare(self.a, self.b.replace(load, load+"\n"+more))

    def test_reject_watchdog_or_counter_change(self):
        for old, new in [(", 256\n", ", 257\n"), ("label %16, label %1", "label %1, label %16"),
                         ("or i1 ", "and i1 "), ("phi i32 [ 0", "phi i32 [ 1")]:
            self.assertIn(old, self.b)
            with self.subTest(field=old), self.assertRaises(ValueError):
                audit.compare(self.a, self.b.replace(old, new, 1))

    def test_ordinary_math_and_lane_consumers_are_still_compared(self):
        lines = [s for s in self.b.splitlines() if "bitcast float" in s]
        swapped = self.b.replace(lines[2], lines[2].split(" = ")[0]+" = "+lines[3].split(" = ")[1])
        result = audit.compare(self.a, swapped)
        self.assertEqual(result["residual"]["changed_positions"], 1)
        self.assertTrue(result["residual"]["first_changes"][0]["inside_target_loop"])
        extra = self.b.replace("ret void", "%90001 = fmul fast float 1.0, 1.0\nret void")
        result = audit.compare(self.a, extra)
        self.assertFalse(result["residual"]["equal"])
        self.assertFalse(result["residual"]["first_changes"][0]["inside_target_loop"])
        with patch.object(audit, "audit", return_value=result), patch.object(sys, "argv", [
                "audit.py", "--dxc", __file__, "fixture"]), patch("builtins.print"), self.assertRaises(SystemExit):
            audit.main()


if __name__ == "__main__":
    unittest.main()
