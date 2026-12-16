"""Verify an unscored queued-present diagnostic over a predeclared frame range."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import re

PREFIX = " INFO larp_gpu::host::present_sources: "
U = r"(0|[1-9][0-9]{0,19})"
BEGIN = re.compile(rf"queued present begin frame={U} flight={U} hud={U} air={U} ordered=([01])")
END = re.compile(rf"queued present end frame={U} status=0")
OWNER = "present source owners and reads retained"
LOCK = "present layouts locked through submission"
HUD = "present lease held through recording retirement"
REFUSED = (
    "present lease refused", "present source owner proof refused", "first-chance exception",
    "Present did not plainly succeed", "present: a plane of this format is not shown",
    "present planes: nothing to draw them with", "present planes: draw pipeline unavailable",
    " ERROR ",
)


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def audit(lines, first, last, ordered):
    require(1 <= first <= last < 2**64, "invalid inclusive window")
    owners = lock = hud = 0
    previous = flight = covered = ahead = hud_frames = max_planes = 0
    pending = None
    for line in lines:
        require(not any(tag in line for tag in REFUSED), "failed presentation or invalid run")
        if PREFIX + OWNER in line:
            owners += 1
        if PREFIX + LOCK in line:
            lock += 1
        if " INFO larp_gpu::planes: " + HUD in line:
            hud += 1
        if "queued present " not in line:
            continue
        _, marker, body = line.rstrip("\r\n").partition(PREFIX)
        require(bool(marker), "unattributed present record")
        if match := BEGIN.fullmatch(body):
            frame, number, planes, air, mode = map(int, match.groups())
            require(pending is None and previous < frame < 2**64 and flight < number < 2**64,
                    "unordered or unterminated presentation")
            require(air < number and planes < 2**32 and mode == int(ordered), "queue shape or guard")
            require(owners == 1 and lock == mode and (not planes or hud == 1), "missing source proof")
            pending = (frame, number, planes, air)
        else:
            match = END.fullmatch(body)
            require(match and pending and int(match[1]) == pending[0], "missing or unsuccessful DXGI return")
            previous, flight, planes, air = pending
            pending = None
            if first <= previous <= last:
                require(previous == first + covered, "unguarded frame in window")
                covered += 1
                ahead = max(ahead, air)
                max_planes = max(max_planes, planes)
                hud_frames += int(bool(planes))
    require(pending is None and covered == last - first + 1, "incomplete window or missing return")
    require(owners == 1 and lock == int(ordered) and hud <= 1, "ambiguous process evidence")
    return dict(score=False, first=first, last=last, ordered=ordered, guarded=covered,
                frames_with_hud=hud_frames, peak_hud_planes=max_planes, peak_prior_flights=ahead)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--sha256", required=True)
    parser.add_argument("--mode", required=True, choices=("1", "ordered"))
    parser.add_argument("--first", type=int, required=True)
    parser.add_argument("--last", type=int, required=True)
    args = parser.parse_args()
    try:
        require(not (args.log.parent / "INVALID.txt").exists(), "run already excluded")
        data = args.log.read_bytes()
        require(sha256(data).hexdigest() == args.sha256 and data.endswith(b"\n"), "log identity or truncation")
        report = audit(data.decode("utf8").splitlines(), args.first, args.last, args.mode == "ordered")
        print(json.dumps(dict(report, log_sha256=args.sha256), sort_keys=True))
    except (ValueError, OSError) as e:
        parser.error(str(e))


if __name__ == "__main__":
    main()
