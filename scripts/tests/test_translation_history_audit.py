"""Offline mutation tests, synthetic ledgers and payloads only."""
import importlib.util
import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_history_audit as a
import translation_variants as v


def record(body):
    return struct.pack("<I", len(body)) + body


def blob(payload):
    return b"VICBLOB1" + struct.pack("<Q", len(payload)) + a.b3(payload).digest()[:16] + payload


def shader(name):
    body = b"VSH5" + struct.pack("<I", 6) + record(b"DXBC") + bytes(21*4)
    return body + a.b3(bytes.fromhex(name) + body).digest()


def shard(cache, name):
    return cache / ("shaders" if len(name) == 64 else "pipelines/blobs") / name[:2] / name[2:]


def write(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(value)
    return path


def manifest(cache, identity, entries):
    pairs = b"".join(bytes.fromhex(k + n) for k, n in sorted(entries.items()))
    body = b"VICMAN02" + bytes.fromhex(identity) + pairs
    return write(cache / "pipelines/blobs" / f"warm-manifest-v2-{identity}.bin", body + a.b3(body).digest())


@unittest.skipUnless(importlib.util.find_spec("blake3"), "requires Python blake3")
class History(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name).resolve()
        self.seed, self.cache, self.stage = root / "seed", root / "private", root / "stage"
        self.catalog, self.log = root / "catalog.tsv", root / "log"
        self.settings = write(root / "data/settings.ini", b"depth_of_field = off\n")
        self.exe = write(self.stage / "puffin.exe", b"synthetic executable")
        self.core = write(self.stage / "D3D12/D3D12Core.dll", b"synthetic core")
        self.system = write(root / "os/System32/d3d12.dll", b"synthetic system")
        self.pack = self.stage / "shader-replace"
        write(self.pack / "one", b"synthetic")
        self.env = {"LARP_" + k: val for k, val in v.PROFILE.items()}
        self.env.update({"LARP_" + k: str(self.stage / rel) for k, rel in v.ASSETS.items()})
        self.env.update(LARP_DATA_DIR=str(self.settings.parent), LARP_CACHE_DIR=str(self.cache),
                        LARP_MEM_LOG="1", SYSTEMROOT=str(root / "os"), LARP_DENSE_USER_DATA="1")
        self.argv = [str(self.exe), "prepare-history", "--warm", "--private-cache", str(self.cache),
                     "--settings", str(self.settings), "--jobs", "2"]
        # First two graphics states share a target. Only the second recorded
        # a mask. A third state with another target must remain unmasked.
        vs, ms, cs, vs2 = [b"DXBC" + bytes([i]) for i in range(4)]
        stages = [(0, vs, 28), (5, cs, None), (7, ms, 28), (0, vs2, 10)]
        shaders = b"VICPSHD1" + b"".join(record(data) for _, data, _ in stages)
        pipelines = b"VICPSOS1"
        for i, data, target in stages:
            name = int(a.b3(data).hexdigest()[:16], 16)
            body = struct.pack("<BBQB", 1, i, name, int(i != 5))
            if i != 5:
                body += struct.pack("<II9I", 15, 36, target, *([0]*7), 1) + struct.pack("<III", 16, 4, 45)
            pipelines += record(body)
        self.vs, self.ms, self.vs2 = "1"*32, "2"*32, "3"*32
        self.cs = a.b3(b"compute" + a.b3(cs).hexdigest()[:16].encode()).hexdigest()[:32]
        self.vq, self.mq = (a.b3((k + " quad mask").encode()).hexdigest()[:32] for k in (self.vs, self.ms))
        draw = (self.ms + "\n" + self.mq + "\n").encode()
        masks = (self.ms + "\n").encode()
        data = dict(zip(v.HISTORY, [pipelines, shaders, draw, masks]))
        self.catalog.write_text("index\tkey\tknown\tdepth\tstate\tfamily\tproducer\tpixel\tcut\tsibling\trelated\n"
                                + "".join(f"{i}\t{k}\t{int(i == 2)}\t0\t0\t0\t0\t0\t0\t0\t0\n"
                                          for i, k in ((0, self.vs), (2, self.ms), (3, self.vs2)))
                                + "#end\t4\t3\t2\t1\n", encoding="ascii")
        self.old, self.new, self.cname = "a"*32, "b"*32, "c"*32
        self.keys = (self.vs, self.ms, self.vq, self.mq, self.vs2)
        for directory in (self.cache, self.seed):
            for file, value in data.items():
                write(directory / "pipelines" / file, value)
            write(shard(directory, self.old), blob(b"old"))
            write(shard(directory, "0"*64), shader("0"*64))
        seed_file = manifest(self.seed, "c"*64, dict.fromkeys(self.keys, self.old))
        pins = patch.dict(a.PINS, history=v.fingerprint({k: a.b3(x).hexdigest() for k, x in data.items()}),
                          catalog=v.digest(self.catalog), manifest=v.digest(seed_file),
                          pack=v.fingerprint(a.inventory(self.pack)), settings=v.digest(self.settings),
                          replacements="4"*64, matching=1, usable=1)
        pins.start()
        self.addCleanup(pins.stop)
        self.args = (self.seed, self.catalog, self.env, self.argv)

    def run_fixture(self, smoke=False):
        if smoke:
            self.argv += ["--limit", "5"]
        self.pre = json.loads(json.dumps(a.before(*self.args)))
        self.assertFalse(self.pre["launch_eligible"])
        self.graphics = dict.fromkeys(self.keys[:4 if smoke else 5], self.old)
        self.graphics[self.vs] = self.new
        write(shard(self.cache, self.new), blob(b"new"))
        write(shard(self.cache, self.cname), blob(b"compute"))
        write(shard(self.cache, "1"*64), shader("1"*64))
        n = len(self.graphics) + 1
        cfg = self.pre["config"]
        key = "1"*64
        key_digest = a.b3((key + "\n").encode()).hexdigest()
        entry_digest = a.b3((key + "\t" + shader(key)[-32:].hex() + "\n").encode()).hexdigest()
        lines = [
            f"INFO shader replacements: folder read folder={self.pack} usable=1 with_interface=0 refused=0",
            'INFO host device: selected hardware adapter name="NVIDIA GeForce RTX 5070 Ti" vendor=0x10de '
            'device=0x2c05 vram_mib=15995 darwin=false rdna2=false',
            "INFO static samplers: made first, in a fixed order (NVIDIA) samplers=27",
            "INFO screen effects left out (F10 effects) depth_of_field=false vignette=true dark_edges=true heat_haze=true",
            f"history inputs cache={self.cache} pack={self.pack} settings_blake3={cfg['settings']}",
            *(f"history file={k} bytes={(self.cache / 'pipelines' / k).stat().st_size} blake3={h}"
              for k, h in self.pre["history"].items()),
            "history checked records=4 compute=1 graphics=3 containers=4 drawn=2 quad_keys=1",
            f"history adapter view_heap_limit=999999 view_title_limit=606782 wave32=true wave_max=32 replacement_blake3={'4'*64}",
            "history plan jobs=6 quad_mask_variants=2 matching_replacements=1",
            f"history selected={n} workers=2 smoke={str(smoke).lower()}",
            f"history requested={n} accepted={n} compute=1 vertex={n-4} mesh=1 vertex_quad=1 mesh_quad=1 "
            f"replacement_stages=1 fallback_stages=0 lean_stages=0 run_own=0 reusable_names={n-1}",
            "history writer unsent=0 CacheSummary { shader_hits: 6, shader_misses: 1, shader_store_failures: 0, "
            f"loaded_with_blob: {n-2}, made_without: 2, no_entry: 2, damaged: 0, refused: 0, written: 2, "
            "pending_writes: 0, write_failed: 0, no_blob_from_host: 0, not_kept_no_room: 0 }",
            "history replacements replaced=1 refused=0 untranslated=0",
            f"history shader_stores attempts=1 keys=1 blake3={key_digest} entries_blake3={entry_digest}",
        ]
        if smoke:
            lines += [f"history smoke_graphics={k}\t{name}" for k, name in sorted(self.graphics.items())]
        lines += [f"history compute_mapping={self.cs}\t{self.cname}"]
        if smoke:
            lines += [f"history smoke_compute={self.cs}"]
        lines += [
            f"history compute_mapping_blake3={a.mapping({self.cs:self.cname})}",
            f"history mapping_blake3={a.mapping(self.graphics)} compute_blake3={a.b3((self.cs + chr(10)).encode()).hexdigest()}",
        ]
        if smoke:
            lines += ["history smoke complete manifest_entries=0"]
        else:
            parts = [bytes.fromhex(cfg["translation"]), bytes([0, 0, 1, 0]), bytes.fromhex("4"*64), b"title places"]
            for path in (self.system, self.core):
                parts.append(f"{path.name}: {path}".encode() + b"\1" + a.b3(path.read_bytes()).digest())
            labels = ("translation", "postfx", "replacements", "samplers", "d3d12", "core")
            lines += ["history manifest_parts " + " ".join(f"{k}={p.hex()}" for k, p in zip(labels, parts))]
            values = [b"warm-manifest-v2", str(self.cache / "pipelines/blobs").encode(), a.b3(self.exe.read_bytes()).digest(),
                      *parts[:2], bytes(1), *parts[2:], struct.pack("<Q", len(cfg["blob_env"]))]
            values.extend(item.encode() for pair in sorted(cfg["blob_env"].items()) for item in pair)
            self.identity = a.b3(b"".join(struct.pack("<Q", len(x)) + x for x in values)).hexdigest()
            self.file = manifest(self.cache, self.identity, self.graphics)
            lines += [f"history manifest identity={self.identity} blake3={a.file_hash(self.file)}",
                      "history complete manifest_entries=5"]
        self.log.write_text("\n".join(lines) + "\n", encoding="utf-8")

    def post(self, code=0):
        return a.after(*self.args, self.pre, self.log, code)

    def reject(self):
        with self.assertRaises((ValueError, OSError)):
            self.post()

    def test_full_expansion_and_legal_sharing(self):
        self.run_fixture()
        report = self.post()
        self.assertEqual(report["accepted"], 6)
        self.assertEqual(report["distinct_driver_names"], 3)
        self.assertEqual(report["graphics_changed"], 1)
        self.assertTrue(report["launch_eligible"])
        self.assertFalse(report["score"])
        self.assertRaises(ValueError, self.post, 1)

    def test_smoke_coverage_and_no_publication(self):
        self.run_fixture(True)
        self.assertFalse(self.post()["launch_eligible"])
        saved = self.log.read_text()
        self.log.write_text(saved.replace(self.vq, self.vs2))
        self.reject()
        self.log.write_text(saved)
        manifest(self.cache, "d"*64, self.graphics)
        self.reject()

    def test_missing_or_altered_driver(self):
        self.run_fixture()
        for name, data in ((self.old, blob(b"bad")), (self.new, blob(b"new")[:-1]),
                           (self.cname, blob(b"compute")[:-1] + b"x")):
            path = shard(self.cache, name)
            saved = path.read_bytes()
            path.write_bytes(data)
            self.reject()
            path.write_bytes(saved)
        shard(self.cache, self.cname).unlink()
        self.reject()

    def test_hardlink_and_extra_driver_file(self):
        self.run_fixture()
        other = write(shard(self.cache, "d"*32), blob(b"unused"))
        self.reject()
        other.unlink()
        old = shard(self.cache, self.old)
        old.unlink()
        os.link(shard(self.seed, self.old), old)
        self.reject()

    def test_extra_shader_with_wrong_key(self):
        self.run_fixture()
        write(shard(self.cache, "2"*64), shader("1"*64))
        self.reject()

    def test_successful_shader_receipt_binds_all_new_keys_and_bytes(self):
        self.run_fixture()
        path = shard(self.cache, "1"*64)
        saved = path.read_bytes()
        path.unlink()
        self.reject()
        other = write(shard(self.cache, "2"*64), shader("2"*64))
        self.reject()
        other.unlink()
        # A second valid VSH5 entry with the same key and a different stage.
        body = saved[:4] + struct.pack("<I", 4) + saved[8:-32]
        path.write_bytes(body + a.b3(bytes.fromhex("1"*64) + body).digest())
        self.reject()
        path.write_bytes(saved)
        # Identical concurrent stores can exceed the number of publications.
        self.log.write_text(self.log.read_text().replace("shader_misses: 1", "shader_misses: 2")
                            .replace("attempts=1", "attempts=2"))
        self.assertTrue(self.post()["launch_eligible"])

    def test_valid_manifest_resealed_with_wrong_mapping(self):
        self.run_fixture()
        saved = self.file.read_bytes()
        for modified in ({**self.graphics, self.vs: self.old, self.ms: self.new},
                         {k: x for k, x in self.graphics.items() if k != self.vq},
                         {**self.graphics, self.cs: self.cname}):
            with self.subTest(size=len(modified)):
                manifest(self.cache, self.identity, modified)
                self.log.write_text(self.log.read_text().replace(a.b3(saved).hexdigest(), a.file_hash(self.file)))
                self.reject()
                self.log.write_text(self.log.read_text().replace(a.file_hash(self.file), a.b3(saved).hexdigest()))

    def test_telemetry_is_complete_and_bound(self):
        self.run_fixture()
        saved = self.log.read_text()
        for old, new in (("mesh_quad=1", "mesh_quad=0"), ("run_own=0", "run_own=1"),
                         ("damaged: 0", "damaged: 1"), ("unsent=0", "unsent=1"),
                         ("postfx=00000100", "postfx=00000000"), ("core=", "core=00"),
                         ("RTX 5070 Ti", "RTX 5070"), ("shader_stores", "absent"), ("complete ", ""),
                         ("manifest_parts", "manifest_parts extra"), ("mapping_blake3=", "mapping_blake3=0"),
                         (self.cname, self.old), ("compute_mapping=", "missing=")):
            with self.subTest(change=old):
                self.log.write_text(saved.replace(old, new))
                self.reject()
        self.log.write_text(saved + saved)
        self.reject()

    def test_cache_or_inputs_changed(self):
        self.run_fixture()
        for path in (self.file, self.catalog, self.settings, self.pack / "one", self.core, self.system, self.exe,
                     self.cache / "pipelines/created-pipelines.bin", self.seed / "pipelines/quad-pipelines.txt"):
            with self.subTest(path=path):
                saved = path.read_bytes()
                path.write_bytes(saved + b"x")
                self.reject()
                path.write_bytes(saved)
        self.env["LARP_TABLE_FORWARD"] = "1"
        self.reject()

    def test_strict_freshness_and_options(self):
        for key in ("LARP_INPUT_SCRIPT", "LARP_SKIP_PIPELINES", "VKD3D_CONFIG"):
            with patch.dict(self.env, {key:"1"}):
                self.assertRaises(ValueError, a.before, *self.args)
        self.assertRaises(ValueError, a.before, *self.args[:-1], self.argv + ["--limit", "33"])
        self.assertRaises(ValueError, a.before, *self.args[:-1], self.argv + ["--jobs", "3"])
        manifest(self.cache, "c"*64, dict.fromkeys(self.keys, self.old))
        self.assertRaises(ValueError, a.before, *self.args)


if __name__ == "__main__":
    unittest.main()
