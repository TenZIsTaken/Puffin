"""Audit the fixed-margin run including raw eight-word image receipts."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import probe_report as probe
import verify as sparse
from report import Receipt, require


class Images(Receipt):
    def __init__(self, data, jobs):
        super().__init__(data)
        self.checked = 0
        self.images = []
        for job in jobs:
            pixels, _ = probe.reference("margin", job)
            self.images.append(",".join(map(str, pixels)))

    def take(self, expected, suffix=None):
        # Use only the expected schedule to select the CPU prediction.
        # A missing word, duplicate payload or extra row is a refusal.
        if expected.startswith("phase="):
            require(self.pos < len(self.rows), "missing image receipt")
            i = int(re.search(r" job=(\d+) slot=", expected)[1])
            row, sep, observed = self.rows[self.pos].rpartition(" bits=")
            require(sep and observed == self.images[i], f"pixel bits differ at row {self.pos+1}")
            self.rows[self.pos] = row
            self.checked += 1
        return super().take(expected, suffix)


def analyze(data, archive, mode, detail=False):
    require(mode in ("cpu", "gpu", "measure") and len(data) <= 512*1024, "mode or receipt extent")
    hits = sparse.coverage(archive)
    jobs = sparse.plans(hits, 384)
    receipt = Images(data.decode("utf-8-sig"), jobs)
    sparse.cpu(receipt, hits, jobs)
    for bias, (x, y) in enumerate(sparse.CENTERS):
        require(min(x, y, 256-x, 256-y) * 16 >= 2 * 256, "insufficient viewport margin")
        receipt.take(probe.coordinates("margin", bias))
    source = sparse.original
    result = dict(mode=mode, score=False, scope="sparse 16x16 viewport, additive one-pixel scissor",
                  log_sha256=sha256(data).hexdigest(), pack=source.PACK, original=source.ORIGINAL,
                  grouped=source.BATCH, pixel=source.COUNT, packets=384, centers=sparse.CENTERS, hits=hits)
    if mode == "cpu":
        receipt.take("pass mode=cpu")
    else:
        result.update(sparse.device(receipt, jobs, mode == "measure", detail))
        require(receipt.checked == result["verified"] + result["timed"], "incomplete images")
    require(receipt.pos == len(receipt.rows), "trailing rows")
    result.update(images=receipt.checked, checked_words=receipt.checked * 8)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--mode", choices=("cpu", "gpu", "measure"), default="measure")
    parser.add_argument("--detail", action="store_true")
    args = parser.parse_args()
    try:
        with args.log.open("rb") as f:
            data = f.read(512*1024+1)
        with args.archive.open("rb") as f:
            archive = f.read(1286025)
        result = analyze(data, archive, args.mode, args.detail)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(result, allow_nan=False, indent=2))


if __name__ == "__main__":
    main()
