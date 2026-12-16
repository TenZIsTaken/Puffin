"""Mutation tests for the offline slice receipt. All queue ticks are synthetic."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("twin_audit", Path(__file__).with_name("verify.py"))
v = importlib.util.module_from_spec(spec)
spec.loader.exec_module(v)


def lines():
    header = ["adapter=10de:2c05 wave=32 gpu_hz=1000000000"]
    for t in (11, 15, 16, 39):
        header.append(f"t={t} sha256={v.TEXTURES[t]}")
    for n in (0, 1):
        size, sha = v.PROGRAMS[n]
        header.append(f"pipeline={n} bytes={size} sha256={sha}")

    census = []
    for arm in (0, 1):
        for mode, fields in enumerate(v.CENSUS):
            short, long, x, y, count, changed = fields
            census.append(
                f"mode={mode} arm={arm} skip=6073 short={short} long={long} "
                f"neither=6073 a=8708 b=5992 both=11995 distinct_0={x} distinct_1={y} "
                f"pairs={count} varying_neighbors={changed} invalid=0 mismatches=0 "
                "ia=3 prim=1 vs=3 ps=32768"
            )
        census.append(f"arm={arm} active_pairs=44085 route_coverage=7")
    census.append(f"exact_frames=8 pixels_each=32768 sha256={v.OUTPUT_SHA}")

    timings = []
    start = 2**62 + 1
    for block, first in enumerate((0, 0, 1, 1, 2, 2, 3, 3)):
        start += 1000
        order = (1, 0) if block % 2 else (0, 1)
        for pos in range(4):
            for second, arm in enumerate(order):
                slot = pos * 2 + second
                # 10 ns/draw control, 12 folded. One large first-slot outlier
                # reverses the aggregate. One last interval is a single tick.
                dt = (320, 384)[arm]
                if not timings:
                    dt += 3200
                if block == 7 and slot == 7:
                    dt = 1
                timings.append(
                    f"block={block} slot={slot} mode={(first + pos) % 4} arm={arm} draws=32 "
                    f"from={start} to={start + dt}"
                )
                start += dt
    return header + census + timings + census + ["complete"]


def payload(rows):
    return ("\r\n".join(rows) + "\r\n").encode("ascii")


class AuditTests(unittest.TestCase):
    def test_archive_shape_masks_order_and_every_interval(self):
        result = v.audit(payload(lines()))
        self.assertEqual(result["verified_frames"], 16)
        self.assertEqual(result["mask_counts"], (6073, 8708, 5992, 11995))
        t = result["timing"]
        self.assertEqual((t["draws_per_arm"], len(t["samples"])), (1024, 64))
        c = t["ns_per_draw"]["control"]
        self.assertEqual(c["high"], 110)
        self.assertEqual(c["low"], 1 / 32)
        self.assertEqual(c["ticks"], 31 * 320 + 3200 + 1)
        self.assertEqual(t["folded_over_control"], (32 * 384) / c["ticks"])
        self.assertEqual(t["samples"][-1]["ticks"], 1)
        self.assertEqual(t["samples"][8]["gap_before"], 1000)
        self.assertEqual(t["matching_mode_pairs"], dict(folded_higher=31, folded_lower=1, tied=0))
        self.assertLess(t["by_order"]["control_first"]["folded_over_control"], 1)
        self.assertGreater(t["by_order"]["folded_first"]["folded_over_control"], 1)
        for key in ("by_order", "by_rotation", "by_pair_position", "by_position", "by_mode", "by_block"):
            parts = t[key].values() if key == "by_order" else t[key]
            self.assertEqual(sum(part["delta_ticks"] for part in parts), t["delta_ticks"])

    def test_readback_only_must_be_explicit(self):
        rows = lines()
        receipt = payload(rows[:18] + ["complete"])
        self.assertNotIn("timing", v.audit(receipt, check_only=True))
        with self.assertRaises(ValueError):
            v.audit(receipt)
        with self.assertRaises(ValueError):
            v.audit(payload(rows), check_only=True)

    def test_reject_device_input_shader_and_readback_substitution(self):
        for n in [0, 1, 2, 3, 4, 5, 6, 17, -2]:
            rows = lines()
            rows[n] = rows[n][:-1] + ("1" if rows[n][-1] != "1" else "2")
            with self.subTest(n=n), self.assertRaises(ValueError):
                v.audit(payload(rows))

    def test_reject_false_census_even_if_both_arms_agree(self):
        for field in ("short", "long", "skip", "a", "b", "both", "neither", "distinct_0",
                      "distinct_1", "pairs", "varying_neighbors", "invalid", "mismatches",
                      "ia", "prim", "vs", "ps", "route_coverage", "active_pairs"):
            rows = lines()
            for index, line in enumerate(rows):
                if line.startswith(("mode=", "arm=")):
                    rows[index] = line.replace(f" {field}=", f" {field}=9")
            with self.subTest(field=field), self.assertRaises(ValueError):
                v.audit(payload(rows))

    def test_reject_omissions_duplicates_and_wrong_rotation(self):
        for index, old, new in [(18, "arm=0", "arm=1"), (19, "mode=0", "mode=3"),
                                (20, "draws=32", "draws=64"), (21, "slot=3", "slot=4"),
                                (22, "block=0", "block=1")]:
            rows = lines()
            rows[index] = rows[index].replace(old, new)
            with self.subTest(old=old), self.assertRaises(ValueError):
                v.audit(payload(rows))
        rows = lines()
        for bad in (rows[:-1], rows[1:], rows + ["complete"], rows[:18] + rows[19:],
                    rows[:18] + rows[19:20] + rows[19:]):
            with self.assertRaises(ValueError):
                v.audit(payload(bad))

    def test_clock_overlap_wrapping_and_zero_intervals(self):
        for n, field, value in [(19, "from", 1), (26, "from", 1), (81, "to", 2**64),
                                (81, "to", 0), (18, "to", 2**62 + 1001)]:
            rows = lines()
            fields = rows[n].split()
            fields[-2 if field == "from" else -1] = f"{field}={value}"
            rows[n] = " ".join(fields)
            with self.subTest(n=n, field=field, value=value), self.assertRaises(ValueError):
                v.audit(payload(rows))

    def test_archived_mode_disallows_substituted_timestamps_and_files(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "timing.log"
            path.write_bytes(payload(lines()))
            self.assertFalse(v.verify(path)["archive_verified"])
            with self.assertRaisesRegex(ValueError, "log digest"):
                v.verify(path, archived=True)
            old = v.LOG_SHA
            try:
                v.LOG_SHA = v.digest(path.read_bytes())
                (path.parent / "control.dxil").write_bytes(b"wrong program")
                with self.assertRaisesRegex(ValueError, "control.dxil"):
                    v.verify(path, archived=True)
            finally:
                v.LOG_SHA = old


if __name__ == "__main__":
    unittest.main()
