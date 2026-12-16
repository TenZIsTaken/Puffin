"""Synthetic ordinary mesh rows and deliberately inconsistent census receipts."""
from contextlib import redirect_stderr
from copy import deepcopy
from hashlib import sha256
from io import StringIO
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_mesh_runs as audit


A = "4d13d75c51c8ffca+0fb6c60a7fb33330"
B = "adc5c689b0552cc2+64ea0f3428db6a24"
C = "b7a81f5b96f4ca93+43e24028d4a1faef"
PREFIX = "2026-12-16T09:23:29.108758Z  INFO larp_gpu::draw::mesh_runs: mesh dispatch "


def fixture(pair, *sequence):
    """Generate counters directly from (length, X) runs by flushing packets."""
    k, words, parameters = {A: (3, 36, 12), B: (4, 32, 13), C: (4, 32, 11)}[pair]
    ms, ps = pair.split("+")
    rows = sum(n for n, x in sequence)
    groups = sum(n*x for n, x in sequence)
    changes = rows-len(sequence)
    p = dict(ms=ms, ps=ps, rows=rows, groups=groups, attempts=parameters*rows,
             setters=parameters*len(sequence)+changes, changed=changes, singles=0,
             packets=[0]*3, words=0, longest=max(n for n, x in sequence),
             runs=[0]*10, weighted=[0]*10, tails=[[0]*4 for _ in range(10)])
    for n, x in sequence:
        i = sum(n > end for end in (1, 2, 3, 4, 7, 15, 31, 63, 127))
        p["runs"][i] += 1
        p["weighted"][i] += n
        p["tails"][i][n % k] += 1
        for start in range(0, n, k):
            size = min(k, n-start)
            if size == 1:
                p["singles"] += 1
            else:
                p["packets"][size-2] += 1
                p["words"] += words
    return p


def traces(*profiles, end=120, discarded=None, ended=None, other=0, indirect=0, **overrides):
    def fields(row):
        return " ".join(k+"="+json.dumps(v) for k, v in row.items())

    rows = sum(p["rows"] for p in profiles)
    groups = sum(p["groups"] for p in profiles)
    if ended is None:
        ended = [sum(sum(p["runs"]) for p in profiles)]+[0]*18
    if discarded is None:
        discarded = [0]*19
    summary = dict(end=end, calls=rows+sum(discarded), accepted=rows, other_ops=other,
                   indirect_ops=indirect, profiles=len(profiles), groups=groups,
                   discarded=discarded, ended=ended)
    summary.update(overrides)
    return [PREFIX+"census "+fields(summary)] + [
        PREFIX+"runs "+fields(dict(end=end, **p)) for p in profiles]


def reason(index, n=1):
    v = [0]*19
    v[index] = n
    return v


class MeshRuns(unittest.TestCase):
    def refuse(self, lines, error=None):
        with self.assertRaisesRegex(ValueError, error or "."):
            audit.analyze(lines)

    def test_pilots_and_histogram_edges(self):
        sequence = [(n, x) for x, n in enumerate(
            [1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 15, 16, 31, 32, 63, 64, 127, 128, 129, 4096], 1)]
        a, b, c = [fixture(pair, *sequence) for pair in (A, B, C)]
        lines = traces(b, a, c)
        lines.insert(1, "WARN a mesh dispatch over 65,535 groups is cut to 65,535")
        result = audit.analyze(lines + traces(a, end=240), frames=359)
        self.assertFalse(result["scored"])
        self.assertFalse(result["grouped_execution"])
        self.assertEqual(result["end"], 240)
        self.assertEqual(result["unreported_ticks"], 119)
        totals = result["totals"]
        self.assertEqual(totals["calls"], 4*sum(n for n, x in sequence))
        self.assertEqual(totals["run_count"], 4*len(sequence))
        self.assertEqual(totals["ended"]["chunk"], 4*len(sequence))
        for pair, k, repeats in [(A, 3, 2), (B, 4, 1), (C, 4, 1)]:
            p = result["by_pair"][pair]
            self.assertEqual(p["longest"], 4096)
            self.assertEqual(p["capacity"], k)
            self.assertEqual(p["packet_rows"], p["rows"]-p["singles"])
            self.assertEqual(p["hypothetical_commands"],
                             repeats*sum((n+k-1)//k for n, x in sequence))
            self.assertAlmostEqual(sum(p["runs_share"]), 1)
            self.assertAlmostEqual(sum(p["rows_share"]), 1)

    def test_singleton_and_tail_singles_separate(self):
        p = fixture(A, (1, 2), (2, 2), (4, 2), (5, 2))
        row = audit.analyze(traces(p))["by_pair"][A]
        self.assertEqual(row["packets"], [2, 2, 0])
        self.assertEqual(row["words"], 4*36)
        self.assertEqual(row["singleton_runs"], 1)
        self.assertEqual(row["tail_singles"], 1)
        self.assertEqual(row["unused_packet_rows"], 2)
        self.assertEqual(row["hypothetical_fewer_direct_calls"], 6)
        self.assertEqual(row["rows_share"][4], 5/12)
        self.assertEqual(row["runs_share"][4], 1/4)

    def test_idle_unknown_and_refused_only(self):
        data = audit.analyze(traces()+traces(end=240, other=3, indirect=9)
                             +traces(end=360, discarded=reason(9, 17)))
        self.assertEqual(data["totals"]["accepted"], 0)
        self.assertEqual(data["totals"]["calls"], 17)
        self.assertEqual(data["totals"]["discarded"]["no_batch"], 17)
        self.assertEqual(data["totals"]["indirect_ops"], 9)
        self.assertEqual(data["totals"]["other_ops"], 3)
        self.assertEqual(data["windows"][0]["calls"], 0)
        self.assertEqual(data["windows"][1]["by_pair"], {})
        self.assertIsNone(data["unreported_ticks"])
        self.assertEqual(data["by_pair"][B]["runs_share"], [None]*10)
        self.refuse(traces(ended=reason(4), indirect=1))

    def test_missing_duplicate_order_terminal(self):
        a, b = fixture(A, (3, 1)), fixture(B, (1, 1))
        summary, row = traces(a)
        for lines in [[], ["unrelated"], [summary], [row], [row, summary], [summary, row, row],
                      traces(a, a), traces(a)+traces(a), traces(end=240), traces()+traces(end=360),
                      traces(a, b)[:-1]+traces(end=240), traces(a, b)[:-1],
                      [summary, row.replace("end=120", "end=240")],
                      [summary, row.replace("108758Z", "108757Z")]]:
            self.refuse(lines)
        for frames in (119, 240, -1, True):
            with self.assertRaises(ValueError):
                audit.analyze(traces(a), frames)

    def test_canonical_schema_and_hashes(self):
        summary, row = traces(fixture(B, (4, 1)))
        for bad in (row+" ", row+" rows=4", row.replace("ms=", "ps="),
                    row.replace("larp_gpu", "larp"), row.replace("12-16T", "02-31T"),
                    row.replace("INFO", "WARN"), row.replace("rows=4", "rows=04"),
                    row.replace("groups=4", "groups=-1"), row.replace("adc5", "Adc5"),
                    row.replace("adc5", "adc6"), row.replace('"', ""),
                    row.replace("64ea0f3428db6a24", "43e24028d4a1faef"),
                    row.replace("changed=3", f"changed={1<<64}"),
                    row.replace("[0, 0, 1]", "[0,0,1]"), row.replace("[0, 0, 1]", "[0, 1]"),
                    row.replace("[0, 0, 1]", "[0, 0, true]"), row[:-1]):
            self.refuse([summary, bad])
        self.refuse(traces(discarded=[0]*18))
        self.refuse(traces(ended=[0]*20))

    def test_exact_receipt_and_exclusive_output(self):
        lines = traces(fixture(C, (13, 9)))
        raw = b"\xfe outside telemetry\r\n"+"\r\n".join(lines).encode()+b"\r\n"
        with tempfile.TemporaryDirectory() as d:
            path, out = Path(d)/"launcher.log", Path(d)/"report.json"
            path.write_bytes(raw)
            args = ["audit", str(path), "--frames", "120", "--out", str(out)]
            with patch.object(sys, "argv", args), redirect_stderr(StringIO()):
                audit.main()
                original = out.read_bytes()
                self.assertEqual(json.loads(original)["log_sha256"], sha256(raw).hexdigest())
                with self.assertRaises(SystemExit):
                    audit.main()
                self.assertEqual(out.read_bytes(), original)
            path.write_bytes(raw.replace(b"INFO", b"INFO\xff"))
            with self.assertRaises(ValueError):
                audit.audit(path)

    def test_totals_and_refusal_categories(self):
        p = fixture(A, (5, 7))
        for lines in [traces(p, calls=6), traces(p, accepted=6, calls=6), traces(p, groups=34),
                      traces(p, ended=reason(0, 2)), traces(p, ended=[0]*19)]:
            self.refuse(lines)
        for index in range(19):
            lines = traces(p, ended=reason(index), discarded=reason(index))
            if index in (2, 3, 6, 7, 8, 9, 10, 12, 13, 18):
                audit.analyze(lines)
            else:
                self.refuse(lines)
            if 6 <= index <= 10:
                self.refuse(traces(p, ended=reason(index)))
        for index, keyword in [(4, "indirect"), (5, "other")]:
            self.refuse(traces(p, ended=reason(index)))
            audit.analyze(traces(p, ended=reason(index), **{keyword: 1}))

    def test_terminal_and_same_family_boundaries(self):
        a, b = fixture(A, (2, 4)), fixture(B, (2, 7))
        for i in (11, 12, 13, 14, 15, 16, 17, 18):
            self.refuse(traces(a, ended=reason(i)))
            ends = reason(i)
            ends[0] += 1
            if i in (11, 12):
                audit.analyze(traces(a, b, ended=ends))
            else:
                self.refuse(traces(a, b, ended=ends))
            audit.analyze(traces(fixture(A, (1, 1), (2, 2)), ended=ends))
        p = fixture(A, (1, 1), (2, 2))
        p["setters"] = p["changed"]
        ends = reason(16)
        ends[0] += 1
        self.refuse(traces(p, ended=ends), "argument setter")

    def test_extent_edges_and_assignment(self):
        for pair in (A, B, C):
            for base, sign in [(1, 1), (65535, -1)]:
                original = fixture(pair, (7, base), (9, base))
                audit.analyze(traces(original))
                for extra in (1, 6, 8, 10):
                    p = dict(original, groups=original["groups"]+sign*extra)
                    self.refuse(traces(p))
                for extra in (7, 9, 14, 16):
                    p = dict(original, groups=original["groups"]+sign*extra)
                    audit.analyze(traces(p))
                ends = reason(14)
                ends[0] += 1
                self.refuse(traces(original, ended=ends), "extent")
            self.refuse(traces(fixture(pair, (1, 0))))
            self.refuse(traces(fixture(pair, (1, 65536))))
            self.refuse(traces(dict(fixture(pair, (5, 50)), groups=249)))
            self.refuse(traces(dict(fixture(pair, (8, 7), (12, 35)), groups=471)))
        near_min = fixture(C, (3, 1), (3, 1), (3, 1), (3, 2))
        ends = reason(14, 3)
        ends[0] += 1
        self.refuse(traces(near_min, ended=ends), "extent")

    def test_attempts_and_setter_cost(self):
        p = fixture(C, (3, 2), (2, 5))
        for bad in [dict(p, attempts=54), dict(p, attempts=65), dict(p, setters=2),
                    dict(p, setters=26), dict(p, changed=4), dict(p, changed=0, setters=23)]:
            self.refuse(traces(bad))
        audit.analyze(traces(dict(p, setters=0, changed=0)))

    def test_histogram_tail_and_packet_algebra(self):
        p = fixture(A, (2, 3), (3, 1), (12, 8), (13, 1))
        for bad in [dict(p, words=p["words"]-12), dict(p, words=sum(p["packets"])*32),
                    dict(p, singles=2), dict(p, packets=[2, 7, 0]),
                    dict(p, packets=[2, 7, 1]), dict(p, longest=16), dict(p, longest=12),
                    dict(p, longest=0), dict(p, longest=10), dict(p, longest=31),
                    dict(p, tails=p["tails"][:-1])]:
            self.refuse(traces(bad))
        for i, v in [(1, [0, 0, 0, 1]), (1, [1, 0, 0, 0]), (2, [0, 0, 1, 0]),
                     (5, [1, 0, 1, 0]), (5, [1, 0, 0, 0]), (9, [0]*3)]:
            q = deepcopy(p)
            q["tails"][i] = v
            self.refuse(traces(q))

    def test_weight_remainders_and_maximum_witness(self):
        # Preserve the grand total and tail counts. Each bin's weighted
        # total alone is in range, but has become incongruent modulo K.
        p = fixture(B, (8, 1), (20, 1), (25, 1))
        p["weighted"][5] += 1
        p["weighted"][6] -= 1
        self.refuse(traces(p), "bin row")
        q = fixture(B, (8, 1), (8, 1), (8, 1))
        self.refuse(traces(dict(q, longest=12)), "bin row")
        audit.analyze(traces(fixture(B, (8, 1), (12, 2), (12, 3))))


if __name__ == "__main__":
    unittest.main()
