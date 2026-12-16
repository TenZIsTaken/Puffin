import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_object_report as report


def line(**changes):
    row = dict(frames=120, consistent=True, limits=[33554432, 1024, 64], cache=[0]*5,
               batches=[2, 1, 0, 0, 70, 30], input=[8, 1024, 6, 768, 0, 0, 0, 0, 1],
               skipped=[256]+[0]*7, rejected=[0]*8, coverage=[5, 640, 128, 1, 128],
               matched=[[4, 512, 2, 256, 0, 0]]+[[0]*6]*2, plans=[[192, 2, 128, 2, 128, 2]]+[[0]*6]*2,
               sizes=[[512, 128]+[0]*6]+[[0]*8]*2)
    row.update(changes)
    return report.MARK+" "+" ".join(f"{k}={json.dumps(v)}" for k, v in row.items())


class ObjectReport(unittest.TestCase):
    def test_separate_coverage(self):
        row = report.decode(line())
        data = report.summarize([row, row])
        self.assertEqual(data["totals"]["input"], 2048)
        self.assertEqual(data["totals"]["seed"], 256)
        self.assertEqual(data["channels"][0]["avoided_upper"], 768)
        self.assertEqual(data["channels"][2]["avoided_upper"], 0)

    def test_reject_damage(self):
        for bad in [line(consistent=False), line(frames=0), line()+" frames=1", line(coverage=[5, 640, 127, 1, 128]),
                    line(matched=[[0]*6]*3), line(sizes=[[0]*8]*3), line(input=[8,1024,6,768,0,0,0,1,1]),
                    line(cache=[-1]*5), line(plans=[[0]*5]*3)]:
            with self.assertRaises(ValueError):
                report.decode(bad)
        with self.assertRaises(ValueError):
            report.summarize([])
