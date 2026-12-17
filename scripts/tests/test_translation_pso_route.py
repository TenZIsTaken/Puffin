from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_anticipation import Wait
from translation_pso_route import export, ranked_keys


def key(i):
    return f"{i:032x}"


class RouteTests(unittest.TestCase):
    def test_prefer_independent_observations_then_peak_then_draws(self):
        def wait(i, duration):
            return Wait(key(i), 0, duration, False, False)
        logs = [[wait(1, 800), wait(1, 900), wait(2, 700), wait(3, 100)],
                [wait(3, 100)]]
        histories = [[key(4), key(5)], [key(5)]]
        self.assertEqual(ranked_keys(logs, histories), list(map(key, [3, 1, 2, 5, 4])))

    def test_invalid_input_and_existing_output_are_never_overwritten(self):
        with tempfile.TemporaryDirectory() as tmp:
            src, dst = (Path(tmp) / name for name in ("donor", "plan"))
            src.write_bytes(b"bad input")
            with self.assertRaises(ValueError):
                export([], [src], dst)
            self.assertFalse(dst.exists())
            src.write_bytes(f"{key(1)}\r\n".encode())
            self.assertEqual(export([], [src, src], dst), 1)
            self.assertEqual(dst.read_bytes(), f"{key(1)}\n".encode())
            with self.assertRaises(FileExistsError):
                export([], [src], src)
            self.assertEqual(src.read_bytes(), f"{key(1)}\r\n".encode())
