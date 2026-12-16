"""Offline geometry, publication and receipt controls."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import diagnose
import margin
import margin_report
import prepare
import probe_report
import verify


class Sparse(unittest.TestCase):
    def test_rational_edges(self):
        tri = [(0, 0), (8, 0), (2, 8)]
        self.assertTrue(verify.inside(tri, (3, 4)))
        self.assertTrue(verify.inside(tri[::-1], (3, 4)))
        self.assertFalse(verify.inside(tri, (7, 4)))
        self.assertFalse(verify.inside(tri, (3, 9)))
        self.assertFalse(verify.inside([tri[0], tri[1], tri[0]], (3, 4)))
        for p in ((5, 4), (5, 0)):
            with self.assertRaises(ValueError):
                verify.inside(tri, p)

    def test_sizes(self):
        for packets in prepare.SIZES:
            files = prepare.derive(packets)
            self.assertIn(f"packets = {packets},", files["sparse_plan.hpp"])
            jobs = verify.plans(verify.HITS, packets)
            scale = packets // 96
            self.assertEqual([job["active"] for job in jobs],
                             [scale*i for i in (1152, 1152, 1920, 384, 1872, 2448, 4080, 816,
                                               1056, 1440, 2400, 480)])
            for i, j in enumerate(jobs):
                old = verify.original.JOBS[i]
                self.assertEqual(j["seed"], old["seed"])
                self.assertEqual(j["terminal"], old["terminal"])
                self.assertEqual(j["rows"], old["rows"] * scale)
                self.assertEqual(verify.costs(j, "burst")["switches"], 2 * packets)
                self.assertEqual(verify.costs(j, "group")["gathered"], 32 * packets)
                if scale == 1:
                    for arm in verify.original.ARMS:
                        self.assertEqual(verify.costs(j, arm), verify.original.costs(old, arm))

    def test_strict_adapter(self):
        with self.assertRaises(ValueError):
            prepare.derive(385)
        with self.assertRaises(ValueError):
            prepare.change("two two", "two", "one")
        with self.assertRaises(ValueError):
            prepare.source("plan.hpp", "0"*64)
        with self.assertRaises(ValueError):
            verify.coverage(bytes(1286024))

    def test_same_commands_distinct_modes(self):
        control = prepare.derive(384)
        test = margin.sources()
        probe = diagnose.sources()
        self.assertEqual(control["sparse_plan.hpp"], test["margin_plan.hpp"])
        self.assertEqual(test["margin_plan.hpp"], probe["probe_plan.hpp"])
        self.assertNotIn("QUERY_TYPE_TIMESTAMP", probe["probe.cpp"])
        self.assertNotIn("--measure", probe["probe.cpp"])
        main = test["margin.cpp"]
        self.assertIn("margin::restore(dst);\n        viewport(dst, endPixel);", main)
        self.assertEqual(main.count("margin::restore("), 1)
        self.assertEqual(main.count("margin::body("), 1)
        self.assertLess(main.index("margin::body("), main.index("list->EndQuery(timestamps.Get()"))

    def test_origins_and_guards(self):
        expected = [(-1408, -1920), (-1536, -384), (-1696, -384), (-1792, -576)]
        for bias, (a, b) in enumerate(expected):
            self.assertEqual(probe_report.coordinates("margin", bias),
                             f"viewport=margin bias={bias} x256={a} y256={b} width=16 height=16 scissor=body")
            self.assertGreaterEqual(min(640-a, 128-b, a+4096-640, b+4096-128), 512)
        self.assertIn("x256=504 y256=96", probe_report.coordinates("fraction", 1))

    def test_admission_and_mutations(self):
        base = verify.original
        jobs = verify.plans(verify.HITS, 384)
        rows = [f"adapter={base.ADAPTER}", "device=ready gpu_hz=1000000000 qpc_hz=10000000 sweeps=12"]
        for phase, sweep, ids in base.schedule(True):
            for i in ids:
                for slot, arm in enumerate(base.order(sweep, i)):
                    row = verify.prefix(phase, sweep, jobs[i], slot, arm)
                    if phase == "measure":
                        t = len(rows)*500
                        row += f"q0={t} q1={t+10} t0={t*100} t1={t*100+4096} image=exact"
                    image = probe_report.reference("margin", jobs[i])[0]
                    rows.append(row + " bits=" + ",".join(map(str, image)))
        rows.append("pass mode=measure verified=144 timed=864 pixels=8064 fences=169")
        text = "\n".join(rows)
        receipt = margin_report.Images(text, jobs)
        result = verify.device(receipt, jobs, True, True)
        self.assertEqual(receipt.checked, 1008)
        self.assertEqual(len(result["observations"]), 864)
        self.assertEqual(result["mixed"]["individual"][1]["covered_samples"], 10044)
        for old, new in (("ps=4611", "ps=4608"), ("gathered=12288", "gathered=3072"),
                         ("arm=burst", "arm=group"), ("calls=385", "calls=384"),
                         ("image=exact", "image=unchecked"), ("q1=37010", "q1=37000"),
                         ("phase=after", "phase=before"), ("fences=169", "fences=168"),
                         (" bits=", " pixel="), (",0,0,0\n", ",0,0,1\n"),
                         (",1167065088,", ",0,")):
            self.assertIn(old, text)
            with self.subTest(old=old), self.assertRaises(ValueError):
                corrupted = margin_report.Images(text.replace(old, new, 1), jobs)
                verify.device(corrupted, jobs, True, False)
        with self.assertRaises(ValueError):
            verify.device(margin_report.Images(text, jobs), verify.plans(verify.HITS, 96), True, False)


if __name__ == "__main__":
    unittest.main()
