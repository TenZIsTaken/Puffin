"""Synthetic copies only. No title, device, private cache or build access."""
import importlib.util
import os
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]
import test_translation_cache_snapshot as snapshot
import test_translation_history_audit as fixture
import translation_historical as historical
import translation_trial_cache as t
from translation_trial_cache import gate, s, v


@unittest.skipUnless(importlib.util.find_spec("blake3"), "requires Python blake3")
class Trial(unittest.TestCase):
    def setUp(self):
        # Actual detached four-record synthetic campaign, including release
        # and title pins. The small preparation fixture has no batch PSOs.
        case = snapshot.Snapshot()
        self.addCleanup(case.doCleanups)
        case.setUp()
        detached = s.create(*case.args)
        self.trial = case.campaign.parent / "trial-test"
        self.trial.mkdir()
        self.seed = self.trial.parent.parent / "seed/cache"
        self.cache = t.paths(self.trial)
        self.train_args = (self.trial, *case.args[2:], detached["snapshot_sha256"])
        self.b = case.folder / "cache-B"
        self.batch = "1"*16 + "+" + "2"*16
        real = t.reduced
        self.compiler = case.meta["switches"]
        for mock in (patch.object(t, "SOURCE", case.campaign.name),
                     patch.object(t, "SEED", t.summary(t.checked(self.seed)[1])),
                     patch.object(gate, "BATCH_PAIRS", v.fingerprint([self.batch])),
                     patch.object(t, "reduced", lambda x: real({**x, gate.BATCH: self.batch}))):
            mock.start()
            self.addCleanup(mock.stop)
        self.reduce = real
        self.plan = dict(caches={a: str(p) for a, p in self.cache.items()},
                         switches={"A": {}, "B": {**self.compiler, "LARP_HEAP_PACKED": "1"}})
        snapshot.save(self.trial / "plan.json", self.plan)
        # Any attempt to source the live historical B copy instead of its
        # detached snapshot would now use changed bytes.
        case.shader.write_bytes(b"live output changed")

    def prepare(self):
        self.receipt = t.training(*self.train_args)
        self.pin = self.receipt["origin_sha256"]
        self.opening = t.origin(self.trial, self.pin)
        self.assertEqual(self.opening["expected_plan"], {"A": {}, "B": self.compiler})
        self.assertEqual(self.receipt["expected_plan_sha256"], v.fingerprint(self.opening["expected_plan"]))
        self.assertFalse(self.receipt["launch"] or self.receipt["score"])

    def trained(self):
        self.prepare()
        paths = []
        self.seal = dict(schema=1, score=False, plan=v.fingerprint(self.plan), warm_paths=paths)
        for a, root in self.cache.items():
            run = self.trial / ("training-" + a)
            paths.append(str(run))
            before = historical.cache_state(root, True)[0]
            self.assertEqual(before, self.opening["initial"][a]["state"])
            snapshot.save(run / "variant-before.json", dict(state=before))
            # Training grows all six files. The sealed copy must restore
            # their identical opening bytes, retaining the new compiler data.
            for name in t.HISTORY:
                with (root / name).open("ab") as out:
                    out.write(a.encode())
            key = a.lower()*32
            if a == "B":
                fixture.write(fixture.shard(root, "f"*32), fixture.blob(b"new trained blob"))
                key = "f"*32
            fixture.manifest(root, a.lower()*64, {"9"*32: key})
            after = historical.cache_state(root)[0]
            snapshot.save(run / "variant-after.json", dict(state=after))
            self.seal[a] = dict(after, history=before["history"])
        seal = snapshot.save(self.trial / "seal.json", self.seal)
        self.freeze_args = self.trial, self.pin, v.digest(seal)
        # Only the external process/release evidence check is synthetic.
        check = patch.object(historical, "train", return_value=self.seal)
        self.verifier = check.start()
        self.addCleanup(check.stop)

    def frozen(self):
        self.trained()
        record = t.freeze(*self.freeze_args)
        self.verifier.assert_called_once_with(self.plan, [Path(p) for p in self.seal["warm_paths"]])
        self.pins = (*self.freeze_args[1:], record["frozen_sha256"])
        self.assertFalse(record["launch"] or record["score"])
        self.assertRaises(ValueError, t.freeze, *self.freeze_args)

    def test_unchanged_opening_and_fresh_copies(self):
        self.prepare()
        for arm, src in (("A", self.seed), ("B", self.b)):
            data = t.checked(src)[1]
            manifest, = [n for n in data["files"] if n.startswith(t.BLOBS + "warm-manifest-")]
            self.assertEqual(data["files"].pop(manifest)[1], self.opening["initial"][arm]["removed"]["sha256"])
            dst = self.cache[arm]
            self.assertEqual(t.checked(dst)[1], data)
            for name in data["files"]:
                self.assertTrue((dst / name).stat().st_mode & 0o200)
                self.assertFalse((dst / name).samefile(src / name))
            self.assertTrue((dst / "empty/sub").is_dir())
            t.check_training(self.trial, arm, self.pin)
        self.assertRaises(ValueError, t.training, *self.train_args)
        (self.cache["A"] / "empty/new-dir").mkdir()
        self.assertRaises(ValueError, t.check_training, self.trial, "A", self.pin)

    def test_unrecognized_batch_and_wrong_snapshot_pins(self):
        for x in (self.compiler, {**self.compiler, gate.BATCH: "f"*16 + "+" + "e"*16}):
            self.assertRaises(ValueError, self.reduce, x)
        for n in (1, 2, 3):
            args = list(self.train_args)
            args[n] = "0"*64
            self.assertRaises(ValueError, t.training, *args)
        self.assertFalse(self.cache["A"].exists())

    def test_extra_seed_file_rejected_even_with_fresh_digests(self):
        fixture.write(self.seed / "stale.tmp", b"partial")
        self.assertRaises(ValueError, t.training, *self.train_args)
        self.assertFalse(self.cache["A"].exists())

    def test_cross_arm_storage_mismatch_even_with_adjusted_seed_pin(self):
        fixture.write(self.seed / "dstorage/data.bin", b"different")
        with patch.object(t, "SEED", t.summary(t.checked(self.seed)[1])):
            self.assertRaises(ValueError, t.training, *self.train_args)
        self.assertFalse((self.trial / t.ORIGIN).exists())

    def test_preexisting_empty_destination_prevents_both(self):
        self.cache["B"].mkdir()
        self.assertRaises(ValueError, t.training, *self.train_args)
        self.assertFalse(self.cache["A"].exists())

    def test_incomplete_copy_cannot_publish(self):
        actual = t.copy

        def changing(*args, **kwargs):
            result = actual(*args, **kwargs)
            if args[0] == self.b:
                fixture.write(self.seed / "dstorage/data.bin", b"changed")
            return result

        with patch.object(t, "copy", changing):
            self.assertRaises(ValueError, t.training, *self.train_args)
        self.assertFalse((self.trial / t.ORIGIN).exists())
        self.assertRaises(ValueError, t.training, *self.train_args)

    def test_first_copy_cannot_change_while_second_is_built(self):
        actual = t.copy

        def changing(*args, **kwargs):
            result = actual(*args, **kwargs)
            if args[0] == self.b:
                fixture.write(self.cache["A"] / "dstorage/data.bin", b"changed")
            return result

        with patch.object(t, "copy", changing):
            self.assertRaises(ValueError, t.training, *self.train_args)
        self.assertFalse((self.trial / t.ORIGIN).exists())

    def test_training_authority_and_unchanged_opening(self):
        self.trained()
        self.verifier.return_value = dict(self.seal, invalid=True)
        self.assertRaises(ValueError, t.freeze, *self.freeze_args)
        self.verifier.return_value = self.seal
        snapshot.save(Path(self.seal["warm_paths"][0]) / "variant-before.json", dict(state=self.seal["A"]))
        self.assertRaises(ValueError, t.freeze, *self.freeze_args)
        self.assertFalse((self.trial / t.FOLDER).exists())

    def test_same_size_valid_silent_blob_replacement_refused(self):
        self.trained()
        fixture.write(fixture.shard(self.cache["A"], "a"*32), fixture.blob(b"NEW"))
        self.assertRaises(ValueError, t.freeze, *self.freeze_args)
        self.assertFalse((self.trial / t.FOLDER / t.INDEX).exists())

    def test_rebound_or_mutated_opening_rejected(self):
        self.trained()
        changed = self.plan["caches"].copy()
        changed["A"] = str(self.trial / "another")
        other = dict(self.plan, caches=changed)
        snapshot.save(self.trial / "plan.json", other)
        seal = snapshot.save(self.trial / "seal.json", dict(self.seal, plan=v.fingerprint(other)))
        self.assertRaises(ValueError, t.freeze, self.trial, self.pin, v.digest(seal))
        snapshot.save(self.trial / "plan.json", self.plan)
        snapshot.save(seal, self.seal)
        opening = self.trial / t.COMMON / t.HISTORY[0]
        opening.chmod(0o600)
        opening.write_bytes(b"changed ledger")
        s.readonly(opening)
        self.assertRaises(ValueError, t.freeze, *self.freeze_args)
        self.assertFalse((self.trial / t.FOLDER).exists())

    def test_freeze_mixed_history_restore_vacant_only(self):
        self.frozen()
        for a, root in self.cache.items():
            detached = self.trial / t.FOLDER / root.name
            self.assertEqual(historical.cache_state(detached)[0], self.seal[a])
            self.assertNotEqual(historical.cache_state(root)[0]["history"], self.seal[a]["history"])
            t.verified(self.trial, a, *self.pins)
            self.assertRaises(ValueError, t.verified, self.trial, a, *self.pins, restore=True)
            saved = root.rename(self.trial / ("saved-" + a))
            report = t.verified(self.trial, a, *self.pins, restore=True)
            self.assertEqual(report["kind"], "restored")
            self.assertEqual(t.checked(detached, True)[1], t.checked(root)[1])
            self.assertEqual(historical.cache_state(root)[0], self.seal[a])
            for p in root.rglob("*"):
                if p.is_file():
                    self.assertTrue(p.stat().st_mode & 0o200)
                    for d in (detached, saved):
                        self.assertFalse(p.samefile(d / p.relative_to(root)))

    def test_tampered_frozen_files_empty_directories_and_receipts(self):
        self.frozen()
        self.cache["B"].rename(self.trial / "saved-B")
        for n in (0, 1, 2):
            pins = list(self.pins)
            pins[n] = "f"*64
            self.assertRaises(ValueError, t.verified, self.trial, "B", *pins, restore=True)
            pins[n] = None
            self.assertRaises(ValueError, t.verified, self.trial, "B", *pins, restore=True)
        root = self.trial / t.FOLDER / "cache-B"
        renamed = (root / "empty").rename(root / "unexpected")
        self.assertRaises(ValueError, t.verified, self.trial, "B", *self.pins, restore=True)
        renamed.rename(root / "empty")
        p = fixture.shard(root, "f"*32)
        p.chmod(0o600)
        p.write_bytes(fixture.blob(b"NEW trained blob"))
        s.readonly(p)
        self.assertRaises(ValueError, t.verified, self.trial, "B", *self.pins, restore=True)
        self.assertFalse(self.cache["B"].exists())

    def test_unexpected_link_fails_before_restoration(self):
        self.frozen()
        root = self.cache["A"]
        root.rename(self.trial / "saved-A")
        os.link(self.trial / "seal.json", root)
        self.assertRaises(ValueError, t.verified, self.trial, "A", *self.pins, restore=True)
        self.assertTrue(root.samefile(self.trial / "seal.json"))


if __name__ == "__main__":
    unittest.main()
