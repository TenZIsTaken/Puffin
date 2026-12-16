"""Synthetic ordered histories, independent of the SDK and private cache."""
from pathlib import Path
from random import Random
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_shadow_residency as residency


class ShadowTests(unittest.TestCase):
    def test_inclusive_radius_and_different_states(self):
        anchors = {1: [200, 500], 2: [329]}
        trial = {"left": (1, 72), "right": (1, 328), "between": (1, 329),
                 "absent": (3, 200), "future": (1, 372), "last": (1, 629)}
        distances = residency.plan(trial, anchors)
        self.assertEqual(distances["absent"], None)
        self.assertEqual(residency.far_keys(distances, 128), {"between", "absent", "last"})

    def test_arbitrary_ordered_sets_against_full_pair_comparison(self):
        rng = Random(38270)
        for _ in range(50):
            anchors = {i: sorted(rng.sample(range(0, 6000, 2), rng.randrange(64))) for i in range(24)}
            trial = {str(i): (rng.randrange(26), i) for i in rng.sample(range(1, 6000, 2), 256)}
            self.assertEqual(residency.plan(trial, anchors), {
                k: min((abs(a-i) for a in anchors.get(s, [])), default=None)
                for k, (s, i) in trial.items()
            })
        for seq in ([1, 1], [3, 2], [1, 2, 4]):
            with self.assertRaises(ValueError):
                residency.plan({"x": (1, 2)}, {1: seq})

    def test_cull_name_delimiters(self):
        for name in (b"group:CS_Visibility_1234abcd", b"DownsampleMinDepth", b"g:p_HiZ_A"):
            self.assertTrue(residency.culling(b"\x00"+name+b"_Wrapped\x00"))
        for data in (b"DepthPyramid", b"CS_VisibilityExtra_Wrapped", b"a_Wrapped:Hiz_Wrapped"):
            self.assertFalse(residency.culling(data))

    def test_history_identity_and_duplicate_rejection(self):
        with tempfile.TemporaryDirectory() as folder:
            file = Path(folder) / "drawn"
            key = "b" * 32
            file.write_bytes((key + "\n").encode())
            self.assertEqual(residency.names(file)[0], {key})
            for invalid in ("", key + "\n" + key, "xyz", key.upper(), key+" "):
                file.write_bytes(invalid.encode())
                with self.assertRaises(ValueError):
                    residency.names(file)


if __name__ == "__main__":
    unittest.main()
