"""Check a frame-program treatment against the actual runtime selection."""

import re


LANES = ("BIND_PROGRAM", "THIN_PLANS", "REPLAY_TABLE_PROGRAM", "DEPENDENCY_PLAN")
PROGRAMS = ("FRAME_PROGRAM", *LANES)


def verify_programs(lines, env, treatment):
    """One complete four-part trial or one isolated component.

    Selection is startup evidence only. Recorded work still needs a separate
    diagnostic with coverage counters before any effects can be attributed.
    """
    treatment = treatment.removeprefix("LARP_")
    if treatment not in PROGRAMS:
        return
    key = "LARP_" + treatment
    if key in env and env[key] != "1":
        raise ValueError("use an absent switch for A and 1 for B")
    if any("LARP_" + k in env for k in PROGRAMS if k != treatment):
        raise ValueError("cannot mix program switches in a single treatment")
    bit = 15 if treatment == "FRAME_PROGRAM" else 1 << LANES.index(treatment)
    expected = [bit] if key in env else []
    observed = []
    for line in lines:
        if "frame program selection" in line:
            match = re.search(r"\bframe program selection mask=(\d+)(?=\s|$)", line)
            if not match:
                raise ValueError("cannot parse program selection")
            observed.append(int(match[1]))
    if observed != expected:
        raise ValueError(f"program mask mismatch, expected {expected}, saw {observed}")
