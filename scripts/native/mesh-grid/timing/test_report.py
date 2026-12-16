"""Offline negative controls. Generated intervals never enter the external audit."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import report as audit


def fixture(measure):
    lines = [f"adapter={audit.ADAPTER}",
             f"device=ready gpu_hz=1000000000 qpc_hz=10000000 sweeps={12 if measure else 0}"]
    now = 1
    for phase, sweep, jobs in audit.schedule(measure):
        for i in jobs:
            for slot, arm in enumerate(audit.order(sweep, i)):
                row = audit.prefix(phase, sweep, i, slot, arm)
                if phase == "measure":
                    q = 300 if arm == "group" else 600
                    t = 9000 if arm == "group" else 3000
                    row += f"q0={now} q1={now+q} t0={now*100} t1={now*100+t} image=exact"
                    now += 1000
                lines.append(row)
    lines.append("pass mode=measure verified=144 timed=864 pixels=8064 fences=169" if measure else
                 "pass mode=gpu verified=144 timed=0 pixels=1152 fences=25")
    return lines


class Checks(unittest.TestCase):
    def test_costs_and_work(self):
        plain, mixed, short = audit.JOBS[0::4]
        self.assertEqual((plain["rows"], plain["changes"]), (384, 383))
        self.assertEqual((plain["active"], plain["terminal"], plain["primitives"]), (1152, 3, 1925))
        self.assertEqual((short["rows"], short["active"], short["terminal"]), (192, 1056, 8))
        self.assertEqual(mixed["active"], 144 * 8 + 240 * 3)
        self.assertEqual(audit.costs(short, "group"), dict(calls=97, setters=97, words=3080,
                                                         switches=2, gathered=3072, groups=772))
        self.assertEqual(audit.costs(short, "burst")["words"], 3840)
        self.assertEqual(audit.costs(short, "wide")["words"], 1568)
        self.assertEqual(audit.costs(mixed, "direct"), audit.costs(mixed, "again"))

    def test_complete_schedule(self):
        r = audit.Receipt("\n".join(fixture(True)))
        data = audit.device(r, True, True)
        self.assertEqual(len(data["observations"]), 864)
        self.assertEqual(r.pos, len(r.rows))
        for mode in audit.PROFILES:
            for clock, ratio in (("cpu", .5), ("gpu", 3.)):
                results = data[mode][clock]["paired_duration_ratios"]
                self.assertEqual(results["group_over_direct"]["sweeps"], [ratio] * 12)
                self.assertEqual(results["again_over_direct"]["blocks"], [1., 1.])

    def test_missing_changed_and_late(self):
        rows = fixture(True)
        i = next(i for i, row in enumerate(rows) if row.startswith("phase=measure"))
        for line, old, new in (
            (0, "5070 Ti", "5070"),
            (1, "gpu_hz=1000000000", "gpu_hz=1000"),
            (2, "ps=1155", "ps=1154"),
            (i, "q1=601", "q1=1"),
            (i, "t1=3100", "t1=100"),
            (i, "arm=direct", "arm=again"),
            (i, "calls=385", "calls=384"),
            (i+1, "q0=1001", "q0=1"),
            (i+1, "t0=100100", "t0=100"),
            (i+2, "gathered=3072", "gathered=3064"),
            (i+2, "switches=192", "switches=191"),
            (-2, "image=exact", "image=failed"),
            (-1, "fences=169", "fences=168"),
        ):
            mutated = rows.copy()
            self.assertIn(old, rows[line])
            mutated[line] = rows[line].replace(old, new)
            with self.subTest(line=line, old=old), self.assertRaises(ValueError):
                audit.device(audit.Receipt("\n".join(mutated)), True, False)
        with self.assertRaises(ValueError):
            audit.device(audit.Receipt("\n".join(rows[:i+3]+rows[i+4:])), True, False)
        with self.assertRaises(ValueError):
            audit.device(audit.Receipt("\n".join(rows[:-2])), True, False)

    def test_independent_balance(self):
        rows = [list(audit.ARMS[k:]+audit.ARMS[:k]) for k in range(6)]
        with self.assertRaisesRegex(ValueError, "predecessor"):
            audit.balance(rows)
        with self.assertRaisesRegex(ValueError, "slot"):
            audit.balance([rows[0]] * 6)

    def test_no_cpu_bypass(self):
        rows = fixture(False)
        self.assertEqual(audit.device(audit.Receipt("\n".join(rows)), False, False)["timed"], 0)
        with self.assertRaises(ValueError):
            audit.parse("\n".join(rows), "gpu")
        with self.assertRaises(ValueError):
            audit.device(audit.Receipt("\n".join(rows)), True, False)


if __name__ == "__main__":
    unittest.main()
