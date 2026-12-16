"""Synthetic receipts only. No title, command, device, build or lab prerequisites."""
from copy import deepcopy
from datetime import timedelta
from importlib.util import find_spec
import json
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0,str(HERE))
sys.path.insert(0,str(HERE.parent))
import test_translation_variants as fixtures
import translation_historical as h
import translation_variants as v


HASH = fixtures.HASH
write = fixtures.write


def plan(order="ABBA"):
    return dict(schema=1,script=next(iter(h.ROUTES)),gpu_utc_offset_minutes=0,
                builds={a:rf"C:\lab\{a}" for a in "AB"},caches={a:rf"C:\lab\cache-{a}" for a in "AB"},
                switches=deepcopy(h.SWITCHES),scheduled=[dict(run=f"score{i}",arm=a) for i,a in enumerate(order)])


def build(arm):
    return dict(revision=h.REVISIONS[arm],build="lab-"+arm,stage_sha256=v.fingerprint("stage-"+arm),
                exe_sha256=v.fingerprint("exe-"+arm),build_receipt=v.fingerprint("receipt-"+arm),
                assets=HASH,toolchain=dict(fake=HASH),completed="2025-12-01T12:00:00Z")


def rows(path,items):
    path.write_text("\n".join(map(json.dumps,items)))


def refresh(root):
    p = root/"variant-after.json"
    write(p,dict(v.load(p),evidence=h.evidence(root)))


def prepare(root,arm,number,kind,profile):
    fixtures.make_run(root,arm,number)
    meta = v.load(root/"run.json")
    b = build(arm)
    env = meta["env"]
    stage = profile["builds"][arm]+r"\stage"
    meta["command"][0] = stage+r"\puffin.exe"
    env.update({"LARP_"+k:stage+"\\"+p for k,p in v.ASSETS.items()})
    env.update(profile["switches"][arm],LARP_CACHE_DIR=profile["caches"][arm],LARP_MEM_LOG="1")
    meta.update(arm=arm,kind=kind,primary=h.focus.PRIMARY,gpu_utc_offset_minutes=0,
                tools={r"C:\lab\runner.py":HASH},**{k:b[k] for k in
                ("revision","build","exe_sha256","build_receipt","stage_sha256")})
    write(root/"run.json",meta)
    (root/"data").mkdir()
    (root/"sampler.txt").touch()
    samples = [json.loads(s) for s in (root/"monitor.jsonl").read_text().splitlines()]
    early = [[(v.stamp(samples[0][0])-timedelta(seconds=i)).isoformat(),samples[0][1]] for i in (3,2,1)]
    rows(root/"monitor.jsonl",early+samples)
    write(root/"focus.json",dict(hwnd=7,appeared=21,active=21,confirmed=22,observations=2))
    guard = root/"guard.jsonl"
    rows(guard,[json.loads(s)[:-1]+[v.fingerprint(profile)] for s in guard.read_text().splitlines()])
    device = root/"gpu.csv"
    device.write_text(device.read_text().replace("NVIDIA test","NVIDIA GeForce RTX 5070 Ti"))
    log = root/"launcher.log"
    text = log.read_text()
    when = text.split()[0]
    text = text.replace("BUILD-ID:fixture;",f"BUILD-ID:{b['build']};")
    text = text.replace(rf"C:\lab\{arm}\cache",env["LARP_CACHE_DIR"])
    text = text.replace('name="NVIDIA test"',h.HOST_ID).replace("output=2560x1440","output=2560x1440 perf_quality=2")
    text = text.replace("usable=3 with_structure_views=0 with_interface=0",
                        f'folder={env["LARP_SHADER_REPLACE"]} usable=95 with_structure_views=64 with_interface=6')
    all_settings = ("frame_rate=60, upscaler=dlss, upscaler_mode=quality, ray_reconstruction=on, "
                    "frame_generation=2x, frame_generator=dlss, reflex=boost, texture_detail=full, "
                    "depth_of_field=off, first_person=off, heat_haze=on, draw_scale=125%, crowd_density=100%, "
                    "traffic_density=100%, motion_blur=off; fixed by the environment: resolution=2560x1440 "
                    "(LARP_RESOLUTION), frame_generation=off (LARP_FRAME_GENERATION)")
    content = [s.split("options set:")[0]+"options set: "+all_settings if "options set:" in s else s
               for s in text.splitlines()]
    for option in ["static samplers: made first, in a fixed order (NVIDIA) samplers=27",
                   "swap chain: presenting to a window width=2560 height=1440 vsync=false sync_interval=0",
                   "display mode: borderless fullscreen queued","frame generation off at the start",
                   'DLSS: feature made render=1712x960 output=2560x1440 perf_quality=2 preset="M" ray_reconstruction=false',
                   'DLSS: feature made render=1712x960 output=2560x1440 perf_quality=2 preset="F" ray_reconstruction=true']:
        content.append(f"{when} {option}")
    if arm=="B":
        content.extend((f"{when} frame program selection mask=15",
                        f"{when} streamed textures high water heaps active=true block=134217728"))
    text = "\n".join(content)
    if kind=="warm":
        text = text.replace('loaded, entries=1 file="current"','no entries file="none"')
        text = text.replace("shader_misses=0","shader_misses=12").replace("manifest_skipped=1","manifest_skipped=0")
    log.write_text(text)
    for phase in ("before","after"):
        path = root/f"variant-{phase}.json"
        record = v.load(path)
        state = record["state"]
        state["auxiliary"] = v.fingerprint({"images/loader": "immutable"})
        for k in ("blobs","shaders"):
            state[k]["content"] = v.fingerprint(k+arm)
        record.update(run=v.digest(root/"run.json"),plan=v.fingerprint(profile),cache=env["LARP_CACHE_DIR"],
                      release=b,expected_manifest=state["manifest"]["identity"],evidence=None)
        if phase=="before" and kind=="warm":
            state["manifest"] = None
            (root/"variant-before.bin").write_bytes(b"")
        write(path,record)
    refresh(root)


class Plan(unittest.TestCase):
    def test_explicit_profiles_and_complete_orders(self):
        for order in ("ABBA","BAAB","ABBABAAB"):
            h.validate_plan(plan(order))
        for order in ("","ABAB","AB","BAAA"):
            with self.assertRaises(ValueError):
                h.validate_plan(plan(order))
        for flag in ("LARP_MESH_BATCH","LARP_WATER_ELIGIBILITY","LARP_SUBMIT_TIMINGS",
                     "LARP_MESH_BATCH_CENSUS","LARP_ROOT_PACKET_CAPTURE","LARP_CARD_TIMES"):
            p = plan()
            p["switches"]["B"][flag] = "1"
            with self.assertRaises(ValueError):
                h.validate_plan(p)
        for key in ("LARP_INDEXED_SRVS","LARP_FRAME_PROGRAM","LARP_MESH_PREDICATE"):
            p = plan()
            del p["switches"]["B"][key]
            with self.assertRaises(ValueError):
                h.validate_plan(p)
        for invalid in (r"C:\lab\cache-A",r"C:\lab\cache-A\nested",r"C:\lab\A\stage",r"..\user"):
            p = plan()
            p["caches"]["B"] = invalid
            with self.assertRaises(ValueError):
                h.validate_plan(p)

    def test_different_executables_matching_assets_and_toolchain(self):
        with patch.object(h,"release",side_effect=[build("A"),build("B")]):
            self.assertEqual(h.releases(plan())["B"]["build"],"lab-B")
        for k,w in (("assets","changed"),("toolchain",{}),("exe_sha256",build("A")["exe_sha256"])):
            with patch.object(h,"release",side_effect=[build("A"),dict(build("B"),**{k:w})]):
                with self.assertRaises(ValueError):
                    h.releases(plan())

    def test_cpp_or_rust_source_bytes_cannot_change_after_archiving(self):
        with tempfile.TemporaryDirectory() as work:
            release = Path(work).resolve()
            source = release/"src"
            source.mkdir()
            file = source/"source.rs"
            file.write_bytes(b"frozen\r\n")
            with tarfile.open(release/"source.tar","w:") as tar:
                tar.add(file,arcname=file.name)
            generated = source/"target/shader-replace"
            generated.mkdir(parents=True)
            shader = generated/"fixture.dxil"
            shader.write_bytes(b"build")
            products = v.fingerprint({"shader-replace/fixture.dxil":v.digest(shader)})
            with patch.multiple(h,ARCHIVES={"B":v.digest(release/"source.tar")},GENERATED={"B":products}):
                h.source_tree(release,"B")
                shader.write_bytes(b"other")
                with self.assertRaises(ValueError):
                    h.source_tree(release,"B")
                shader.write_bytes(b"build")
                file.write_bytes(b"frozen\n")
                with self.assertRaises(ValueError):
                    h.source_tree(release,"B")
                file.write_bytes(b"frozen\r\n")
                (source/"generated.rs").touch()
                with self.assertRaises(ValueError):
                    h.source_tree(release,"B")

    @unittest.skipUnless(find_spec("blake3"),"VICMAN02 needs blake3")
    def test_cold_then_warm_and_same_size_mutation(self):
        with tempfile.TemporaryDirectory() as work:
            cache = Path(work).resolve()
            blobs = cache/"pipelines/blobs"
            (cache/"dstorage").mkdir()
            (cache/"shaders/aa").mkdir(parents=True)
            (blobs/"42").mkdir(parents=True)
            for name in h.HISTORY:
                (cache/("pipelines" if name in v.HISTORY else "dstorage")/name).write_bytes(name.encode())
            empty,raw = h.cache_state(cache,True)
            self.assertFalse(raw or empty["manifest"])
            with self.assertRaises(ValueError):
                h.cache_state(cache)
            shader = cache/"shaders/aa"/("a"*62)
            shader.write_bytes(b"A"*64)
            driver = blobs/"42"/("42"*15)
            driver.write_bytes(b"B"*64)
            name = blobs/("warm-manifest-v2-"+"41"*32+".bin")
            raw = fixtures.manifest(b"A",[(b"K",b"B")])
            name.write_bytes(raw)
            state,actual = h.cache_state(cache)
            self.assertEqual(actual,raw)
            plain,_ = v.cache_state(cache)
            for k in ("blobs","shaders"):
                self.assertEqual({p:state[k][p] for p in plain[k]},plain[k])
            driver.write_bytes(b"C"*64)
            before = state["blobs"]
            (cache/"images").mkdir()
            asset = cache/"images"/"example.dll"
            asset.write_bytes(b"original")
            with_image = h.cache_state(cache)[0]
            self.assertNotEqual(state["auxiliary"], with_image["auxiliary"])
            asset.write_bytes(b"modified")
            altered = h.cache_state(cache)[0]
            self.assertNotEqual(with_image["auxiliary"], altered["auxiliary"])
            self.assertEqual(with_image["blobs"], altered["blobs"])
            after = h.cache_state(cache)[0]["blobs"]
            self.assertEqual(before["sha256"],after["sha256"])
            self.assertNotEqual(before["content"],after["content"])
            stray = blobs/"unexpected"
            stray.write_bytes(b"X"*40)
            with self.assertRaises(ValueError):
                h.cache_state(cache)
            stray.unlink()
            driver.unlink()
            with self.assertRaises(ValueError):
                h.cache_state(cache)


@unittest.skipUnless(find_spec("blake3"),"VICMAN02 needs blake3")
class Campaign(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        loc = Path(tmp.name).resolve()
        self.plan = plan()
        self.builds = {a:build(a) for a in "AB"}
        self.warm = [loc/f"warm{arm}" for arm in "AB"]
        self.scores = [loc/j["run"] for j in self.plan["scheduled"]]
        for i,(path,arm) in enumerate(zip(self.warm+self.scores,"ABABBA")):
            prepare(path,arm,i,"warm" if i<2 else "score",self.plan)
        first = self.warm[0]
        override = patch.multiple(h,TITLE=HASH,BINDINGS=v.digest(first/"bindings.ini"),
                                  DATA=v.fingerprint(v.load(first/"run.json")["data"]))
        override.start()
        self.addCleanup(override.stop)
        release = patch.object(h,"releases",return_value=self.builds)
        release.start()
        self.addCleanup(release.stop)
        self.seal = loc/"seal.json"
        write(self.seal,h.train(self.plan,self.warm))
        self.pin = v.digest(self.seal)

    def compare(self):
        return h.compare(self.plan,self.seal,self.pin,self.scores)

    def test_complete_unscored_training_then_full_counterbalance(self):
        result = self.compare()
        seal = v.load(self.seal)
        self.assertFalse(seal["score"] or result["native_parity"])
        self.assertNotIn("metrics",seal["warms"][0])
        self.assertEqual([r["arm"] for r in result["runs"]],list("ABBA"))
        self.assertEqual(result["changed_graphics_mappings"],1)
        for key in ("hold1_fps","hold2_fps","fps","p50_ms","p95_ms","p99_ms"):
            self.assertEqual(result["effects"][key]["delta"],[0,0])
        for bad in (self.scores[:2],self.scores[::-1],self.scores[1:]+self.scores[:1]):
            with self.assertRaises(ValueError):
                h.compare(self.plan,self.seal,self.pin,bad)
        with self.assertRaises(ValueError):
            h.audit(self.warm[0],self.plan,self.builds,"score")

    def test_untrusted_seal_and_posthoc_edits(self):
        with self.assertRaises(ValueError):
            h.compare(self.plan,self.seal,"0"*64,self.scores)
        original = self.seal.read_bytes()
        data = v.load(self.seal)
        data["B"]["shaders"]["count"] += 1
        write(self.seal,data)
        with self.assertRaises(ValueError):
            h.compare(self.plan,self.seal,v.digest(self.seal),self.scores)
        self.seal.write_bytes(original)
        (self.warm[1]/"launcher.log").write_text("missing")
        with self.assertRaises(ValueError):
            self.compare()

    def test_changed_cache_epoch_and_same_size_payload(self):
        root = self.scores[1]
        before,after = root/"variant-before.json",root/"variant-after.json"
        old = [p.read_bytes() for p in (before,after)]
        for field in ("history","shaders","blobs","manifest"):
            for p in (before,after):
                rec = v.load(p)
                if field=="history":
                    rec["state"][field]["created-pipelines.bin"] = "f"*64
                elif field=="manifest":
                    rec["expected_manifest"] = "5"*64
                else:
                    rec["state"][field]["content"] = "2"*64
                write(p,rec)
            refresh(root)
            with self.subTest(field=field),self.assertRaises(ValueError):
                self.compare()
            for p,data in zip((before,after),old):
                p.write_bytes(data)

    def test_reject_ambiguous_environment_metadata_and_wrong_release(self):
        root = self.scores[0]
        path = root/"run.json"
        old = path.read_bytes()
        for field,value in (("kind","warm"),("revision",h.REVISIONS["B"]),("arm","B"),
                            ("exe_sha256","2"*64),("build","foreign"),("primary",[0,0,2560,1440])):
            with self.subTest(field=field),self.assertRaises(ValueError):
                h.identify(root,dict(v.load(path),**{field:value}),self.plan,build("A"))
        for name in ("LARP_MESH_BATCH","LARP_RECORD_ADDRESS","LARP_SUBMIT_TIMINGS","RUST_LOG"):
            meta = json.loads(old)
            meta["env"][name]="1"
            with self.subTest(name=name),self.assertRaises(ValueError):
                h.identify(root,meta,self.plan,build("A"))
        (root/"gpm.csv").touch()
        with self.assertRaises(ValueError):
            self.compare()

    def test_bad_focus_or_missing_observation(self):
        root = self.scores[1]
        focus = root/"focus.json"
        old = focus.read_bytes()
        write(focus,dict(v.load(focus),confirmed=45))
        refresh(root)
        with self.assertRaises(ValueError):
            h.audit(root,self.plan,self.builds,"score")
        focus.write_bytes(old)
        guard = root/"guard.jsonl"
        guard.write_text(guard.read_text().replace(v.fingerprint(self.plan),"0"*64))
        refresh(root)
        with self.assertRaises(ValueError):
            h.audit(root,self.plan,self.builds,"score")

    def test_loss_cold_fallback_or_probe_cannot_be_scored(self):
        root = self.scores[1]
        path = root/"launcher.log"
        old = path.read_text()
        for original,mutant in (("selection mask=15","selection mask=14"),("frame program selection","ignored"),
                                ("shader_misses=0","shader_misses=1"),("manifest_skipped=1","manifest_skipped=0"),
                                ("order_violations=0","order_violations=1"),("indirect=0","indirect=1"),
                                ("frame_generation=off","frame_generation=on"),("movements=2","movements=4"),
                                ("frame 700,","frame 701,"),("Ray Reconstruction","other"),
                                ("draw_scale=125%","draw_scale=100%"),("lab-B","lab-A"),
                                ("active=true block=134217728","active=false block=134217728")):
            self.assertIn(original,old)
            path.write_text(old.replace(original,mutant,1))
            refresh(root)
            with self.subTest(key=original),self.assertRaises(ValueError):
                h.audit(root,self.plan,self.builds,"score")


if __name__=="__main__":
    unittest.main()
