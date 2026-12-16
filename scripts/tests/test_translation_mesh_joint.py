"""Synthetic and mutation tests for the joint archived shader verifier."""
from dataclasses import replace
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_mesh_joint as j
from test_translation_pixel_biased import SUBSET, sparse, mutate, num, vec, NO


FIRST, SECOND, THIRD, NO_A, NO_B = j.PILOT
KEY = FIRST.split("+")[0]
LAYOUT = j.mesh.Layout(17, 12, 3, (
    (0, 0, "Table", 0), (1, 1, "Table", 0), (2, 2, "Table", 0),
    (3, 4, "Constants", 0), (4, 0, j.mesh.ZERO, 0), (5, 0, "Other(267)", 0),
    (6, 0, j.mesh.INDEXED, 0), (7, 0, j.mesh.INDEXED, 1), (8, 0, j.mesh.INDEXED, 2)))
SLOTS = {"ms": j.packet.Layout(511, 4), "ps": j.packet.Layout(31, 2)}
COMMON = replace(SUBSET, offset=12, suffix=20, heap=1)
SIBLING = ([(2, 0), (0, 55), (0, 120), (1, 9)], 16)
PLAN = j.compose(KEY, LAYOUT, SLOTS, SIBLING, COMMON)


def plans():
    other = j.Record(8, ((1, 0), (0, 55), (0, 147), (1, 5), (1, 10), (2, 0)),
                     replace(PLAN.ps, suffix=28))
    return {FIRST: PLAN, SECOND: other, THIRD: other, NO_A: None, NO_B: None}


def log():
    lines = ["running 1 test"]
    for key, start, entries, suffix, width in [
        (FIRST, 9, "2:0,0:55,0:120,1:9", 24, 28),
        (SECOND, 8, "1:0,0:55,0:147,1:5,1:10,2:0", 28, 32),
        (THIRD, 8, "1:0,0:55,0:147,1:5,1:10,2:0", 28, 32),
    ]:
        lines.append(f"joint {key} start={start} entries={entries} offset=16 suffix={suffix} width={width}"
                     " heap=1 raw=128:24,130:16 selectors=128:0:55:24,129:1:50:16,130:0:50:16")
    lines += [f"joint-refused {NO_A} reason=mesh", f"joint-refused {NO_B} reason=mesh",
              "joint-summary pairs=5 accepted=3 refused=2",
              "test emit::bitcode::relocate_pixel::tests::joint::archived_joint_records ... ok",
              "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 1.23s"]
    return "\r\n".join(lines)


def wide(projected):
    """Place a sparse promoted-root PS at 16, with two fields at 24 and 25."""
    ops = sparse(projected)
    ops = mutate(ops, 2, args=(num(216), 1, vec(13, 112 if projected else 96)))
    ops = mutate(ops, 3, args=(num(59), 2, num(4)))
    ops = mutate(ops, 12, args=(num(4), 4))
    if projected:
        ops = mutate(ops, 6, args=(num(218), num(1), NO, NO))
        ops = mutate(ops, 8, args=(num(6), 4))
    return ops


class JointRecords(unittest.TestCase):
    def test_suffix_uses_unpadded_start_and_distinct_representations(self):
        self.assertEqual(PLAN.fields(), {9: ("t252", 2, 0), 10: ("t252", 0, 55),
                                         11: ("t252", 0, 120), 12: ("t252", 1, 9),
                                         24: ("biased_byte", 0, 55, 128, 24),
                                         25: ("biased_byte", 0, 50, 130, 16)})
        self.assertEqual((PLAN.ps.offset, PLAN.ps.suffix, PLAN.ps.width), (16, 24, 28))
        self.assertEqual(PLAN.ps.complete.regs - PLAN.ps.regs, {129})
        self.assertEqual((COMMON.offset, COMMON.suffix), (12, 20))
        self.assertIsNone(j.compose(j.DECLINED, LAYOUT, SLOTS, None, COMMON))

    def test_refusal_and_invalid_padding(self):
        for args in [
            (KEY, LAYOUT, SLOTS, None, COMMON),
            (j.DECLINED, LAYOUT, SLOTS, SIBLING, COMMON),
            (KEY, LAYOUT, SLOTS, (SIBLING[0], 12), COMMON),
            (KEY, LAYOUT, SLOTS, (SIBLING[0], 20), COMMON),
            (KEY, LAYOUT, SLOTS, ([(4, 1), *SIBLING[0][1:]], 16), COMMON),
            (KEY, LAYOUT, SLOTS, ([(0, 55)] * 4, 16), COMMON),
            (KEY, LAYOUT, SLOTS, ([(1, 1 << 14), *SIBLING[0][1:]], 16), COMMON),
            (KEY, LAYOUT, {**SLOTS, "ms": j.packet.Layout(1023, 4)}, SIBLING, COMMON),
            (KEY, LAYOUT, {**SLOTS, "ps": j.packet.Layout(29, 2)}, SIBLING, COMMON),
            (KEY, LAYOUT, SLOTS, SIBLING, replace(COMMON, heap=2)),
            (KEY, LAYOUT, SLOTS, SIBLING, replace(COMMON, suffix=24)),
        ]:
            with self.subTest(args=args), self.assertRaises(ValueError):
                j.compose(*args)

    def test_real_displacement_arithmetic_against_sparse_control(self):
        left, right = wide(False), wide(True)
        result = j.pixel.compare(left, right, SLOTS["ps"], PLAN.ps)
        self.assertEqual(result["required_unbiased_end"], {128: 24, 130: 16})
        self.assertEqual(result["raw_loads"], 3)
        # Alias MS, its padding, the old offset, the PS's own ordinary
        # fields, a suffix padding lane, or the unselected register.
        for index, fields in [
            (3, {"args": (num(59), 2, num(3))}),
            (12, {"args": (num(2), 4)}),
            (8, {"args": (num(5), 4)}),
            (10, {"traits": (2,)}),
            (11, {"traits": (0,)}),
            (6, {"args": (num(218), num(2), NO, NO)}),
            (34, {"args": (14, num(4))}),
            (17, {"args": (num(16), 11)}),
        ]:
            with self.subTest(index=index), self.assertRaises(ValueError):
                j.pixel.compare(left, mutate(right, index, **fields), SLOTS["ps"], PLAN.ps)
        with self.assertRaises(ValueError):
            j.pixel.compare(mutate(left, 12, args=(num(3), 4)), right, SLOTS["ps"], PLAN.ps)

    def test_full_receipt_and_gates(self):
        text = log()
        j.receipt(text, plans())
        for before, after in [
            ("start=9", "start=12"), ("offset=16", "offset=12"), ("suffix=24", "suffix=20"),
            ("width=32", "width=30"), ("2:0,0:55", "0:55,2:0"), ("0:120", "0:119"),
            ("128:24,130:16", "130:16,128:24"), ("129:1:50", "129:0:50"),
            ("130:0:50", "130:1:50"), ("accepted=3", "accepted=5"),
            ("1 passed", "0 passed"), ("archived_joint_records", "archived_fed_packets"),
            ("reason=mesh", "reason=pixel"), (SECOND, THIRD), (NO_A, NO_B),
            ("running 1 test", "running 1 test\nskipped "+FIRST),
        ]:
            self.assertIn(before, text)
            with self.subTest(before=before), self.assertRaises(ValueError):
                j.receipt(text.replace(before, after, 1), plans())
        for malformed in (text + "\n" + text, text + "\nerror: stopped", text[:-12],
                          text.replace(text.splitlines()[4], "")):
            with self.assertRaises(ValueError):
                j.receipt(malformed, plans())
        with self.assertRaises(ValueError):
            j.receipt(text, {**plans(), NO_A: PLAN})

    def test_inventory_requires_fallback_and_forbids_rejected_modules(self):
        with TemporaryDirectory() as tmp:
            folder = Path(tmp)
            for key in j.PILOT:
                for label in ("ordinary.ms", "ordinary.ps", "joint.ms", "joint.ps", "fallback.ps"):
                    if key not in (NO_A, NO_B) or label.startswith("ordinary"):
                        (folder / f"{key.replace('+', '.')}.{label}.dxil").write_bytes(b"test")
            files = j.inventory(folder, plans())
            self.assertEqual(sum(map(len, files.values())), 19)
            extra = folder / f"{NO_B.replace('+', '.')}.joint.ms.dxil"
            extra.write_bytes(b"unwanted")
            with self.assertRaises(ValueError):
                j.inventory(folder, plans())
            extra.unlink()
            files[THIRD]["fallback.ps"].unlink()
            with self.assertRaises(ValueError):
                j.inventory(folder, plans())

    def test_selector_and_binary_provenance(self):
        data = [b"a", b"b", b"c", b"d", b"e"]
        def fingerprint(control, values):
            return j.reference_digest(FIRST, LAYOUT, SLOTS, SIBLING, control, *values)
        original = fingerprint(COMMON, data)
        for i in range(5):
            self.assertNotEqual(original, fingerprint(COMMON, data[:i] + [b"changed"] + data[i+1:]))
        other = replace(COMMON, selectors=((128, 0, 50, 24), (129, 1, 50, 16), (130, 0, 55, 16)))
        self.assertNotEqual(original, fingerprint(other, data))

    def test_dxbc_final_block_boundaries(self):
        for n, expected in [(55, "842e55534ba93daa93e94bd5af9b0c03"),
                            (56, "00f9cc964ff2ec81959d4a3f092ce63f"),
                            (64, "f42eb06ca921c878e435e3b8d4f92b13"),
                            (120, "882fce4f4c95194392e7adefd53fe343")]:
            self.assertEqual(j.dxbc_checksum(bytes(range(n))).hex(), expected)


if __name__ == "__main__":
    unittest.main()
