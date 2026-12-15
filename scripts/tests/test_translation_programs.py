from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_programs import PROGRAMS, verify_programs


class ProgramTests(unittest.TestCase):
    def test_control_and_each_treatment(self):
        for treatment, mask in zip(PROGRAMS, (15, 1, 2, 4, 8), strict=True):
            key = "LARP_" + treatment
            lines = [f"INFO larp_gpu::programs: frame program selection mask={mask}"]
            verify_programs([], {}, treatment)
            verify_programs(lines, {key: "1"}, key)
            for observed, env in [(lines, {}), ([], {key: "1"}), (lines * 2, {key: "1"}),
                                  (lines, {key: "0"}), ([lines[0] + "oops"], {key: "1"})]:
                with self.assertRaises(ValueError):
                    verify_programs(observed, env, treatment)

    def test_partial_and_mixed_programs_are_rejected(self):
        env = {"LARP_FRAME_PROGRAM": "1"}
        with self.assertRaises(ValueError):
            verify_programs(["frame program selection mask=11"], env, "FRAME_PROGRAM")
        with self.assertRaises(ValueError):
            verify_programs(["frame program selection mask=15"],
                            {**env, "LARP_THIN_PLANS": "1"}, "LARP_FRAME_PROGRAM")
