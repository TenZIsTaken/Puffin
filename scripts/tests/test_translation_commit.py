"""Synthetic allocation maps and a fake process only. No live profiling."""

import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_commit as m


PAGE = 4096


def free(at, size=PAGE):
    return m.Basic(base=at, length=size, state=m.MEM_FREE), 87


def alloc(at, size=PAGE, commit=PAGE, kind="private", protection=0):
    return m.Region(base=at, length=size, commit=commit, protection=protection, **{kind: 1}), None


class CommitTests(unittest.TestCase):
    def test_disjoint_charge_mappings_and_groups(self):
        size = 4 << 20
        high = m.HOST
        entries = {
            0: free(0),
            PAGE: alloc(PAGE, 4 * PAGE, PAGE),
            5 * PAGE: alloc(5 * PAGE, 4 * PAGE, 0, "page_file"),
            9 * PAGE: alloc(9 * PAGE, 4 * PAGE, 2 * PAGE, "page_file"),
            13 * PAGE: free(13 * PAGE, high - 13 * PAGE),
            high: alloc(high, size, size),
            high + size: alloc(high + size, size, 3 * PAGE),
            high + 2 * size: alloc(high + 2 * size, size, PAGE, protection=m.PAGE_WRITECOMBINE),
            high + 3 * size: free(high + 3 * size, 3 * PAGE),
        }
        report = m.walk(entries.__getitem__, high + 3 * size + PAGE, PAGE)
        self.assertTrue(report["complete"])
        self.assertEqual(report["steps"], len(entries))
        self.assertEqual(report["region_commit_bytes"], size + 7 * PAGE)
        self.assertEqual(report["groups"]["low/page_file"],
                         dict(allocations=2, virtual_bytes=8 * PAGE, commit_bytes=2 * PAGE))
        self.assertEqual(report["groups"]["high/private_wc"]["commit_bytes"], PAGE)
        self.assertEqual(report["largest_groups_by_commit"][0],
                         dict(group="high/private", allocation_bytes=size, allocations=2,
                              commit_bytes=size + 3 * PAGE))
        self.assertEqual(sum(x["virtual_bytes"] for x in report["groups"].values())
                         + report["free_bytes"], report["limit_bytes"])

    def test_crossing_is_not_forced_into_a_band(self):
        self.assertEqual(alloc(m.HOST - PAGE, PAGE * 2)[0].group(), "cross/private")

    def test_compact_candidate_sizes_survive_ranking_cutoff(self):
        at = m.HOST
        entries = {0: free(0, at)}
        for mib in range(8, 39):
            entries[at] = alloc(at, mib << 20, mib << 20)
            at += mib << 20
        entries[at] = alloc(at, 128 << 20, 128 << 20, protection=m.PAGE_WRITECOMBINE)
        result = m.walk(entries.__getitem__, at + (128 << 20), PAGE)
        self.assertEqual(len(result["largest_groups_by_commit"]), 24)
        self.assertEqual(result["high_private_by_heap_size_bytes"], {
            str(8 << 20): dict(allocations=1, commit_bytes=8 << 20),
            str(128 << 20): dict(allocations=0, commit_bytes=0),
        })

    def test_overlap_never_charged_twice(self):
        entries = {0: free(0), PAGE: alloc(PAGE), 2 * PAGE: alloc(PAGE, 2 * PAGE)}
        result = m.walk(entries.__getitem__, 3 * PAGE, PAGE)
        self.assertFalse(result["complete"])
        self.assertEqual(result["stop"], "overlap_or_invalid_range")
        self.assertEqual(result["region_commit_bytes"], PAGE)
        self.assertEqual(result["unvisited_virtual_bytes"], PAGE)

    def test_limits_and_invalid_ranges(self):
        self.assertEqual(m.walk(free, 100 * PAGE, PAGE, steps=2)["steps"], 2)
        self.assertEqual(m.walk(free, PAGE, PAGE, seconds=0)["stop"], "time_limit")
        for size, charge in ((0, PAGE), (PAGE, 2 * PAGE), (PAGE, 1), (2 * PAGE, PAGE)):
            query = {0: free(0), PAGE: alloc(PAGE, size, charge)}
            report = m.walk(query.__getitem__, 2 * PAGE, PAGE)
            self.assertFalse(report["complete"])
            self.assertEqual(report["region_commit_bytes"], 0)

    def test_failed_query_keeps_coverage_gap(self):
        def query(at):
            if at == 0:
                return free(0)
            if at == PAGE:
                return m.Basic(base=at, length=PAGE, state=0x1000), 5
            if at == 2 * PAGE:
                return alloc(at)
            raise OSError()

        result = m.walk(query, 4 * PAGE, PAGE)
        self.assertFalse(result["complete"])
        self.assertEqual(result["stop"], "query_failure")
        self.assertEqual(result["region_commit_bytes"], PAGE)
        self.assertEqual(result["skipped_virtual_bytes"], PAGE)
        self.assertEqual(result["unvisited_virtual_bytes"], PAGE)
        self.assertEqual(result["errors"]["5"], 1)

    @unittest.skipUnless(sys.platform == "win32" and m.c.sizeof(m.c.c_void_p) == 8, "Win64 ABI")
    def test_struct_layout(self):
        self.assertEqual([m.c.sizeof(cls) for cls in (m.Region, m.Basic, m.SystemInfo, m.Extended)],
                         [32, 48, 48, 96])
        self.assertEqual(m.Region.commit.offset, 24)
        self.assertEqual(m.Extended.shared.offset, 88)
        self.assertEqual(m.c.sizeof(m.WorkingSetEntry), 16)

    def test_fallback_counters_keep_missing_values_explicit(self):
        def memory(proc, ptr, size):
            if size == m.c.sizeof(m.Extended):
                return False
            ptr._obj.private = 3 * PAGE
            ptr._obj.working_set = PAGE
            return True

        api = SimpleNamespace(wait=lambda *args: 258, memory=memory)
        result = m.Queries.counters(api, 71)
        self.assertEqual(result["private_commit_bytes"], 3 * PAGE)
        self.assertEqual(result["working_set_bytes"], PAGE)
        self.assertIsNone(result["private_working_set_bytes"])
        self.assertIsNone(result["shared_commit_bytes"])

    def test_counts_one_whole_region_without_page_queries(self):
        def region(proc, at, info, buf, size, returned):
            self.assertEqual((proc, at, info), (71, PAGE, 0))
            returned._obj.value = size
            buf._obj.base = at
            buf._obj.length = 50 * PAGE
            buf._obj.commit = 4 * PAGE
            return True

        result, error = m.Queries.query(SimpleNamespace(region=region), 71, PAGE)
        self.assertIsNone(error)
        self.assertEqual((result.length, result.commit), (50 * PAGE, 4 * PAGE))


class ResidencyTests(unittest.TestCase):
    def setUp(self):
        self.regions = [
            alloc(m.HOST, 3 * PAGE, PAGE, protection=m.PAGE_WRITECOMBINE)[0],
            alloc(m.HOST + 9 * PAGE, PAGE, PAGE, protection=m.PAGE_WRITECOMBINE)[0],
        ]
        self.groups = {"high/private_wc": self.regions}
        self.current = {r.base: (r, None) for r in self.regions}

    def test_all_pages_once_and_ignore_invalid_bits(self):
        def read(addrs):
            self.assertEqual(addrs, [m.HOST + PAGE * i for i in [0, 1, 2, 9]])
            return [1, 1 | (1 << 15), 1 << 15, 0]

        result = m.residency(self.groups, PAGE, read, self.current.__getitem__, 3)
        self.assertTrue(result["complete"])
        self.assertEqual(result["groups"]["high/private_wc"],
                         dict(virtual_pages=4, sampled_pages=4, valid=2, valid_shareable=1,
                              invalid=2, unverified=0))
        self.assertEqual(result["groups"]["high/private"]["sampled_pages"], 0)
        self.assertNotIn(str(m.HOST), json.dumps(result))

    def test_fixed_cap_deterministic_uniform_range(self):
        ranges = [alloc(m.HOST, PAGE * 100000)[0]]
        count, first = m.select_pages(ranges, PAGE, m.random.Random(11))
        self.assertEqual(count, 100000)
        self.assertEqual(len({addr for addr, _ in first}), 4096)
        self.assertEqual(first, m.select_pages(ranges, PAGE, m.random.Random(11))[1])
        self.assertTrue(all(m.HOST <= a < m.HOST + ranges[0].length and a % PAGE == 0
                            for a, _ in first))

    def test_wc_size_buckets_partition_identical_draws(self):
        ranges = [alloc(m.HOST + (n << 30), mb << 20, mb << 20, protection=m.PAGE_WRITECOMBINE)[0]
                  for n, mb in enumerate((4, 16, 32, 64, 128, 174))]
        current = {r.base: (r, None) for r in ranges}
        current[m.HOST + (3 << 30)] = free(m.HOST + (3 << 30))
        result = m.residency({"high/private_wc": ranges}, PAGE, lambda a: [0, 1, 32769, 0] * 1024,
                             current.__getitem__, 42)
        buckets = result["wc_by_allocation_bytes"]
        self.assertEqual(len(buckets), 6)
        self.assertEqual(buckets["other"]["virtual_pages"], (174 << 20) // PAGE)
        self.assertEqual(buckets[str(128 << 20)]["commit_bytes"], 128 << 20)
        self.assertGreater(buckets[str(64 << 20)]["unverified"], 0)
        for field, total in result["groups"]["high/private_wc"].items():
            self.assertEqual(sum(bucket[field] for bucket in buckets.values()), total, field)

    def test_unmapped_allocation_never_counts_as_invalid(self):
        self.current[m.HOST] = free(m.HOST)
        report = m.residency(self.groups, PAGE, lambda a: [0] * len(a), self.current.__getitem__, 1)
        self.assertFalse(report["complete"])
        self.assertEqual(report["groups"]["high/private_wc"]["unverified"], 3)
        self.assertEqual(report["groups"]["high/private_wc"]["invalid"], 1)

    def test_error_and_deadline_are_partial(self):
        def fail(addrs):
            raise OSError()

        result = m.residency(self.groups, PAGE, fail, self.current.__getitem__, 1)
        self.assertEqual(result["stop"], "query_failure")
        self.assertEqual(result["groups"]["high/private_wc"]["unverified"], 4)
        result = m.residency(self.groups, PAGE, fail, self.current.__getitem__, 1,
                             clock=iter([0, 2, 3]).__next__)
        self.assertEqual(result["stop"], "time_limit")
        self.assertFalse(result["complete"])

    def test_walk_filters_guest_and_mapped_addresses(self):
        at = m.HOST
        entries = {
            0: free(0), PAGE: alloc(PAGE), 2 * PAGE: free(2 * PAGE, at - 2 * PAGE),
            at: alloc(at, kind="page_file"), at + PAGE: alloc(at + PAGE),
            at + 2 * PAGE: alloc(at + 2 * PAGE, protection=m.PAGE_WRITECOMBINE),
        }
        groups = m.defaultdict(list)
        result = m.walk(entries.__getitem__, at + 3 * PAGE, PAGE, sample_ranges=groups)
        self.assertTrue(result["complete"])
        self.assertEqual({key: [r.base for r in value] for key, value in groups.items()},
                         {"high/private": [at + PAGE], "high/private_wc": [at + 2 * PAGE]})


class RunTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        lab = Path(tmp.name).resolve()
        self.exe = lab / "probe" / "puffin.exe"
        self.exe.parent.mkdir()
        self.exe.write_bytes(b"fixture only")
        self.run = lab / "runs" / "private-name"
        self.run.mkdir(parents=True)
        (self.run / "pid").write_text("4321987")
        self.meta = dict(run=self.run.name, arm="probe", utc="2026-01-01T00:00:00+00:00",
                         command=[str(self.exe), "run", "title", "--execute"],
                         env={"LARP_DATA_DIR": str(self.run / "data")},
                         exe_sha256=m.digest(self.exe))
        (self.run / "run.json").write_text(json.dumps(self.meta))
        self.start = m.datetime.fromisoformat(self.meta["utc"]).timestamp()
        self.closed = []
        totals = iter([0, 2 * PAGE])
        self.win = SimpleNamespace(
            info=SimpleNamespace(maximum=2 * PAGE - 1, page=PAGE),
            open=self.fake_open, identify=lambda proc: (self.exe, self.start + 3),
            counters=lambda proc: {"private_commit_bytes": next(totals)},
            query=lambda proc, at: free(0) if not at else alloc(at), close=self.closed.append)

    def fake_open(self, rights, inherit, pid):
        self.assertEqual((rights, inherit, pid), (0x100400, False, 4321987))
        return 71

    def test_signed_drift_and_residual_redaction(self):
        report = m.profile(self.run, self.win)
        self.assertEqual(report["before"]["residual_bytes"], -PAGE)
        self.assertEqual(report["after"]["residual_bytes"], PAGE)
        self.assertEqual(report["private_drift_bytes"], 2 * PAGE)
        self.assertEqual(self.closed, [71])
        for term in ("4321987", "private-name", "puffin.exe", "title", "command", "pid", "base"):
            self.assertNotIn(term, json.dumps(report))

    def test_wrong_process_identity_rejected_and_handle_closed(self):
        for path, start in ((self.exe, self.start - 7), (self.exe, self.start + 200),
                            (self.run / self.exe.name, self.start)):
            self.win.identify = lambda proc: (path, start)
            with self.assertRaises(ValueError):
                m.profile(self.run, self.win)
        self.assertEqual(self.closed, [71, 71, 71])

    def test_refuse_inactive_or_replaced_binary(self):
        (self.run / "exit.json").touch()
        with self.assertRaises(ValueError):
            m.target(self.run)
        (self.run / "exit.json").unlink()
        self.exe.write_bytes(b"changed")
        with self.assertRaises(ValueError):
            m.target(self.run)

    def test_process_exit_prevents_publishing_report(self):
        self.win.counters = lambda proc: m.Queries.counters(SimpleNamespace(wait=lambda *a: 0), proc)
        with self.assertRaises(ValueError):
            m.profile(self.run, self.win)
        self.assertEqual(self.closed, [71])


if __name__ == "__main__":
    unittest.main()
