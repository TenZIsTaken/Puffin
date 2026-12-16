"""Offline mutations of the unscored DXGI call ledger."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_present as p


def sample(ordered=True):
    prefix = "2026-12-16T13:30:39.112384Z " + p.PREFIX
    lines = [prefix + p.LOCK + " frame=18 hud=0 air=0"] if ordered else []
    lines.append(prefix + p.OWNER + " sources=1 moved=0")
    for i in range(4):
        if i == 1:
            lines.append("2026-12-16T13:30:39.112384Z  INFO larp_gpu::planes: " + p.HUD)
        lines += [
            prefix + f"queued present begin frame={18+i} flight={40+2*i} hud={i} air={i} ordered={int(ordered)}",
            prefix + f"queued present end frame={18+i} status=0",
        ]
    return lines


class Present(unittest.TestCase):
    def test_modes_and_coverage(self):
        for ordered in (True, False):
            rows = sample(ordered)
            self.assertEqual(p.audit(rows, 18, 20, ordered),
                             dict(score=False, first=18, last=20, ordered=ordered, guarded=3,
                                  frames_with_hud=2, peak_hud_planes=2, peak_prior_flights=2))
            with self.assertRaises(ValueError):
                p.audit(rows, 18, 20, not ordered)
            for i in range(len(rows)):
                with self.subTest(missing=i), self.assertRaises(ValueError):
                    p.audit(rows[:i] + rows[i+1:], 18, 21, ordered)

    def test_guard_and_status_mutations(self):
        rows = sample()
        for before, after in [
            ("flight=42", "flight=40"), ("flight=40", "flight=0"), ("air=1", "air=42"),
            ("begin frame=19", "begin frame=21"), ("end frame=20", "end frame=21"),
            ("status=0", "status=1"), ("status=0", "status=-1"), ("ordered=1", "ordered=0"),
            ("queued present begin", "queued present unknown"), (" INFO ", " DEBUG "),
        ]:
            with self.subTest(mutation=before), self.assertRaises(ValueError):
                p.audit("\n".join(rows).replace(before, after, 1).splitlines(), 18, 21, True)
        for reason in p.REFUSED:
            with self.subTest(refusal=reason), self.assertRaises(ValueError):
                p.audit(rows + [reason], 18, 21, True)

    def test_entire_missing_pair_or_tail_after_window(self):
        rows = sample()
        for bad in [rows[:-1], rows[:-2], rows[:5]+rows[7:], rows+rows, rows[1:]+rows[:1]]:
            with self.assertRaises(ValueError):
                p.audit(bad, 18, 21, True)
        with self.assertRaises(ValueError):
            p.audit(rows[:-1], 18, 20, True)


if __name__ == "__main__":
    unittest.main()
