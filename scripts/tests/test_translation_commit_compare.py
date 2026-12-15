"""Offline compact-heap comparison using synthetic completed runs."""

import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_commit_compare as c


def save(path, data):
    path.write_text(json.dumps(data), encoding="utf-8")


def fixture(run, compact):
    run.mkdir()
    (run / "bindings.ini").write_bytes(b"pad")
    (run / "input.txt").write_bytes(b"input")
    (run / "gpu.csv").write_text("name, driver_version\ncard, 123\n")
    save(run / "exit.json", dict(status=0, marks=6))
    env = {"LARP_DATA_DIR": str(run / "data"), "LARP_MEM_LOG": "1"}
    if compact:
        env[c.POLICY] = "1"
    meta = dict(arm="probe", kind="diag", env=env, command=["test"], data={}, exe_sha256="test",
                script=c.digest(run / "input.txt"), shaders={}, runtime={}, title="same", run=run.name)
    save(run / "run.json", meta)
    size = 8 if compact else 128
    markers = "".join(f"2026-01-01T00:00:{i:02}Z input script: frame {i}, stick r x\n"
                      for i in range(0, 60, 10))
    stamp = "2026-01-01T00:00:07Z hostmem:"
    line = (f"{stamp} in the PC's memory 1000: upload, the card's own memory in use 8000 "
            "of a budget 15000, the PC's shared with the card in use 1234 of 15000\n")
    heaps = "".join(f'{stamp} host buffer heap space kind="{k}" heaps=1 grows=1 capacity_kib={m * 1024} '
                    f'free_kib={m * 1024 - 2048} empty_kib=0 largest_kib=128\n'
                    for k, m in [("upload", 128), ("readback", size), ("shared", size)])
    (run / "launcher.log").write_text(line + heaps + markers)
    charge = 2 * size * c.SIZE
    groups = {"high/private": dict(commit_bytes=charge, virtual_bytes=charge),
              "low/private": dict(commit_bytes=0, virtual_bytes=0),
              c.WC: dict(commit_bytes=4096, virtual_bytes=4096)}
    sample = dict(sampled_pages=1, virtual_pages=1, valid=1, invalid=0, unverified=0, valid_shareable=0)
    point = dict(private_commit_bytes=charge + 4096, residual_bytes=0, working_set_bytes=4096,
                 utc="2026-01-01T00:00:06Z")
    sizes = {str(m * c.SIZE): dict(allocations=2 if m == size else 0,
                                    commit_bytes=charge if m == size else 0) for m in (8, 128)}
    report = dict(schema=1, complete=True, stop="end", errors={}, skipped_virtual_bytes=0,
                  unvisited_virtual_bytes=0, groups=groups, region_commit_bytes=charge + 4096,
                  free_bytes=0, limit_bytes=charge + 4096, page_bytes=4096,
                  before=point, after=point, private_drift_bytes=0,
                  high_private_by_heap_size_bytes=sizes, exe_sha256="test", profiler_sha256="abc",
                  wc_sample=dict(complete=False, groups={c.WC: sample},
                                 wc_by_allocation_bytes={"other": dict(sample, commit_bytes=4096)}))
    save(run / "commit-test.json", report)
    return meta, report


class CompareTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.control, self.compact = (Path(tmp.name) / n for n in ("control", "compact"))
        fixture(self.control, False)
        self.meta, self.report = fixture(self.compact, True)

    def test_signed_deltas_and_independent_page_status(self):
        result = c.compare(self.control, self.compact)
        self.assertFalse(result["compact"]["page_sample_complete"])
        self.assertEqual(result["control"]["nearest_device_offset_s"], 1)
        self.assertEqual(result["compact"]["sampled_route_heaps"]["shared"]["peak_occupied_mib"], 2)
        self.assertEqual(result["compact"]["marker_offset_s"], 6)
        change = result["compact_minus_control_mib"]
        self.assertEqual(change["private_before"], -240)
        self.assertEqual(change["readback_capacity"], -120)
        self.assertEqual(change["ordinary_high_private_128"], -256)
        self.assertEqual(change["ordinary_high_private_8"], 16)
        self.assertNotIn(self.compact.parent.name, json.dumps(result))

    def test_different_inputs_rejected(self):
        self.meta["env"]["LARP_RESOLUTION"] = "other"
        save(self.compact / "run.json", self.meta)
        with self.assertRaisesRegex(ValueError, "inputs differ"):
            c.compare(self.control, self.compact)

    def test_reject_wrong_order_and_duplicate_walk(self):
        with self.assertRaisesRegex(ValueError, "policy"):
            c.compare(self.compact, self.control)
        save(self.compact / "commit-another.json", self.report)
        with self.assertRaisesRegex(ValueError, "one allocation"):
            c.compare(self.control, self.compact)

    def test_failed_coverage_and_page_audits(self):
        for key in ("limit_bytes", "region_commit_bytes", "private_drift_bytes"):
            with self.assertRaises(ValueError):
                c.audit(dict(self.report, **{key: 99}))
        self.report["wc_sample"]["wc_by_allocation_bytes"]["other"]["invalid"] = 2
        with self.assertRaisesRegex(ValueError, "page counts"):
            c.audit(self.report)

    def test_missing_sample_cannot_be_reported_as_complete(self):
        sample = self.report["wc_sample"]
        sample["complete"] = True
        for row in (sample["groups"][c.WC], sample["wc_by_allocation_bytes"]["other"]):
            row.update(valid=0, unverified=1)
        with self.assertRaisesRegex(ValueError, "missing observations"):
            c.audit(self.report)

    def test_inconsistent_heap_free_space_rejected(self):
        path = self.compact / "launcher.log"
        path.write_text(path.read_text().replace("empty_kib=0", "empty_kib=999999"))
        with self.assertRaisesRegex(ValueError, "heap report"):
            c.compare(self.control, self.compact)

    def test_runtime_binding_change_rejected(self):
        (self.control / "bindings.ini").write_bytes(b"different")
        with self.assertRaisesRegex(ValueError, "inputs differ"):
            c.compare(self.control, self.compact)

    def test_outside_marker_rejected(self):
        self.report["after"]["utc"] = "2026-01-01T00:00:12Z"
        save(self.compact / "commit-test.json", self.report)
        with self.assertRaisesRegex(ValueError, "right-stick"):
            c.compare(self.control, self.compact)


if __name__ == "__main__":
    unittest.main()
