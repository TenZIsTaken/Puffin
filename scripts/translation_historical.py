"""Two-build Windows regression study. No gameplay or native parity verdict.

Use before PLAN RUN under the actual sanitized child environment after
run.json and the fresh inputs exist, then after PLAN RUN after clean exit.
These commands exclusively create variant-{before,after}.{json,bin} in RUN.
The runner supplies focus.json, guard.jsonl and ordinary score artifacts.
Training and scoring use identical flags. Training alone may start cold.

train PLAN WARM_A WARM_B prints an unscored seal. Pin the saved JSON file
outside the trial directories. Before each score restore the arm's trained
compiler cache at its original path with the six common *starting* histories.
compare PLAN SEAL RUN... --seal-sha256 HEX rechecks the training evidence,
release sources and every predeclared process. All clocks are UTC except
the NVIDIA CSV, whose fixed offset in minutes is part of the plan.
"""
import argparse
import csv
from datetime import datetime, timezone
from hashlib import sha256
import json
import math
import os
from pathlib import Path
import platform
import re
from statistics import median
import sys
import tarfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native.historical_control import generate as control
import translation_cache_snapshot as archive
import translation_focus as focus
import translation_history_audit as history
import translation_telemetry as telemetry
import translation_variants as v
from translation_programs import verify_programs
from translation_variants import digest, fingerprint, load, require, stamp


COMPILER = {
    **{"LARP_"+k:"1" for k in ("MESH_FINAL_INDICES","MESH_SCHEDULE","MESH_EARLY_COUNTS",
                               "DENSE_USER_DATA","BOUNDED_STRIDE_LOADS","PACKED_RECORDS",
                               "TABLE_FORWARD","WAVE_SELECTOR","RECORD_ADDRESS",
                               "MESH_PREDICATE","CUBE_DIRECTION")},
    "LARP_INDEXED_SRVS":"adaptive", "LARP_SCALAR_SELECTOR":"routes",
}
HOST = {
    **{"LARP_"+k:"1" for k in ("UPLOAD_RESERVE_PACK","TEXTURE_READS","STAGING_COPY_FENCE",
                               "IDLE_READ_TRIM","FRAME_PROGRAM","HEAP_PACKED","STAGING_REGIONS",
                               "STREAM_CLOSE","PROMOTED_PROGRAM")},
    "LARP_STREAM_UNIFIED":"high_water",
}
SWITCHES = {"A":{}, "B":{**COMPILER, **HOST}}
REVISIONS = {"A":control.BASE,"B":control.COMPARISON}
ARCHIVES = {
    "A":"75171d20dfe3680d5a9eef6516d08f15e1b6d6533b624e237608b1fe87d3d6b3",
    "B":"d9dc04dfb4d8e73f185aaef2168db73034e62d8e447875d3fdafc7a79dbf01de",
}
METER = "8ee601477575060c48a8aa66a2d385399143a8d5f5dfdac7bf06d1c5b1472526"
A_SOURCE = "869c4ce24e629fdf4840d2f4e9d12a173f7037ac32a1b6d2235136ac0448ad40"
A_BUILD = "663e55528875402ddd3fcc738ccd7d2e025707a9cef8fbd87aef05ac8fc53c78"
A_STAGE = "97cd2a62c8090e5163323218a844919708ce525eb551a4e3ff5a6e55943da059"
A_EXE = "df62b7c5276f4c443d5402b896156608f81e05917ae52568c1836bd76bc0d68d"
B_BUILD = "9665528b3b2a8eb95c0300d866053cc10dadd5516bf4e87287830e8cf23759cb"
B_STAGE = "b628937029f08a402042a1e92a6764bc56e53e08a9baf4741639d58a33a95f57"
B_EXE = "a1cbe20aa6befb1bba39f307c7d0ffc161cb59f99b8d0bacad71e3656e57c3c2"
# apps/larp/build.rs writes its generated replacement pack to src/target.
# Pin every file separately from both Git trees and from the actual runtime
# pack in stage/shader-replace, which has to be byte-identical between arms.
GENERATED = {
    "A":"6e9676057c1e7430959bbbd6b04f9226b1bcef31605e7d4d8af3a97ff35c71fb",
    "B":"be64abbd265dd1dac4b930dfd24f1d7980154d8d1bea2acf9e300698b44a3509",
}
ROUTES = {
    "64160869f70b89302d8826106d81913c97bd5aede116d8cd7383c282528cf201":"waterfront",
    "49bed51e8caf19e0c7107f82eb550766b67cc1ebacd4d69bbe98996ac58afc50":"boardwalk",
    "f92ae34ab9f4b7e5b5a98bddecb894ecea75d495806a3f2106628f8d9b6d8793":"walk",
}
TITLE = "e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993"
BINDINGS = "15a86529415e83f4c4863e774402379be923eeb4a6e3b5e4b4661fc1d9c3fe25"
DATA = "6711733aefa0e5feb3baa51e81c993c32b0b66a1b0a46935eaa09addaa6f6285"
HISTORY = v.HISTORY + v.STORAGE
BUILD_FIELDS = ("toolchain","linker","dxc","flags","features","lto","codegen","target")
HOST_ID = 'name="NVIDIA GeForce RTX 5070 Ti" vendor=0x10de device=0x2c05'
NAME = re.compile("[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}")


def validate_plan(plan):
    require(set(plan)=={"schema","builds","caches","switches","gpu_utc_offset_minutes","script","scheduled"}
            and type(plan["schema"]) is int and plan["schema"]==1 and plan["switches"]==SWITCHES
            and type(plan["gpu_utc_offset_minutes"]) is int
            and -1440 < plan["gpu_utc_offset_minutes"] < 1440 and plan["script"] in ROUTES,
            "unknown historical experiment, route or options")
    v.validate_plan({"A":{},"B":COMPILER})
    require(all(set(plan[k])=={"A","B"} for k in ("builds","caches")), "expected two releases and caches")
    paths = [v.windows(plan["builds"][a])/part for a in "AB" for part in ("stage","src","target")]
    paths.extend(v.windows(plan["caches"][a]) for a in "AB")
    for i,p in enumerate(paths):
        require(not p.drive.startswith("\\\\") and len(p.parts)>1 and all(
            p!=q and p not in q.parents and q not in p.parents for q in paths[:i]), "overlapping or remote paths")
    jobs = plan["scheduled"]
    require(type(jobs) is list and all(set(j)=={"arm","run"} and NAME.fullmatch(j["run"])
            and j["arm"] in ("A","B") for j in jobs)
            and len({j["run"].casefold() for j in jobs})==len(jobs), "invalid planned processes")
    v.check_order([j["arm"] for j in jobs])
    return plan


def source_tree(folder,arm):
    """Compare all bytes with the frozen archive, preserving its actual line endings."""
    source = folder/"source.tar"
    require(history.plain(source)>0 and digest(source)==ARCHIVES[arm], "unrecognized source archive")
    expected = {}
    with tarfile.open(source,"r:") as tar:
        for item in tar:
            if item.isdir():
                continue
            require(item.isfile() and item.name not in expected,"unexpected archive entry")
            with tar.extractfile(item) as f:
                expected[item.name] = sha256(f.read()).hexdigest()
    if arm=="A":
        for name in ("metering.json","metering.diff","original-files.json","instrumented-files.json"):
            history.plain(folder/name)
        proof = load(folder/"metering.json")
        require(digest(folder/"metering.json")==METER and proof["base"]==control.BASE
                and proof["tree"]==control.BASE_TREE and proof["comparison"]==control.COMPARISON
                and proof["inserted"]==96 and proof["removed"]==0 and set(proof["files"])==set(control.FILES)
                and proof["archive_sha256"]==ARCHIVES["A"] and proof["total_files"]==len(expected)
                and proof["patch_sha256"]==digest(folder/"metering.diff")==control.PATCH_SHA256
                and proof["original_files_sha256"]==digest(folder/"original-files.json")
                and proof["instrumented_files_sha256"]==digest(folder/"instrumented-files.json")
                and expected==load(folder/"original-files.json"), "incomplete historical patch evidence")
        for file,(_,_,original,patched) in control.FILES.items():
            row = proof["files"][file]
            require(expected[file]==original==row["base_sha256"] and patched==row["patched_sha256"],
                    "metering source mismatch")
            expected[file] = patched
        require(load(folder/"instrumented-files.json")==expected,"non-metering historical edit")
    history.root(folder/"src")
    current = history.inventory(folder/"src")
    products = {k.removeprefix("target/"):current.pop(k) for k in list(current) if k.startswith("target/")}
    require(fingerprint(products)==GENERATED[arm],"unexpected replacement build products")
    require(current==expected,"source differs from the sealed tree")
    return fingerprint(expected)


def release(folder,arm):
    history.root(folder)
    history.root(folder/"stage")
    for name in ("build.json","source.json"):
        history.plain(folder/name)
    b = load(folder/"build.json")
    original = {k:value for k,value in b.items() if k not in ("files","exe","completed")}
    require(load(folder/"source.json")==original and b["revision"]==REVISIONS[arm]
            and b["archive"].lower()==ARCHIVES[arm] and stamp(b["started"])<stamp(b["completed"])
            and b["flags"]=="-C target-cpu=x86-64-v3" and b["features"]=="replay" and b["lto"]=="fat"
            and type(b["codegen"]) is int and b["codegen"]==1 and b["target"]=="x86_64-pc-windows-msvc",
            "unexpected release configuration or revision")
    files = v.unique([(r["path"], r["sha256"].lower()) for r in b["files"]])
    stage = {k.replace("/","\\"):val for k,val in history.inventory(folder/"stage").items()}
    require(files==stage and len({k.casefold() for k in stage})==len(stage)
            and stage["puffin.exe"]==b["exe"].lower(), "stage does not match release")
    exe = (folder/"stage/puffin.exe").read_bytes()
    require(("PUFFIN-BUILD-ID:"+b["build"]+";").encode("ascii") in exe, "missing executable build marker")
    receipt = digest(folder/"build.json")
    if arm=="A":
        require(receipt==A_BUILD and fingerprint(files)==A_STAGE and b["exe"].lower()==A_EXE
                and digest(folder/"source.json")==A_SOURCE and b["metering_sha256"].lower()==METER
                and b["build"].startswith(control.BASE[:12]+"-meter-"),
                "wrong metered release")
    else:
        require(receipt==B_BUILD and fingerprint(files)==B_STAGE and b["exe"].lower()==B_EXE, "wrong render07")
    return dict(build=b["build"],revision=b["revision"],build_receipt=receipt,exe_sha256=files["puffin.exe"],
                source_sha256=source_tree(folder,arm),generated_sha256=GENERATED[arm],stage_sha256=fingerprint(files),
                assets=fingerprint({k:h for k,h in files.items() if k!="puffin.exe"}),
                toolchain={k:b[k] for k in BUILD_FIELDS},completed=b["completed"])


def releases(plan):
    both = {a:release(Path(plan["builds"][a]),a) for a in "AB"}
    a,b = both.values()
    require(a["exe_sha256"]!=b["exe_sha256"] and a["build"]!=b["build"]
            and a["toolchain"]==b["toolchain"] and a["assets"]==b["assets"],
            "changed toolchain, duplicate executable or different runtime assets")
    return both


def identify(root,meta,plan,build):
    arm,kind = meta["arm"],meta["kind"]
    require(arm in ("A","B") and kind in ("warm","score") and NAME.fullmatch(root.name),
            "unexpected run or arm")
    scheduled = {j["run"].casefold():j for j in plan["scheduled"]}
    expected = scheduled.get(root.name.casefold())
    require(expected==({"arm":arm,"run":root.name} if kind=="score" else None), "unexpected process")
    env = meta["env"]
    paths = {"LARP_"+k for k in (*v.ASSETS,*v.LOCAL,"GAME_DIR","CACHE_DIR")}
    fixed = {"LARP_"+k:x for k,x in v.PROFILE.items()}
    require({k:x for k,x in env.items() if k not in paths}==
            {**fixed,"LARP_MEM_LOG":"1",**plan["switches"][arm]}, "probe, unknown flag or changed profile")
    stage = v.windows(v.runner_identity(root,meta))
    require(stage==v.windows(plan["builds"][arm])/"stage"
            and env["LARP_CACHE_DIR"]==plan["caches"][arm] and meta["primary"]==focus.PRIMARY
            and meta["gpu_utc_offset_minutes"]==plan["gpu_utc_offset_minutes"]
            and all(meta[k]==build[k] for k in ("build","revision","build_receipt","exe_sha256","stage_sha256"))
            and stamp(meta["utc"]) > stamp(build["completed"]), "launch does not match release or cache")
    require(meta["title"]==TITLE and fingerprint(meta["data"])==DATA
            and meta["script"]==plan["script"]==digest(root/"input.txt")
            and digest(root/"bindings.ini")==BINDINGS and v.inventory(meta["tools"])
            and all(v.windows(k) for k in meta["tools"]), "wrong route, title, input or runner")
    return arm


def expected_manifest(exe,cache,active):
    """Reconstruct the device-specific manifest key from the staged release."""
    stage = exe.parent
    history.root(stage.parent/"src")
    cfg = history.source_settings(stage,active)
    modules = history.modules(stage,os.environ)
    pins = [history.file_hash(p) for p in modules]
    cfg.update(exe=history.file_hash(exe),module_hashes=pins)
    raw = [bytes.fromhex(cfg["translation"]),b"\0\0\1\0",
           bytes.fromhex(history.PINS["replacements"]),b"title places"]
    # GetModuleFileName on the pinned native machine returns an uppercase
    # system directory and preserves the stage spelling for D3D12Core.
    for i,(p,h) in enumerate(zip(modules,pins)):
        path = (p.parent if i else Path(str(p.parent).upper())) / p.name
        raw.append(f"{p.name}: {path}".encode()+b"\1"+bytes.fromhex(h))
    return history.verify_identity({"config":cfg},os.environ,exe,cache,raw)


def cache_state(cache,allow_empty=False):
    """Outside execution only. Include payload hashes, not just keys and sizes."""
    inventory = archive.scan(cache)
    files = archive.transfer(cache,inventory)["files"]
    require(archive.scan(cache)==inventory,"cache changed during inspection")
    ledger = {}
    for path in [*("pipelines/"+x for x in v.HISTORY),*("dstorage/"+x for x in v.STORAGE)]:
        size,h = files.pop(path)
        require(size>0,f"empty common history {path}")
        ledger[path.split("/")[-1]] = h
    prefix = "pipelines/blobs/"
    names = [n for n in files if n.startswith(prefix+"warm-manifest-v2-")]
    require(len(names)==1 or (allow_empty and not names), "missing or ambiguous manifest")
    raw, info, entries = b"",None,{}
    if names:
        raw = (cache/names[0]).read_bytes()
        info,entries = v.manifest(raw)
        require(names[0]==prefix+"warm-manifest-v2-"+info["identity"]+".bin"
                and files.pop(names[0])==[len(raw),info["sha256"]], "manifest moved or changed")
    state = dict(history=ledger,manifest=info)
    for kind,where,width in (("blobs",prefix,32),("shaders","shaders/",64)):
        tree = {n[len(where):]:record for n,record in files.items() if n.startswith(where)}
        sizes = {}
        for item,(size,h) in tree.items():
            shard,_,key = item.partition("/")
            require(re.fullmatch("[a-f0-9]{2}",shard) and re.fullmatch("[a-f0-9]+",key)
                    and len(key)==width-2 and size>32, "invalid cache shard")
            sizes[shard+key] = size
        require(sizes or allow_empty, "empty compiler cache")
        if kind=="blobs":
            require(all(blob.hex() in sizes for blob in entries.values()), "missing referenced driver blob")
        state[kind] = dict(count=len(sizes),sha256=fingerprint(sizes),content=fingerprint(tree))
    # The loader can execute cached title images. Their bytes must stay
    # identical across arms, even if the driver and shader catalogs match.
    state["auxiliary"] = fingerprint({n: row for n,row in files.items()
                                      if not n.startswith((prefix, "shaders/"))})
    return state,raw


def evidence(root):
    """Bind the retained measurements, operator observations and pre-launch receipts."""
    names = {p.name for p in root.iterdir()}-{"variant-after.json","variant-after.bin"}
    wanted = (v.SCORE_FILES | {"focus.json"})-{"variant-after.json","variant-after.bin"}
    extra = names-wanted
    require(wanted<=names and len(extra)==1 and re.fullmatch(r"memory-[\d-]+\.csv",next(iter(extra))),
            "incomplete evidence, invalidation or unexpected observer")
    files = {}
    for name in names-{"data"}:
        path = root/name
        history.plain(path)
        files[name] = digest(path)
    history.root(root/"data")
    files["data"] = fingerprint(history.inventory(root/"data"))
    return fingerprint(files)


def snapshot(root,plan,phase):
    validate_plan(plan)
    history.root(root)
    before = phase=="before"
    require(phase in ("before","after") and before==(not (root/"pid").exists())==
            (not (root/"exit.json").exists()), "process not bracketed")
    require(not (root/"INVALID.txt").exists(), "invalid run")
    meta = load(root/"run.json")
    build = release(Path(plan["builds"][meta["arm"]]),meta["arm"])
    arm = identify(root,meta,plan,build)
    reserved = ("LARP_","RUST_LOG","VKD3D_","PUFFIN_")
    active = {k:x for k,x in os.environ.items() if k.upper().startswith(reserved)}
    require(active==meta["env"] and Path(active["LARP_INPUT_SCRIPT"])==root/"input.txt"
            and os.environ.get("NO_COLOR")=="1","wrong child environment or run location")
    exe = Path(meta["command"][0])
    cache = Path(active["LARP_CACHE_DIR"])
    require(digest(Path(meta["command"][2]))==meta["title"] and
            all(digest(Path(p))==h for p,h in meta["tools"].items()), "title or launcher changed")
    def inventory(directory):
        history.root(directory)
        return {n.replace("/","\\"):h for n,h in history.inventory(directory).items()}
    require(meta["runtime"]=={n:inventory(exe.parent/n) for n in ("dlss","streamline","D3D12")}
            and meta["shaders"]==inventory(exe.parent/"shader-replace"),"asset inventory mismatch")
    if before:
        require(meta["data"]==inventory(root/"data"), "fresh input data mismatch")
    else:
        history.plain(root/"variant-before.json")
        history.plain(root/"variant-before.bin")
        require(load(root/"exit.json")=={"status":0,"marks":6}, "failed or incomplete exit")
    identity = expected_manifest(exe,cache,active)
    state,raw = cache_state(cache,before and meta["kind"]=="warm")
    require(not raw or state["manifest"]["identity"]==identity, "wrong active manifest identity")
    record = dict(version=1,phase=phase,run=digest(root/"run.json"),arm=arm,plan=fingerprint(plan),
                  cache=str(cache),state=state,expected_manifest=identity,release=build,
                  machine=platform.node(),extras=build["assets"],
                  environment=fingerprint({k:x for k,x in os.environ.items() if k not in active}),
                  evidence=None if before else evidence(root),utc=datetime.now(timezone.utc).isoformat())
    with (root/f"variant-{phase}.bin").open("xb") as f:
        f.write(raw)
    with (root/f"variant-{phase}.json").open("x",encoding="utf-8") as f:
        json.dump(record,f,sort_keys=True,indent=2,allow_nan=False)
    return record


def receipts(root,plan,meta,build):
    arm = meta["arm"]
    warm = meta["kind"]=="warm"
    if warm:
        pre,post = (load(root/f"variant-{p}.json") for p in ("before","after"))
        for phase,r in (("before",pre),("after",post)):
            raw = (root/f"variant-{phase}.bin").read_bytes()
            if raw:
                info,records = v.manifest(raw)
            else:
                require(phase=="before","training never published a manifest")
                info = None
            require(r["version"]==1 and r["phase"]==phase and r["arm"]==arm
                    and r["run"]==digest(root/"run.json") and r["plan"]==fingerprint(plan)
                    and r["state"]["manifest"]==info, "training receipt mismatch")
    else:
        pre,post,records = v.snapshots(root,plan,meta,arm)
    for r in (pre,post):
        state = r["state"]
        require(r["cache"]==plan["caches"][arm] and r["release"]==build and r["extras"]==build["assets"]
                and r["machine"] and v.HEX.fullmatch(r["environment"]) and v.HEX.fullmatch(r["expected_manifest"])
                and set(state["history"])==set(HISTORY) and v.inventory(state["history"])
                and all(type(state[k]["count"]) is int and state[k]["count"] >= int(bool(state["manifest"]))
                        and all(v.HEX.fullmatch(state[k][attr]) for attr in ("sha256","content"))
                        for k in ("blobs","shaders")), "wrong build or incomplete cache evidence")
        if state["manifest"]:
            require(state["manifest"]["identity"]==r["expected_manifest"],"wrong manifest identity")
    require(v.HEX.fullmatch(pre["state"]["auxiliary"])
            and pre["state"]["auxiliary"] == post["state"]["auxiliary"],
            "cached title images or other auxiliary assets changed")
    require(all(pre[k]==post[k] for k in ("machine","environment","expected_manifest"))
            and pre["evidence"] is None and post["evidence"]==evidence(root)
            and stamp(meta["utc"])<=stamp(pre["utc"])<stamp(post["utc"]),
            "host, evidence or chronology changed")
    return pre,post,records


def observers(root,first,last,plan):
    # The historical launcher adds exactly one startup receipt. evidence()
    # has already enforced the complete file allowlist, including focus.json.
    monitor = [json.loads(s) for s in (root/"monitor.jsonl").read_text().splitlines()]
    focus.check(load(root/"focus.json"),monitor,first,last)
    require(v.runner_guard(root,first,last)==fingerprint(plan), "guard profile differs from plan")
    require(load(root/"exit.json")=={"status":0,"marks":6}, "unclean exit")
    report = telemetry.analyze(root,plan["gpu_utc_offset_minutes"])
    pid = (root/"pid").read_text().strip()
    require(pid.isdecimal() and int(pid)>0 and report["pid"]==pid, "sampler PID mismatch")
    device = report["gpu_driver"]
    require(device[0]=="NVIDIA GeForce RTX 5070 Ti" and device[1], "unknown telemetry source")
    with (root/"gpu.csv").open(encoding="utf-8-sig",newline="") as f:
        limits = {float(r["power.limit [W]"]) for r in csv.DictReader(f,skipinitialspace=True)}
    require(len(limits)==1 and 0<min(limits)<math.inf, "unknown or changing power limit")
    route = report["segments"]["Route"]
    require(all(route[k]["largest_gap_seconds"]<2 for k in ("gpu","host"))
            and not any(route["gpu"][k+"_samples"] for k in telemetry.EVENTS),
            "telemetry gap or slowdown")
    require(not report["route"]["Covered drops"] and not report["route"]["Covered indirect skips"],
            "lost work in route")
    return list(device),limits.pop()


def settings(lines,meta,first):
    env = meta["env"]
    verify_programs(lines,env,"FRAME_PROGRAM")
    if meta["arm"]=="B":
        program = v.one(lines,"frame program selection")
        require(program.endswith("frame program selection mask=15") and stamp(program.split()[0])<first,
                "unverified frame program")
        require(v.one(lines,"streamed textures high water heaps").endswith("active=true block=134217728"),
                "wrong texture policy")
        # The single-arm reader excludes all frame programs. This is
        # the only treatment message excluded from that reader's input.
        lines = [s for s in lines if s!=program]
    for s in lines:
        require(not any(tag in s for tag in (" ERROR ","shader replacement refused","host pipeline: retrying without",
                "host pipeline: refused","host pipeline: none for this pipeline","shader: does not translate",
                "LARP_CARD_TIMES","LARP_SUBMIT_TIMINGS","mesh schedule report","mesh dispatch census",
                "high water eligibility frame=","fullscreen inventory claimed","copy replay inventory saved",
                "stream allocation trace enabled","Object snapshot delta projections","graphics split coverage v1")),
                "unexpected observer, runtime error or missing work")
    tags = ("host device: selected hardware adapter","host device: wave lanes","thread placement:",
            "the title's first settings apply:","DLSS: first frame evaluated")
    observed = [v.one(lines,t).split(t)[-1] for t in tags]
    require(HOST_ID in observed[0] and observed[1].endswith("min=32 max=32")
            and "input=1712x960 output=2560x1440 perf_quality=2" in observed[-1]
            and v.one(lines,"static samplers: made first, in a fixed order").endswith("samplers=27"),
            "wrong hardware, sampler layout or scale")
    swap = v.one(lines,"swap chain: presenting to a window")
    require("width=2560 height=1440" in swap and "vsync=false sync_interval=0" in swap,"wrong swap chain")
    v.one(lines,"display mode: borderless fullscreen queued")
    v.one(lines,"frame generation off at the start")
    for preset,rr in (("M","false"),("F","true")):
        require(any("DLSS: feature made render=1712x960 output=2560x1440 perf_quality=2" in line
                    and f'preset="{preset}"' in line and f"ray_reconstruction={rr}" in line for line in lines),
                "missing DLSS preset")
    settings = v.one(lines,"options set:").split("options set:",1)[1]
    expected = ("frame_rate=60","upscaler=dlss","upscaler_mode=quality","ray_reconstruction=on",
                "frame_generation=2x","frame_generator=dlss","reflex=boost","texture_detail=full",
                "depth_of_field=off","first_person=off","heat_haze=on","draw_scale=125%",
                "crowd_density=100%","traffic_density=100%","motion_blur=off")
    require(sorted(settings.strip().split(";")[0].split(", "))==sorted(expected)
            and settings.endswith("resolution=2560x1440 (LARP_RESOLUTION), frame_generation=off (LARP_FRAME_GENERATION)"),
            "changed quality or presentation profile")
    guards = v.one(lines,"NVIDIA sun-tile guard active")
    require(re.search(r"using unpromoted bindings shaders=\[compute (?:9991e29feaa26e3e|2f03a2df10503cef)\]$",guards)
            and stamp(guards.split()[0])<first,"wrong sun-tile guard")
    pack = v.one(lines,"shader replacements: folder read")
    require(f'folder={env["LARP_SHADER_REPLACE"]} usable=95 with_structure_views=64 with_interface=6 refused=0'
            in pack, "wrong or incomplete shader replacements")
    build = v.one(lines,"puffin: puffin build")
    require(f'PUFFIN-BUILD-ID:{meta["build"]};' in build,"another binary ran")
    return lines,dict(settings=settings,runtime=observed)


def warm_check(lines,pre,first):
    # Both cold and previously primed training are admissible. Counters
    # may be cold and the two checkpoints may arrive in either order.
    loaded = v.one(lines,"pipeline warm manifest:")
    before = pre["state"]["manifest"]
    expected = f' entries={before["entries"]} file="current" mode=On ' if before else ' file="none" mode=On '
    require(expected in loaded and stamp(loaded.split()[0])<first,"wrong training cache")
    points = [line for line in lines if "cache reuse checkpoint=" in line]
    require(len(points)==2,"missing training checkpoints")
    for checkpoint in ("startup","render phases"):
        s = v.one(points,'checkpoint="'+checkpoint+'"')
        stats = v.complete_report(s,(*v.COLD,"shader_hits","loaded_with_blob"))
        require(stats and stamp(s.split()[0])<first and not any(stats[k] for k in
                ("shader_store_failures","damaged","refused","write_failed","no_blob_from_host","not_kept_no_room")),
                "unusable training checkpoint")
    storage = v.one(lines,"dstorage store: read dir=")
    require(f"dir={v.windows(pre['cache'])/'dstorage'} entries=" in storage
            and "bad_records=0 torn_index_bytes=0 unindexed_data_bytes=0" in storage,
            "wrong training storage")


def audit(root,plan,builds,kind):
    history.root(root)
    meta = load(root/"run.json")
    require(meta["kind"]==kind and kind in ("score","warm"), "wrong admission phase")
    build = builds[meta["arm"]]
    arm = identify(root,meta,plan,build)
    pre,post,records = receipts(root,plan,meta,build)
    lines = (root/"launcher.log").read_text(encoding="utf-8-sig").splitlines()
    first,last = v.check_route(lines,(root/"input.txt").read_text(encoding="utf-8-sig"))
    mouse = v.check_mouse_activity(lines)
    launched = stamp(v.one(lines,"puffin: puffin build").split()[0])
    require(stamp(pre["utc"])<launched<first<last<stamp(post["utc"]),"receipts do not bracket process")
    denoisers = [s for s in lines if "switched denoiser" in s and stamp(s.split()[0])<=last]
    require(denoisers and stamp(denoisers[-1].split()[0])<=first
            and 'to="Ray Reconstruction"' in denoisers[-1], "missing or changing ray reconstruction")
    device,limit = observers(root,first,last,plan)
    clean,actual = settings(lines,meta,first)
    reports = [s for s in lines if "send as prepared (" in s and first<=stamp(s.split()[0])<=last]
    require(len(reports)>=20 and all(s.endswith("order_violations=0 sent_with_unsent_dependency=0")
                                     for s in reports),"incomplete or disordered route")
    if kind=="warm":
        warm_check(lines,pre,first)
        run = dict(name=meta["run"],first=first.isoformat(),last=last.isoformat())
    else:
        observed = v.check_log(clean,len(records),first,last,pre["cache"])
        key,run = v.read_score(root,plan["gpu_utc_offset_minutes"],"FRAME_PROGRAM")
        require(observed["build"]==build["build"] and observed["runtime"]==actual["runtime"]
                and key["settings"]==["1712x960","2560x1440","60","boost"] and run["arm"]==arm
                and key["bindings"]==BINDINGS and not key["gpm"] and list(key["device"])==device,
                "inconsistent score profile or GPU")
        require(run["metrics"]["fps"]>0 and run["workload"]["draws_per_frame"]>=1000
                and run["workload"]["windows"]>=20 and all(math.isfinite(n) for n in run["metrics"].values())
                and abs(run["intervals"]/run["metrics"]["fps"]-(last-first).total_seconds())<=.5,
                "incomplete route or insufficient draw work")
    baseline = {k:meta[k] for k in ("title","data","shaders","runtime","script","tools","primary")}
    baseline.update(command=meta["command"][1:],bindings=BINDINGS,actual=actual,device=device,power_limit_w=limit,
                    machine=pre["machine"],extras=pre["extras"],environment=pre["environment"],
                    history=pre["state"]["history"],auxiliary=pre["state"]["auxiliary"],
                    game=meta["env"]["LARP_GAME_DIR"])
    run.update(arm=arm,before=pre["utc"],after=post["utc"],mouse=mouse,
               history_updated=[k for k in HISTORY if pre["state"]["history"][k]!=post["state"]["history"][k]],
               receipt=digest(root/"variant-after.json"))
    state = dict(post["state"],history=pre["state"]["history"])
    return baseline,state,run,records


def training(plan,paths,builds):
    reports = [audit(root,plan,builds,"warm") for root in paths]
    require(len(reports)==2 and [r[2]["arm"] for r in reports]==["A","B"], "one training run per arm")
    (base,a,wa,ma),(other,b,wb,mb) = reports
    require(base==other,"training conditions or common starting histories differ")
    require(stamp(wa["after"])<stamp(wb["before"]) or stamp(wb["after"])<stamp(wa["before"]),
            "overlapping training runs")
    require(a["manifest"]["identity"]!=b["manifest"]["identity"] and a["shaders"]["sha256"]!=b["shaders"]["sha256"]
            and ma.keys()==mb.keys(), "wrong compiler identity or different trained title work")
    changed = sum(ma[k]!=mb[k] for k in ma)
    require(changed>0,"missing graphics changes")
    return dict(schema=1,score=False,plan=fingerprint(plan),builds=builds,baseline=fingerprint(base),
                warm_paths=[str(p) for p in paths],warms=[wa,wb],A=a,B=b,changed_graphics_mappings=changed)


def train(plan,paths):
    validate_plan(plan)
    return training(plan,paths,releases(plan))


def compare(plan,seal_file,seal_sha256,paths):
    validate_plan(plan)
    require(digest(seal_file)==seal_sha256.lower(),"changed training seal")
    sealed = load(seal_file)
    builds = releases(plan)
    reference = training(plan,[Path(p) for p in sealed["warm_paths"]],builds)
    require(fingerprint(sealed)==fingerprint(reference),"stale or incomplete training seal")
    last = max(stamp(r["after"]) for r in sealed["warms"])
    jobs = plan["scheduled"]
    require(len(paths)==len(jobs),"missing process or extra result")
    runs = []
    for path,expected in zip(paths,jobs):
        baseline,state,run,_ = audit(path,plan,builds,"score")
        arm = run["arm"]
        require(expected==dict(run=run["name"],arm=arm),"order differs from the predeclared block")
        require(fingerprint(baseline)==sealed["baseline"],"changed route, runner, host, assets or histories")
        require(state==sealed[arm],"score differs from trained cache")
        require(last<stamp(run["before"]),"overlapping, reused or pre-training score")
        last = stamp(run["after"])
        runs.append(run)
    arms = [r["arm"] for r in runs]
    v.check_order(arms)
    draws = [r["workload"]["draws_per_frame"] for r in runs]
    require(max(draws)<=min(draws)*1.05,"draw density differs by more than five percent")
    effects = {k:v.paired(arms,[r["metrics"][k] for r in runs]) for k in runs[0]["metrics"]}
    by_arm = {a:{k:median(r["metrics"][k] for r in runs if r["arm"]==a) for k in effects} for a in "AB"}
    return dict(schema=1,plan=plan,builds=builds,route=ROUTES[plan["script"]],gpu=baseline["device"],
                seal_sha256=seal_sha256.lower(),baseline_sha256=sealed["baseline"],
                changed_graphics_mappings=sealed["changed_graphics_mappings"],runs=runs,
                process_medians=by_arm,effects=effects,native_parity=False,
                scope="Paired B minus A on this route only. Metered historical Puffin versus an integrated release. "
                      "The control archive uses Git LF and render07 uses Git Windows line endings. "
                      "No attribution to a single switch. Visual correctness, stability, translation-only memory "
                      "or execution costs and native equivalence require separate evidence.")


def main():
    cli = argparse.ArgumentParser(description=__doc__,allow_abbrev=False)
    commands = cli.add_subparsers(dest="command",required=True)
    for name in ("before","after","train","compare"):
        sub = commands.add_parser(name,allow_abbrev=False)
        sub.add_argument("plan",type=Path)
        if name=="compare":
            sub.add_argument("seal",type=Path)
            sub.add_argument("--seal-sha256",required=True)
        sub.add_argument("runs",type=Path,nargs={"train":2,"compare":"+"}.get(name,1))
    args = cli.parse_args()
    try:
        plan = load(args.plan)
        if args.command=="train":
            result = train(plan,args.runs)
        elif args.command=="compare":
            result = compare(plan,args.seal,args.seal_sha256,args.runs)
        else:
            result = snapshot(args.runs[0],plan,args.command)
        print(json.dumps(result,sort_keys=True,indent=2,allow_nan=False))
    except (ValueError,KeyError,IndexError,TypeError,AttributeError,OSError,csv.Error,tarfile.TarError) as exc:
        cli.error(str(exc))


if __name__=="__main__":
    main()
