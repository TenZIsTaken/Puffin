"""Independent mutations for the fixed-root pixel page proof."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_pixel_pages as pages
from test_translation_pixel_biased import SUBSET, sparse
from test_translation_pixel_projection import LAYOUT, NO, Op, mutate, num, vec


def programs():
    # Use the distinct old t129 selector and the projected t128/t130 fields
    # from the raw heap test. The new arm must keep *all three* original
    # handles, including the two selected roots.
    old = sparse(False)
    original = {o.result: o for o in old}
    new = []
    for op in sparse(True):
        if op.result in (6, 7):
            continue
        if op.result in (25, 29):
            new.extend([original[op.result - 3], original[op.result - 2]])
        if op.result in (25, 29, 30):
            op = replace(op, args=(*op.args[:1], original[op.result].args[1], *op.args[2:]))
        new.append(op)
    return old, new


def logs():
    def sdk(test, lines):
        return "\n".join(["running 1 test", *lines,
                          f"test emit::bitcode::relocate_pixel::tests::{test} ... ok",
                          "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; "
                          "444 filtered out; finished in 1.25s"])
    first = []
    second = ["device limits heap=999999 title=606782"]
    for pair in pages.joint.PILOT:
        first.append(f"pages {pair} offset=8 suffix=12 heap=606783 raw=128:24,130:16 "
                     "selectors=128:0:55:24,129:1:50:16,130:0:50:16")
        second.extend([f"segment {pair} ms mask=00000000000000ff zero=4",
                       f"segment {pair} ps mask=000000000000000d zero=2",
                       f"relocated {pair} offset=8 width=4"])
    first.append("pages projection pairs=5 accepted=5")
    second.append("pixel relocation checked=5 accepted=5 linked=0")
    return sdk("archived_fed_packets", first), sdk("archived_relocate_pixel", second)


class FixedRootPages(unittest.TestCase):
    def test_retain_all_handles_and_only_selected_bias_changes(self):
        old, new = programs()
        proof = pages.compare(old, new, LAYOUT, SUBSET)
        self.assertEqual(proof["loads_by_reg"], {128: 2, 129: 1, 130: 1})
        self.assertEqual(proof["selected_loads"], 3)
        self.assertEqual(proof["required_unbiased_end"], {128: 24, 130: 16})
        self.assertEqual((proof["added_b0_rows"], proof["added_fields"]), (1, 2))
        with self.assertRaises(ValueError):
            pages.compare(old, sparse(True), LAYOUT, SUBSET)

    def test_direct_bias_without_literal_is_also_bound_to_its_root(self):
        old, new = programs()
        for arm, addr in ((old, 16), (new, 10)):
            pos = next(i for i, op in enumerate(arm) if op.result == 30)
            op = arm[pos]
            arm[pos] = replace(op, args=(*op.args[:2], addr, *op.args[3:]))
        pages.compare(old, new, LAYOUT, SUBSET)
        with self.assertRaises(ValueError):
            pages.compare(old, mutate(new, 30, args=(*op.args[:2], 11, *op.args[3:])),
                          LAYOUT, SUBSET)

    def test_refuses_aliases_reordering_masks_methods_and_escaping_offsets(self):
        old, new = programs()
        reads = {op.result: op.args for op in new if op.result in (25, 29, 35)}
        changes = [
            (22, dict(args=(num(217), vec(129, 129, 1, 0), num(129), NO))),
            (23, dict(args=(num(216), 22, vec(11, 1)))),
            (17, dict(args=(num(12), 10))),
            (17, dict(args=(10, num(16)))),
            (19, dict(args=(10, num(4)))),
            (19, dict(args=(11, 14))),
            (25, dict(args=(num(139), 27, *reads[25][2:]))),
            (25, dict(args=(*reads[25][:4], num(1, 2), num(4)))),
            (25, dict(name=pages.fed.RAW + "i32")),
            (25, dict(block=1)),
            (29, dict(args=(*reads[29][:5], num(8)))),
            (34, dict(args=(14, num(4)))),
            (35, dict(args=(*reads[35][:2], 11, *reads[35][3:]))),
            (20, dict(args=(num(40), 17, num(50)))),
        ]
        for n, fields in changes:
            with self.subTest(n=n, fields=fields), self.assertRaises(ValueError):
                pages.compare(old, mutate(new, n, **fields), LAYOUT, SUBSET)
        with self.assertRaises(ValueError):
            pages.compare(old, [*new[:-1], Op(0, "store", (), (10,), None), new[-1]],
                          LAYOUT, SUBSET)

    def test_refuses_bad_control_bias_extent_or_suffix_lane(self):
        old, new = programs()
        for n, args in ((17, (num(20), 16)), (31, (14, num(4))), (16, (15, num(3)))):
            with self.subTest(n=n), self.assertRaises(ValueError):
                pages.compare(mutate(old, n, args=args), new, LAYOUT, SUBSET)
        for n, fields in ((8, dict(args=(num(3), 14))), (10, dict(traits=(2,))),
                          (11, dict(traits=(0,))), (9, dict(args=(num(59), 2, num(3))))):
            with self.subTest(n=n), self.assertRaises(ValueError):
                pages.compare(old, mutate(new, n, **fields), LAYOUT, SUBSET)

    def test_requires_exact_device_limits_and_pilot_cohort(self):
        log, ref = logs()
        plans, slots = pages.receipts(log, ref)
        key = next(iter(plans))
        self.assertEqual(plans[key], replace(SUBSET, heap=606783))
        for before, after in (("pages ", "biased-common "), ("606783", "606781"),
                              ("129:1:50", "129:0:50"), ("130:0:50", "130:1:50"),
                              (key, "f" * 16 + "+" + "e" * 16)):
            with self.subTest(after=after), self.assertRaises(ValueError):
                pages.receipts(log.replace(before, after), ref)
        for bad in (ref.replace("title=606782", "title=1"), ref.replace("linked=0", "linked=1"),
                    ref.replace("heap=999999", "heap=999998")):
            with self.assertRaises(ValueError):
                pages.receipts(log, bad)
        original = pages.fingerprint(key, plans[key], slots[key], [b"a", b"b", b"c"])
        changed = replace(plans[key], selectors=((128, 0, 50, 24), (129, 1, 50, 16),
                                                 (130, 0, 55, 16)))
        self.assertNotEqual(original, pages.fingerprint(key, changed, slots[key], [b"a", b"b", b"c"]))
        self.assertNotEqual(original, pages.fingerprint(key, plans[key], slots[key], [b"a", b"b", b"d"]))


if __name__ == "__main__":
    unittest.main()
