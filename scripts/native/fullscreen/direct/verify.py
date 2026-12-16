"""Verify the direct-slot grading replay and retain every timing observation."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
from statistics import median, fmean
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from native.fullscreen.direct import generate
from native.fullscreen.standalone import verify as previous

require = generate.require
number = previous.number
ORDERS = ("ABDC", "BCAD", "CDBA", "DACB")
NAMES = dict(A="original", B="direct", C="compact", D="native_fixed")
CHECK = ("ABCD", "EFGH", "IMJN", "KOLP")
# Both canonical outputs and all five challenges from compact-decision-01.
EVIDENCE = (
    (
        "4077b4b6965c21186e4b323850a9a03ebdcfb37b20a2e5749410285fcca4c4e1",
        (3686389, "e7c707c649b94dfcea0c6f42905b473dd0cf33d7879c8f7f8233ab665ddc2152"),
        (3686400, "f01a95390b113700a82fd8cb0dc2b35cbfe58df0d98ad0a3c169ac523cef4b45"),
        (0, "4077b4b6965c21186e4b323850a9a03ebdcfb37b20a2e5749410285fcca4c4e1"),
        (3599800, "640d0ad75a17da4346e9ccc9987114501efe0d533457e48f22aa42d7ac06e29d"),
        (3686400, "dcd6f902723b6bd1f995395eba9bd2d5cf2dd6514b89eadd3651b6343404f4d8"),
    ),
    (
        "fcee64c95f9f495f002481a637eb55be770db5464a6d4790ab5ba07d58aa9153",
        (3686361, "fa0502a25e4ba0a26fea668d8cfa5cee14e7c1f1a70b1fdd44cd0a0ac3dca48b"),
        (3686400, "9cf8ed2bccea7ec27e8794cf41fa5348794da9a0c5d163e6c5f51e1ea364dbdf"),
        (3684614, "938569e22e3d6b3dfd03ec2edcb9e05bcfbcc62f405d8d053315c6b59425744b"),
        (3628632, "73da0aa65b80e424598caf7c33aa9c5c0b12e38da64e42cbb410f2148289709a"),
        (0, "fcee64c95f9f495f002481a637eb55be770db5464a6d4790ab5ba07d58aa9153"),
    ),
)


def sequence(blocks):
    """The runner submits the upload once, then one proof per validation."""
    retire = 1
    for phase, orders in (
        ("before", CHECK),
        ("warm", ORDERS if blocks else ()),
        ("timed", [ORDERS[b % 4] if (b // 4 + b + k) % 2 else "AAAA"
                   for b in range(blocks) for k in range(2)]),
        ("after", CHECK if blocks else ()),
    ):
        if phase in ("before", "after"):
            retire += 1
        for order in orders:
            retire += 1
            yield phase, order, retire


def describe(vals):
    return dict(n=len(vals), min=min(vals), median=median(vals), mean=fmean(vals), max=max(vals))


def staging(result, blocks):
    hz = number(result["cpu_hz"], 1)
    stages = result["staged"]
    expected = []
    for batch, (phase, order, retire) in enumerate(sequence(blocks)):
        for position, label in enumerate(order):
            if label in "BFIJKL":
                expected.append((batch, phase, position, label, retire))
    require(isinstance(stages, list) and len(stages) == len(expected) == (16 + blocks if blocks else 6),
            "incorrect staging count")
    last, previous_use = 0, {}
    samples = []
    for i, (stamp, plan) in enumerate(zip(stages, expected)):
        batch, phase, position, label, retire = plan
        slot = 72 + 23 * (i % 8)
        require(set(stamp) == {"batch", "position", "label", "slot", "retire", "qpc"}
                and stamp["label"] == label
                and [number(stamp[k]) for k in ("batch", "position", "slot", "retire")]
                == [batch, position, slot, retire], "unexpected ring placement, label or submission")
        require(previous_use.get(slot, 0) < retire, "range used twice before retirement")
        previous_use[slot] = retire
        require(isinstance(stamp["qpc"], list) and len(stamp["qpc"]) == 3, "missing CPU interval")
        start, split, end = (number(t, 1) for t in stamp["qpc"])
        # A single copy can be shorter than QPC's resolution. Retain zeroes.
        require(last <= start <= split <= end, "CPU clock reversal")
        last = end
        samples.append(dict(batch=batch, phase=phase, slot=slot, label=label, position=position,
                            resolve=split - start, copy=end - split, total=end - start))

    def timing(rows):
        return {key: describe([v[key] * 1e6 / hz for v in rows]) for key in ("resolve", "copy", "total")}

    return dict(cpu_hz=hz, ticks=samples, all_us=timing(samples),
                timed_draw_prep_us=timing([s for s in samples if s["phase"] == "timed"]) if blocks else None)


def controls(result, mode, blocks):
    require(result["format"] == "direct-grading-1" and result["synthetic"] is True, "wrong trial")
    require(blocks in (0, 8, 16, 24, 32)
            and tuple(number(result[k]) for k in ("blocks", "filmic", "width", "height", "seed"))
            == (blocks, mode, 2560, 1440, 517), "wrong settings")
    require(result["programs"] == list(generate.PROGRAMS.values())
            and result["payload_sha256"] == generate.base.OUTPUT[mode]
            and result["packet_sha256"] == generate.base.LANES, "payload or program identity")
    require(tuple(map(number, result["raw_shifts"])) == generate.SHIFT
            and number(result["shift_word"]) == generate.PACKED, "bias placement")
    require(result["exact_match"] is True and number(result["binding_checks"]) == (2 if blocks else 1)
            and number(result["verified_images"]) == (48 + 8 * blocks if blocks else 16),
            "missing image or binding checks")
    output, *challenges = EVIDENCE[mode]
    require(result["output_sha256"] == output, "incorrect full-frame output")
    require(isinstance(result["controls"], list) and len(result["controls"]) == 5, "control coverage")
    for observed, expected in zip(result["controls"], challenges):
        require((number(observed["changed"]), observed["sha256"]) == expected, "wrong challenge response")


def inspect(result, mode, blocks):
    controls(result, mode, blocks)
    frequency = number(result["frequency_hz"], 1)
    out = dict(output_sha256=result["output_sha256"], verified_images=result["verified_images"],
               frequency_hz=frequency, staging=staging(result, blocks))
    samples = result["samples"]
    require(isinstance(samples, list) and len(samples) == blocks * 2, "sample count")
    if not blocks:
        return out
    active, null, clocks, local = [], [], [], []
    last = 0
    for n, sample in enumerate(samples):
        b, j = divmod(n, 2)
        order = ORDERS[b % 4]
        run = (b // 4 + b + j) % 2
        require(number(sample["block"]) == b and sample["labels"] == order
                and sample["issued"] == (order if run else "AAAA"), "wrong order or all-A control")
        require(isinstance(sample["timestamps"], list), "invalid timestamps")
        ticks = list(map(number, sample["timestamps"]))
        require(len(ticks) == 8 and ticks[0] > last and ticks == sorted(ticks), "invalid clock sequence")
        last = ticks[-1]
        deltas = [end - start for start, end in zip(ticks[::2], ticks[1::2])]
        require(min(deltas) > 0, "empty interval")
        (active if run else null).append(dict(zip(order, deltas)))
        require(isinstance(sample["mhz"], list) and len(sample["mhz"]) == 2, "clock bracket")
        clocks.extend(v for v in sample["mhz"] if number(v))
        used, budget = number(sample["local_used"]), number(sample["local_budget"])
        require(budget or not used, "absent memory budget")
        if budget:
            local.append(100 * used / budget)

    def paired(denominator):
        def pct(row):
            return 100 * (row["B"] / row[denominator] - 1)
        actual, control = list(map(pct, active)), list(map(pct, null))
        return dict(paired_median=median(actual), all_original_median=median(control),
                    all_original_max_abs=max(map(abs, control)),
                    order_medians={order: median(actual[i::4]) for i, order in enumerate(ORDERS)},
                    actual=actual, all_original=control)

    out.update(
        median_us={name: median(r[k] for r in active) * 1e6 / frequency for k, name in NAMES.items()},
        direct_vs_pct={NAMES[k]: paired(k) for k in "ACD"}, active_ticks=active, all_original_ticks=null,
        clock_samples=len(clocks), clock_expected=4 * blocks,
        clock_range_mhz=[min(clocks), max(clocks)] if clocks else None,
        budget_samples=len(local), budget_expected=blocks * 2, peak_local_budget_pct=max(local, default=None),
    )
    return out


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("fixture", type=Path)
    p.add_argument("legacy", type=Path)
    p.add_argument("filmic", type=Path)
    p.add_argument("--reference", type=Path, help="optional companion FSR1 receipt folder")
    p.add_argument("--blocks", type=int, default=0, choices=[0, 8, 16, 24, 32])
    args = p.parse_args()
    generate.check(args.fixture)
    results = {}
    for mode, path in enumerate((args.legacy, args.filmic)):
        report = inspect(previous.read_json(path), mode, args.blocks)
        if args.reference:
            previous.check_prior(args.reference, mode, report)
        report["receipt_sha256"] = sha256(path.read_bytes()).hexdigest()
        results[generate.base.MODES[mode]] = report
    print(json.dumps(dict(scope="Synthetic binding and draw. CPU staging measured separately.",
                          blocks=args.blocks, companion_checked=bool(args.reference), results=results), indent=2))
