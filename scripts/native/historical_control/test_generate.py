"""Read-only historical source and patch tests."""

from pathlib import Path
import subprocess
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import generate as control


class MeteringPatch(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.patch, cls.info = control.generate()
        cls.base = {p: control.blob(control.BASE, p) for p in control.FILES}

    def test_pinned_insertions_and_git_parser(self):
        self.assertEqual(control.check_patch(self.patch, self.base), 96)
        self.assertEqual(len(self.patch), 9336)
        self.assertEqual(self.info["patch_sha256"], control.PATCH_SHA256)
        # --numstat turns off application. Nothing is staged or written.
        summary = subprocess.check_output(["git", "--no-replace-objects", "apply", "--numstat", "-"],
                                          input=self.patch, cwd=control.ROOT)
        actual = [line.split("\t") for line in summary.decode().splitlines()]
        self.assertEqual(actual, [[str(n), "0", path] for path, n in zip(
            control.FILES, [14, 15, 1, 1, 5, 12, 48], strict=True)])

    def test_no_optimization_or_extra_hooks(self):
        additions = [line[1:] for line in self.patch.splitlines()
                     if line.startswith(b"+") and not line.startswith(b"+++")]
        self.assertEqual(len(additions), 96)
        text = b"\n".join(additions)
        for symbol in (b"twin_cost", b"cardzones", b"scripted_pan", b"prepare-history", b"flush",
                       b"queue", b"SetCursorPos", b"ClipCursor", b"SetForegroundWindow"):
            self.assertNotIn(symbol, text)
        self.assertEqual(text.count(b'tracing::info!'), 3)
        self.assertEqual(text.count(b'"LARP_PRESENT_INTERVALS"'), 2)
        self.assertEqual(set(self.info["unchanged_cache_meters"]), {"startup_drained", "report_cache_reuse"})
        self.assertEqual([name for name in self.info["files"] if "/pipeline/" in name],
                         [control.GPU + "pipeline/manifest.rs"])

    def test_reject_mutated_source_or_donor(self):
        p = control.GPU + "host.rs"
        donor = control.blob(control.INTERVALS, p)
        damaged = donor.replace(b"self.costs.indirect += indirect_count;", b"self.costs.indirect += 0;")
        self.assertNotEqual(damaged, donor)
        self.assertRaises(ValueError, control.fragment, p, self.base[p], damaged)
        self.assertRaises(ValueError, control.check_patch, self.patch, {**self.base, p: self.base[p]+b"\n"})

    def test_reject_extra_files_deletions_omissions_and_shifted_context(self):
        for bad in (self.patch + self.patch, self.patch[:-1],
                    self.patch.replace(b"+    interval_end:", b"-    interval_end:", 1),
                    self.patch.replace(b"+    interval_end:", b"+    wrong_field:", 1),
                    self.patch.replace(b"@@ -", b"@@ -1", 1),
                    self.patch.replace(b"     intervals: Vec<u32>,", b"     intervals: Vec<u64>,", 1)):
            self.assertNotEqual(bad, self.patch)
            self.assertRaises(ValueError, control.check_patch, bad, self.base)


if __name__ == "__main__":
    unittest.main()
