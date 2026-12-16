"""Online allocation policy, adverse cases and physical receipt mutation checks."""
from hashlib import sha256
from pathlib import Path
import random
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_stream_cohorts as replay
from test_translation_stream_placement import mixed_classes, pinning, remainder


M = replay.MIB
U = replay.UNIT


def add(policy, key, size):
    policy.allocate(key, replay.stream.request_pool(0, size, U), size, U)


def decode(data):
    with TemporaryDirectory() as root:
        path = Path(root)/"sample.bin"
        path.write_bytes(data)
        c, _, binary = replay.placement.workload(path)
    return c, *replay.model(c, binary)


def transcript(rows, fixed):
    # One target, one small and one dedicated stay outside every custom arm.
    text = (f"0 1 1 0 0 0 0 0\n0 2 3 {35*M+4096} {436*M} 5 1 6\n"
            f"1 1 1 0 0 0 0 0\n1 2 3 {35*M+4096} {244*M} 3 1 6\n"
            f"2 1 1 0 0 0 0 0\n2 2 3 {35*M+4096} {308*M} 4 1 6\n"
            f"3 1 1 0 0 0 0 0\n3 2 3 {35*M+4096} {372*M} 5 1 6\n")
    for arm, name in enumerate(replay.NAMES, 4):
        for seq, (us, live, held) in enumerate(((1, 0, 0), (3, 35*M+4096, 6))):
            values = (arm, seq+1, us, live, *fixed[seq][:3], held, *rows[name][seq])
            text += " ".join(map(str, values)) + "\n"
    return text.encode("ascii")


class CohortTests(unittest.TestCase):
    def test_pressure_only_on_growth(self):
        policy = replay.Cohorts("combined")
        for i in range(1, 65):
            add(policy, i, 16*M)
        before = policy.owners.copy()
        self.assertEqual(policy.capacity, replay.HIGH)
        add(policy, 65, 3*M)
        self.assertEqual(policy.capacity, replay.HIGH+6*M)
        add(policy, 66, 3*M)
        self.assertEqual(policy.pressure_growth, 1)
        self.assertEqual(policy.owners[66][1], 3*M//U)
        add(policy, 67, 13*M)
        self.assertEqual(policy.capacity, replay.HIGH+19*M)
        self.assertEqual(policy.owners[67][1], 0)
        self.assertTrue(all(policy.owners[k] == slot for k, slot in before.items()))
        self.assertEqual(policy.census()[4], 0)

    def test_completed_release_signal_and_expiration(self):
        def wave(extra_before, extra_after):
            p = replay.Cohorts("recent_release")
            add(p, 1, 16*M)
            for k in range(2, 34):
                add(p, k, 16*M)
            if extra_before:
                add(p, 34, U)
            p.release(1)
            if extra_after:
                for k in range(35, 67):
                    add(p, k, 16*M)
                add(p, 67, U)
            return p
        short = wave(False, False)
        self.assertEqual(short.until[256], short.traffic + replay.WINDOW)
        self.assertFalse(wave(True, False).until)
        expired = wave(False, True)
        self.assertLess(expired.until[256], expired.traffic)
        previous = expired.recent_growth
        for p in (short, expired):
            prior = p.serial
            for k in range(100, 105):
                add(p, k, 16*M)
                if p.serial != prior:
                    break
            self.assertGreater(p.serial, prior)
        self.assertEqual(short.recent_growth, 1)
        self.assertEqual(expired.recent_growth, previous)

    def test_reuse_oldest_then_lowest_and_one_global_spare(self):
        policy = replay.Cohorts("oldest64")
        for i in range(1, 13):
            add(policy, i, 16*M)
        for key in (8, 7, 6, 5, 4, 2):
            policy.release(key)
        add(policy, 13, 8*M)
        self.assertEqual(policy.owners[13][:2], (1, 16*M//U))
        for key in (9, 10, 11, 12):
            policy.release(key)
        self.assertEqual((policy.spare, policy.capacity), (2, 128*M))
        self.assertEqual(policy.census()[2], 64*M)
        with self.assertRaises(ValueError):
            policy.release(12)
        with self.assertRaises(ValueError):
            add(policy, 13, M)

    def test_exclusions(self):
        p = replay.Cohorts("combined")
        for pool, size, align in [(1, M, U), (2, U, 4096), (5, 8*M, U), (0, 2*M, U),
                                  (4, 17*M, U), (0, M, 4096), (0, M-1, U), (0, 0, U)]:
            with self.subTest(pool=pool, size=size, align=align), self.assertRaises(ValueError):
                p.allocate(1, pool, size, align)
        self.assertEqual(p.census()[:3], (0, 0, 0))

    def test_adverse_survivors_and_remainders_remain_visible(self):
        for payload, total, original in [(pinning(), 384, 192), (pinning(anchor=2), 384, 192),
                                         (remainder(), 192, 128)]:
            c, rows, _ = decode(payload)
            self.assertEqual(rows["combined"][-1][1], total*M)
            self.assertEqual(c.samples[-1][5]["matching_classes"][0], original*M)

    def test_adverse_growth_above_shared_even_under_pressure(self):
        # 12 x 5 + 3 fits a 64 MiB block. Whole-copy growth strands one
        # extra 3 MiB slot and requires thirteen independent heap creations.
        combined = replay.Cohorts("combined")
        control = replay.Cohorts("oldest64")
        for key, size in enumerate([16]*64 + [5]*12 + [3], 1):
            for policy in (combined, control):
                add(policy, key, size*M)
        self.assertEqual(combined.capacity, replay.HIGH+66*M)
        self.assertEqual(control.capacity, replay.HIGH+64*M)
        self.assertEqual(combined.pressure_growth, 13)

    def test_randomized_prefix_no_movement_and_no_overlap(self):
        rng = random.Random(14871)
        p = replay.Cohorts("combined")
        owners = {}
        for k in range(1, 1001):
            if owners and rng.randrange(100) < 36:
                prior = rng.choice(list(owners))
                p.release(prior)
                del owners[prior]
            else:
                add(p, k, rng.randint(1, 256)*U)
                page, start, size, birth = p.owners[k]
                self.assertLessEqual(start+size, p.pages[page].units)
                self.assertTrue(all(i != page or end <= start or begin >= start+size
                                    for i, begin, end, _ in owners.values()))
                owners[k] = page, start, start+size, birth
            self.assertEqual(owners, {key: (i, at, at+width, t)
                                      for key, (i, at, width, t) in p.owners.items()})
            p.census()
        self.assertGreater(p.pressure_growth, 0)
        for k in owners:
            p.release(k)
        self.assertEqual(p.census()[0], 0)
        self.assertEqual(len(p.pages), 1)

    def test_receipt_and_corruption(self):
        c, rows, fixed = decode(mixed_classes())
        raw = transcript(rows, fixed)
        actual, refs, result = replay.validate_native(c, raw, rows, fixed)
        self.assertEqual(actual[-1], (180*M, 2))
        self.assertEqual(refs["shared_standard"][-1], 244*M)
        self.assertEqual(result["controls"]["checkpoints"], 2)
        for missing in (raw[:-1], raw + b"\n", raw + raw):
            with self.assertRaises(ValueError):
                replay.validate_native(c, missing, rows, fixed)
        for index in range(len(replay.FIELDS)+8):
            lines = raw.splitlines()
            parts = lines[-1].split()
            parts[index] = str(int(parts[index])+1).encode("ascii")
            lines[-1] = b" ".join(parts)
            with self.subTest(field=index), self.assertRaises(ValueError):
                replay.validate_native(c, b"\n".join(lines)+b"\n", rows, fixed)

    def test_source_digest_before_optional_helper(self):
        with TemporaryDirectory() as temp, patch.object(replay.subprocess, "run") as process:
            data = mixed_classes()
            path = Path(temp)/"sample.bin"
            path.write_bytes(data)
            with self.assertRaises(ValueError):
                replay.run(path, "f"*64, Path(temp)/"absent.exe")
            report = replay.run(path, sha256(data).hexdigest())
            process.assert_not_called()
            self.assertNotIn("warp", report)
            self.assertFalse(report["score"])
            self.assertEqual(report["model"]["arms"]["combined"]["capacity_bytes"]["final"], 244*M)


if __name__ == "__main__":
    unittest.main()
