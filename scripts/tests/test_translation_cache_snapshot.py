"""Tiny synthetic campaigns. No private cache, process, GPU or launch access."""
import importlib.util
import os
from pathlib import Path
import shutil
import stat
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]
import test_translation_history_audit as fixture
import translation_cache_snapshot as s
from translation_cache_snapshot import gate, v


def save(path, value):
    return fixture.write(path, s.canonical(value))


@unittest.skipUnless(importlib.util.find_spec("blake3"), "requires Python blake3")
class Snapshot(unittest.TestCase):
    def setUp(self):
        # Reuse the history test's miniature, independently serialized
        # graphics + compute + quad inputs. Exercise the real gate.after.
        x = fixture.History()
        self.addCleanup(x.doCleanups)
        x.setUp()
        lab = x.stage.parent / "lab"
        self.campaign = lab / "variants/render-test"
        self.campaign.mkdir(parents=True)
        self.cache, self.prep, self.folder = s.layout(self.campaign, "B")
        x.seed = shutil.copytree(x.seed, lab / "seed/cache")
        x.catalog = Path(shutil.copyfile(x.catalog, lab / "seed-catalog.tsv"))
        x.cache = shutil.copytree(x.cache, self.cache)
        x.stage = shutil.copytree(x.stage, self.campaign / "stage")
        x.exe = x.stage / "puffin.exe"
        x.core = x.stage / "D3D12/D3D12Core.dll"
        x.pack = x.stage / "shader-replace"
        x.log = self.prep / "warm.log"
        x.settings = fixture.write(self.prep / "data/settings.ini", x.settings.read_bytes())
        x.env.update({"LARP_" + k: str(x.stage / name) for k, name in v.ASSETS.items()})
        x.env.update(LARP_CACHE_DIR=str(x.cache), LARP_DATA_DIR=str(x.settings.parent))
        x.argv = [str(x.exe), "prepare-history", "--private-cache", str(x.cache),
                  "--settings", str(x.settings), "--jobs", "2", "--warm"]
        x.args = x.seed, x.catalog, x.env, x.argv
        p = patch.dict(os.environ, SYSTEMROOT=x.env["SYSTEMROOT"])
        p.start()
        self.addCleanup(p.stop)
        src = self.campaign / "src/crates"
        fixture.write(src / "larp-gpu/src/pipeline/manifest.rs",
                      b'const RUNTIME_ONLY: X = ["LARP_MEM_LOG"];const RUNTIME_ONLY_PREFIXES: X = ["SYN_"];')
        fixture.write(src / "larp-shader/src/lib.rs", b'const SWITCHES: X = ["LARP_DENSE_USER_DATA"];')
        for directory in (x.seed, x.cache):
            for name in v.STORAGE:
                fixture.write(directory / "dstorage" / name, b"opaque-" + name.encode())
            (directory / "empty/sub").mkdir(parents=True)
        x.run_fixture()
        fixture.write(x.log, b"INFO puffin build build=PUFFIN-BUILD-ID:fixture;\n" + x.log.read_bytes())
        self.history_file = self.cache / "pipelines" / v.HISTORY[0]
        self.manifest = x.file
        self.blob = fixture.shard(self.cache, x.new)
        self.shader = fixture.shard(self.cache, "1"*64)
        # The private Windows launcher pins literal backslashes. Even
        # on POSIX, exercise both spellings of nested assets here.
        stage_files = {k.replace("/", "\\"): h for k, h in gate.inventory(x.stage).items()}
        archive = fixture.write(self.campaign / "source.tar", b"synthetic archive")
        source = dict(revision="1"*40, build="fixture", archive=v.digest(archive))
        save(self.campaign / "source.json", source)
        save(self.campaign / "build.json",
             dict(source, completed="2026-01-01T00:00:00Z", exe=stage_files["puffin.exe"],
                  files=[dict(path=k, sha256=h) for k, h in stage_files.items()]))
        plan = {"A": {}, "B": {"LARP_DENSE_USER_DATA": "1"}}
        save(self.campaign / "plan.json", plan)
        receipts = {name: v.digest(self.campaign / name)
                    for name in ("build.json", "source.json", "source.tar", "plan.json")}
        tools = {Path(m.__file__).name: v.digest(Path(m.__file__))
                 for m in (v, gate, gate.shaders, gate.anticipation, gate.streams)}
        release = dict(build=source["build"], revision=source["revision"], receipts=receipts,
                       exe_sha256=stage_files["puffin.exe"], stage_sha256=v.fingerprint(stage_files),
                       runtime=v.fingerprint({k: h for k, h in stage_files.items() if k != "puffin.exe"}),
                       tools=tools)
        common = dict(schema=1, arm="B", mode="full", score=False, version=self.campaign.name,
                      stage=str(x.stage), cache=str(x.cache))
        self.meta = dict(common, kind="offline-history", jobs=2, seed=str(x.seed), catalog=str(x.catalog),
                         command=x.argv, env={k: val for k, val in x.env.items() if k != "SYSTEMROOT"},
                         tmp=str(self.prep / "temp"), release=release, history=x.pre["history"],
                         settings_sha256=v.digest(x.settings), plan=plan, plan_sha256=v.fingerprint(plan),
                         switches=plan["B"], other_cache_files={"dstorage/"+name: v.digest(x.cache / "dstorage" / name)
                                                               for name in v.STORAGE})
        save(self.prep / "inputs.json", self.meta)
        save(self.prep / "before.json", x.pre)
        self.after = x.post()
        save(self.prep / "after.json", self.after)
        save(self.prep / "exit.json", dict(status=0, timeout=False, started="2026-01-02T01:00:00Z",
                                           stopped="2026-01-02T01:01:00Z", log_sha256=v.digest(x.log)))
        self.receipt = dict(common, kind="verified-offline-history", launch_eligible=True,
                            completed="2026-01-02T01:02:00Z")
        self.freeze()

    def freeze(self):
        self.receipt["sha256"] = {k: v.digest(self.prep / k) for k in s.OUTPUTS}
        receipt = save(self.prep / "receipt.json", self.receipt)
        self.args = self.campaign, "B", v.digest(receipt), self.receipt["sha256"]["after.json"]

    def test_byte_identical_exclusive_detached_snapshot(self):
        result = s.create(*self.args)
        self.assertFalse(result["score"] or result["launch"])
        target = self.folder / self.cache.name
        self.assertEqual(set(v.relative_to(target) for v in target.rglob("*")),
                         set(v.relative_to(self.cache) for v in self.cache.rglob("*")))
        for p in self.cache.rglob("*"):
            if p.is_file():
                copy = target / p.relative_to(self.cache)
                self.assertFalse(copy.samefile(p))
                self.assertEqual(copy.read_bytes(), p.read_bytes())
                self.assertFalse(copy.stat().st_mode & stat.S_IWRITE)
        self.assertRaises(ValueError, s.create, *self.args)
        self.history_file.write_bytes(b"post-launch history")
        self.manifest.write_bytes(b"post-launch manifest")
        self.assertEqual(result, s.verify(*self.args, result["snapshot_sha256"]))
        self.assertRaises(ValueError, s.verify, *self.args, "0"*64)

    def test_bad_external_pins_and_receipt_files(self):
        self.assertRaises(ValueError, s.create, *self.args[:2], "0"*64, self.args[3])
        self.assertRaises(ValueError, s.create, *self.args[:3], "f"*64)
        (self.prep / "warm.log").write_bytes(b"changed")
        self.assertRaises(ValueError, s.create, *self.args)
        self.assertFalse(self.folder.exists())

    def test_both_stage_digests_bound_to_one_nested_inventory(self):
        build = v.load(self.campaign / "build.json")
        release = self.meta["release"]
        audit = v.load(self.prep / "before.json")["config"]["stage"]
        self.assertNotEqual(audit, release["stage_sha256"])
        s.check_stage(build, release, audit)
        self.assertRaises(ValueError, s.check_stage, build, release, release["stage_sha256"])
        self.assertRaises(ValueError, s.check_stage, build, dict(release, stage_sha256=audit), audit)
        nested = next(f for f in build["files"] if "\\" in f["path"])
        build["files"].append(dict(nested, path=nested["path"].replace("\\", "/")))
        self.assertRaises(ValueError, s.check_stage, build, release, audit)

    def test_even_resealed_bad_history_results_fail_the_actual_gate(self):
        self.after["blobs"]["count"] += 1
        save(self.prep / "after.json", self.after)
        self.freeze()
        self.assertRaises(ValueError, s.create, *self.args)
        self.assertFalse(self.folder.exists())

    def test_wrong_absolute_origin_smoke_and_quarantine(self):
        for key, value in (("cache", str(self.campaign / "other")), ("mode", "smoke"),
                           ("launch_eligible", False), ("score", True)):
            with patch.dict(self.receipt, {key: value}):
                self.freeze()
                self.assertRaises(ValueError, s.create, *self.args)
        self.freeze()
        save(self.prep / "quarantine.json", {})
        self.assertRaises(ValueError, s.create, *self.args)
        self.assertFalse(self.folder.exists())

    def test_changed_data_history_manifest_and_shards(self):
        for p in (self.cache / "dstorage/index.bin", self.history_file, self.manifest,
                  self.blob, self.shader, self.prep / "data/settings.ini", self.campaign / "source.tar"):
            with self.subTest(file=p.name):
                raw = p.read_bytes()
                p.write_bytes(raw[:-1] + bytes([raw[-1] ^ 1]))
                self.assertRaises(ValueError, s.create, *self.args)
                self.assertFalse(self.folder.exists())
                p.write_bytes(raw)

    def test_forbid_hard_links_and_path_redirection(self):
        os.link(self.blob, self.campaign / "shared")
        self.assertRaises(ValueError, s.create, *self.args)
        self.assertRaises(ValueError, s.layout, self.campaign / "../render-test", "B")
        self.assertRaises(ValueError, s.layout, self.campaign, "../cache-B")
        self.assertFalse(self.folder.exists())

    def test_no_linked_directories(self):
        try:
            (self.cache / "redirect").symlink_to(self.prep, target_is_directory=True)
        except (OSError, NotImplementedError):
            # The Windows test account may lack symlink privileges.
            # Model the directory junction bit reported by lstat.
            self.reparse(self.cache / "empty")
        else:
            self.assertRaises(ValueError, s.create, *self.args)
        self.assertFalse(self.folder.exists())

    def reparse(self, target):
        original = Path.lstat

        def marked(p):
            info = original(p)
            if p != target:
                return info
            return SimpleNamespace(st_file_attributes=0x400, st_mode=info.st_mode, st_nlink=1)

        with patch.object(Path, "lstat", marked):
            self.assertRaises(ValueError, s.create, *self.args)

    def test_no_reparse_points_or_ambiguous_names(self):
        self.reparse(self.cache / "empty")
        self.reparse(self.blob)
        for name in ("id:alternate", "../other", "bad.", "NUL", "COM1.bin", "bad "):
            self.assertRaises(ValueError, s.plain_name, name)
        self.assertFalse(self.folder.exists())

    def test_post_copy_source_change_leaves_unsealed_single_use_destination(self):
        old = s.transfer

        def racing_transfer(source, tree, target=None):
            result = old(source, tree, target)
            if source == self.cache and target is not None:
                (self.cache / "new-empty").mkdir()
            return result

        with patch.object(s, "transfer", racing_transfer):
            self.assertRaises(ValueError, s.create, *self.args)
        self.assertTrue(self.folder.is_dir())
        self.assertFalse((self.folder / s.INDEX).exists())
        self.assertRaises(ValueError, s.create, *self.args)

    def test_seal_tracks_empty_directories_and_file_mutations(self):
        key = s.create(*self.args)["snapshot_sha256"]
        empty = self.folder / self.cache.name / "empty"
        renamed = empty.with_name("unauthorized")
        empty.rename(renamed)
        self.assertRaises(ValueError, s.verify, *self.args, key)
        renamed.rename(empty)
        copy = self.folder / self.cache.name / self.blob.relative_to(self.cache)
        copy.chmod(stat.S_IWRITE | stat.S_IREAD)
        copy.write_bytes(b"different")
        s.readonly(copy)
        self.assertRaises(ValueError, s.verify, *self.args, key)


if __name__ == "__main__":
    unittest.main()
