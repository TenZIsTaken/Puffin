import hashlib
import json
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_observed_programs as obs


A, B, C, D, E, F = (letter * 16 for letter in "abcdef")


def row(frames=20, cost=1.0):
    return {"frames": frames, "ms_per_observed_frame": cost}


def reports():
    result = {name: dict(build=build, segment="route", frames_in_windows=n, segment_frames=n + 10,
                         pipeline_counters=None, heaviest={}, draws_by_last_stage={})
              for (name, (build, _)), n in zip(obs.PROFILES.items(), (100, 200))}
    stats, warm = result.values()
    stats["heaviest"] = {
        f"draws: mesh {A} + pixel {B}": row(40, 3),
        f"draws: mesh {A}": row(10, 7),
        f"compute {C}": row(40, 1),
        f"between lists: after compute {F}": row(100, 5),
    }
    warm["heaviest"] = {
        f"draws: mesh {A} + pixel {B} [rt=6/6]": row(20, 2),
        f"compute {C}": row(180, 0.5),
        f"draws: vertex {D} + pixel {obs.REPLACEMENT} [rt=1/1]": row(200, 9),
    }
    stats["draws_by_last_stage"] = {f"pixel {B}": row(100, 100)}
    warm["draws_by_last_stage"] = {f"pixel {E}": row(50, 50)}
    stats["pipeline_counters"] = dict(hz=1000000000, programs={
        f"pixel {B}": dict(ps=123),
        f"compute {F}": dict(cs=456),
        "layer: uploads into texture objects": dict(samples=5),
    })
    return result


def container(stage):
    program = struct.pack("<II4sIII", stage << 16 | 102, 7, b"DXIL", 262, 16, 4) + b"NOBC"
    return (b"DXBC" + bytes(16) + struct.pack("<4I", 1, 44 + len(program), 1, 36)
            + struct.pack("<4sI", b"DXIL", len(program)) + program)


class ObservedProgramsTests(unittest.TestCase):
    def test_rank_uses_coverage_and_preserves_unmatched_and_rt(self):
        output = obs.select(reports())
        self.assertEqual(output["stage_counts"], dict(mesh=1, pixel=3, compute=2, vertex=1))
        self.assertEqual([e["ids"] for e in output["events"]],
                         [[C], [A, B], [D, obs.REPLACEMENT], [A]])
        cs, pair, replacement, alone = output["events"]
        self.assertAlmostEqual(cs["balanced_ms_per_frame"], 0.4)
        self.assertAlmostEqual(pair["balanced_ms_per_frame"], 0.2)
        self.assertEqual(pair["profiles"]["warm02"]["rt"], "6/6")
        self.assertTrue(replacement["known_replacement"])
        self.assertIsNone(replacement["balanced_ms_per_frame"])
        self.assertFalse(alone["matched"])

    def test_counters_and_final_stage_do_not_contribute_pair_costs(self):
        output = obs.select(reports())["sources"]
        self.assertEqual(output[B]["observed"]["stats01"]["last_stage"]["ms_per_frame"], 100)
        self.assertEqual(output[B]["observed"]["stats01"]["counters"], {"ps": 123})
        self.assertEqual(output[F]["observed"], {"stats01": {"counters": {"cs": 456}}})
        self.assertNotIn("events", output[E]["observed"]["warm02"])

    def test_invalid_capture_measurement_or_alias(self):
        for update in (dict(build="other"), dict(segment="other"), dict(frames_in_windows=0),
                       dict(heaviest={f"compute {C} extra": row()}),
                       dict(heaviest={f"compute {C}": row(101)}),
                       dict(heaviest={f"compute {C}": row(cost=float("nan"))}),
                       dict(heaviest={f"compute {C}": row(cost=-1)}),
                       dict(heaviest={f"draws: vertex {A} + pixel {B}": row()}),
                       dict(heaviest={f"draws: mesh {A} [rt=0/0]": row(),
                                      f"draws: mesh {A} [rt=1/1]": row()})):
            with self.subTest(update=update), self.assertRaises(ValueError):
                docs = reports()
                docs["stats01"].update(update)
                obs.select(docs)

    def test_record_requires_full_digest_prefix_and_dxil_stage(self):
        data = container(13)
        full = hashlib.sha256(data).hexdigest()
        key = full[:16]
        output = dict(sources={key: dict(stage="mesh")})
        obs.verify_sources(output, {key: data}, hashlib.sha256)
        self.assertEqual(output["sources"][key]["blake3"], full)
        for bad in ({}, {key: container(5)}):
            with self.assertRaises(ValueError):
                obs.verify_sources(output, bad, hashlib.sha256)
        output["sources"][key]["stage"] = "pixel"
        with self.assertRaises(ValueError):
            obs.verify_sources(output, {key: data}, hashlib.sha256)

    def test_sources_are_distinct_sorted_lf_and_bound_to_summary(self):
        result = obs.select(reports())
        with TemporaryDirectory() as directory:
            path = Path(directory)
            obs.write_selection(result, path)
            ids = (path / "sources.txt").read_bytes()
            summary = json.loads((path / "selection.json").read_bytes())
            self.assertEqual(ids, "".join(x + "\n" for x in sorted(result["sources"])).encode())
            self.assertEqual(summary["sources_sha256"], hashlib.sha256(ids).hexdigest())
            with self.assertRaises(FileExistsError):
                obs.write_selection(result, path)


if __name__ == "__main__":
    unittest.main()
