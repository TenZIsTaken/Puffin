"""Run a serial graphics comparison on disposable copies of one reference save."""
import argparse
import os
from pathlib import Path
import subprocess
import time

import memory
import pipelines


ROOT = Path(__file__).resolve().parents[2]
CASES = {
    "taau3": ["--metal-mode", "3"],
    "taau4": ["--metal-mode", "4"],
    "fx3": ["--metal-mode", "3", "--upscaler", "metalfx"],
    "fx4": ["--metal-mode", "4", "--upscaler", "metalfx"],
    "fg4": ["--metal-mode", "4", "--upscaler", "metalfx", "--frame-generation", "2x"],
    "mullion3": ["--metal-mode", "3", "--backend", "mullion"],
    "mullion4": ["--metal-mode", "4", "--backend", "mullion"],
}


def command(save, case, script, resolution="1920x1080"):
    return [str(ROOT / "start-macos.sh"), "play", "--reference-save", save, "--input-script", str(script),
            "--resolution", resolution, "--scaling-mode", "2/3", "--display-mode", "windowed",
            "--frame-rate", "30", "--texture-detail", "0", "--motion-blur", "off",
            "--depth-of-field", "off", "--perf-overlay", "0", "--despeckle", "1", *CASES[case]]


def monitor(proc, path, start, seconds):
    # Use the same seat marker as memory.window. Leave a margin so the
    # interval and the slower memory sampler both cover the requested end.
    foot = drive = None
    with path.open(errors="replace") as log:
        while proc.poll() is None:
            now = time.monotonic()
            for line in log.readlines():
                if foot is None and memory.FOOT in line:
                    foot = now
                    print(f"On foot after {now - start:.1f} s", flush=True)
                if drive is None and memory.DRIVER in line:
                    drive = now
                    print(f"Driving after {now - start:.1f} s", flush=True)
            if drive is not None:
                if now - drive >= seconds + 3:
                    break
            elif (foot is not None and now - foot > 90) or now - start > 900:
                print("Vehicle entry timed out. Excluding this run.", flush=True)
                break
            time.sleep(0.5)
    if proc.poll() is None:
        try:
            proc.stdin.write("close\n")
            proc.stdin.flush()
        except BrokenPipeError:
            pass


def run(save, case, script, seconds, resolution):
    print(f"Running {case} for {seconds} seconds from vehicle entry", flush=True)
    env = dict(os.environ, LARP_MACOS_QUICK_START="1", PUFFIN_PROFILE_MEMORY="1",
               PUFFIN_LAUNCHER_STDIN="1", LARP_PSO_HINT_TRACE="1")
    start = time.monotonic()
    path = None
    with subprocess.Popen(command(save, case, script, resolution), env=env, cwd=ROOT, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True) as proc:
        for line in proc.stdout:
            print(line, end="", flush=True)
            if line.startswith("Private test log: "):
                path = Path(line.split(": ", 1)[1].rstrip())
                monitor(proc, path, start, seconds)
            elif line.strip() == "CLOSE_FAILED":
                print("Please close the game window to finish.", flush=True)
        if proc.wait() or not path:
            raise ValueError(f"{case} did not exit successfully.")
    if "--upscaler" in CASES[case]:
        import puffin
        if issue := puffin.metalfx_status(path, "2x" if case == "fg4" else "off"):
            raise ValueError(f"{case} unconfirmed ({issue}). Exclude this run.")
    lines = path.read_text(errors="replace").splitlines()
    summary = pipelines.analyze(lines, seconds, require_presents=True, require_generation=case == "fg4")
    print(memory.compare(path, "drive", seconds))
    print(summary, flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference-save", required=True, help="name in local/backups")
    parser.add_argument("--seconds", default=60, type=int)
    parser.add_argument("--resolution", default="1920x1080", choices=("1280x720", "1920x1080"))
    parser.add_argument("--script", type=Path, default=Path(__file__).with_name("drive-road.txt"))
    parser.add_argument("cases", nargs="+", choices=CASES)
    args = parser.parse_args()
    if not 5 <= args.seconds <= 200:
        parser.error("Use 5–200 seconds for the supplied driving script.")
    try:
        for name in args.cases:
            run(args.reference_save, name, args.script.resolve(strict=True), args.seconds, args.resolution)
    except (ValueError, OSError) as error:
        parser.exit(1, f"{error}\n")
