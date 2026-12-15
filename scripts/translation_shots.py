"""Prepare unmodified, event-matched waterfront images for visual_compare.py."""

import argparse
from datetime import datetime, timedelta, timezone
import hashlib
import json
from pathlib import Path
import re
import shutil
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_route import measure, plays, timestamp
from translation_programs import PROGRAMS, verify_programs
from visual_compare import check_rendering


SAMPLE = re.compile(
    r"(\d+) draws/frame; dropped per frame: (\d+) without a host pipeline "
    r"\((\d+) being made\), (\d+) indirect executions"
)
SHOTS = ("settle", "before-pan", "hold-1", "hold-2")


def digest(obj):
    return hashlib.sha256(json.dumps(obj, sort_keys=True).encode()).hexdigest()


def frames_at(images, event, count):
    """Bound the search by original save times, never by similarity to A."""
    ids = sorted(i for i, (_, t) in images.items() if 0 <= (t - event).total_seconds() < 2)
    valid = [i for i in ids if all(i + offset in ids for offset in range(count))]
    if len(valid) != 1:
        raise ValueError(f"missing or ambiguous {count}-frame burst at {event}, found {ids}")
    return range(valid[0], valid[0] + count)


def cover(rows, begin, end):
    if not rows or any(a[0] >= b[0] for a, b in zip(rows, rows[1:])):
        raise ValueError("absent or unordered meter reports")
    before = [i for i, (t, _) in enumerate(rows) if t <= begin]
    after = [i for i, (t, _) in enumerate(rows) if t >= end]
    if not before or not after:
        raise ValueError("missing boundary meter reports")
    return rows[before[-1]:after[0] + 1]


def check_display(root, start, end):
    states = []
    for line in (root / "monitor.jsonl").read_text().splitlines():
        t, windows = json.loads(line)
        stamp = datetime.fromisoformat(t).astimezone(timezone.utc).replace(tzinfo=None)
        if states and stamp <= states[-1][0]:
            raise ValueError("unordered monitor changes")
        states.append((stamp, windows))
    first = [w for t, w in states if t <= start][-1:]
    changes = [w for t, w in states if start < t <= end]
    if not first or any(len(w) != 1 or w[0][1:] != [0, 0, 3840, 2160, True] for w in first + changes):
        raise ValueError("4K display or foreground focus lost")


def prepare(root, out, sequence, treatment):
    if (root / "INVALID.txt").exists():
        raise ValueError("operator invalidated this run")
    meta = json.loads((root / "run.json").read_text())
    env = meta["env"].copy()
    if json.loads((root / "exit.json").read_text()) != {"marks": 6, "status": 0}:
        raise ValueError("failed or incomplete route")
    if (meta["kind"] != "vis" or env.get("LARP_CAPTURE_FULLRES") != "1"
            or env.get("LARP_CAPTURE_FRAMES") != "4" or "LARP_CAPTURE_SCENE" in env):
        raise ValueError("expected full-resolution final backbuffer bursts")
    if hashlib.sha256((root / "input.txt").read_bytes()).hexdigest() != meta["script"]:
        raise ValueError("changed input script")
    lines = (root / "launcher.log").read_text(encoding="utf-8-sig", errors="replace").splitlines()
    verify_programs(lines, env, treatment)
    play, = plays(lines)
    metrics = measure(play)
    if metrics.get("Covered drops") != 0 or metrics.get("Covered indirect skips") != 0:
        raise ValueError("missing exact loss evidence or lost work")
    left = [timestamp(s) for s in lines if "input script: frame" in s and "stick l 0 0" in s]
    if len(left) != 2:
        raise ValueError("expected two settling markers")
    check_display(root, left[0], play.marks[-1][0])
    dates = dict(zip(SHOTS, [*left, *(play.marks[i][0] + timedelta(seconds=4) for i in (1, 3))]))
    images = {}
    for file in (root / "images").glob("frame-*.png"):
        number = int(file.stem.split("-")[-1])
        images[number] = file, datetime.fromtimestamp(file.stat().st_mtime, timezone.utc).replace(tzinfo=None)
    selected = []
    for name in ([sequence] if sequence else SHOTS):
        burst = frames_at(images, dates[name], 4)
        for i in burst if sequence else burst[:1]:
            selected.append((name, i, *images[i]))
    begin = dates[selected[0][0]]
    end = max(t for _, _, _, t in selected)
    before = [s for s in lines if (t := timestamp(s)) and t < begin]
    if any(not any(token in line for line in before) for token in (
        "startup queue drained", "render phases are built", "sharpening: AMD RCAS",
    )):
        raise ValueError("missing warm pipeline or sharpening evidence")
    denoiser = [line for line in before if "switched denoiser" in line]
    if not denoiser or 'to="Ray Reconstruction"' not in denoiser[-1]:
        raise ValueError("ray reconstruction unavailable at first shot")
    if any(" ERROR " in s or ("switched denoiser" in s and begin <= timestamp(s) <= end) for s in lines):
        raise ValueError("runtime error or denoiser change")
    meters = cover([(timestamp(s), list(map(int, m.groups()))) for s in lines if (m := SAMPLE.search(s))],
                   begin, end)
    raw = cover([(timestamp(s), s) for s in lines if "render interval totals" in s], begin, end)
    samples = [[(t - begin).total_seconds(), *row] for t, row in meters]
    totals = sum(int(re.search(r"\bframes=(\d+)", s)[1]) for _, s in raw)
    for key in ("LARP_INPUT_SCRIPT", "LARP_CAPTURE", "LARP_DATA_DIR", "LARP_MNK_BINDINGS"):
        env.pop(key)
    arm = env.pop(treatment, None)
    settings = {"env": env, "script": meta["script"], "data": digest(meta["data"]),
                "title": meta["title"], "runtime": digest(meta["runtime"]),
                "bindings": hashlib.sha256((root / "bindings.ini").read_bytes()).hexdigest()}
    info = dict(run_id=meta["run"], build_sha256=meta["exe_sha256"], settings=settings,
                replacements_sha256=digest(meta["shaders"]), ready=True, draw_samples=samples,
                require_interval_totals=True, interval_review=dict(intervals=len(raw), frames=totals),
                frames={}, treatment={treatment: arm}, human_alignment_review_required=True)
    out.mkdir(parents=True, exist_ok=False)
    (out / "intervals.log").write_text("".join(s + "\n" for _, s in raw), encoding="utf-8")
    check_rendering(info, out)
    for n, (name, i, file, t) in enumerate(selected):
        target = f"{n:03}.png"
        shutil.copyfile(file, out / target)
        info["frames"][target] = dict(event=name, present=i, original=file.name,
                                      file_delay_seconds=(t - dates[name]).total_seconds(),
                                      sha256=hashlib.sha256(file.read_bytes()).hexdigest())
    (out / "run.json").write_text(json.dumps(info, indent=2))
    return info


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--sequence", choices=SHOTS, help="one uninterrupted four-frame burst")
    parser.add_argument("--treatment", required=True, choices=[
        "LARP_COMPACT_PC_HEAPS", "LARP_HEAP_SHORT_GAPS", "LARP_HEAP_SCATTER", "LARP_HEAP_DENSE_BATCH",
        "LARP_REPLAY_TABLE_DECODER", "LARP_SHARPEN_RCAS_TILE",
        *("LARP_" + k for k in PROGRAMS),
    ])
    args = parser.parse_args()
    try:
        info = prepare(args.run, args.out, args.sequence, args.treatment)
        print(json.dumps(info["frames"], indent=2))
    except (KeyError, OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
