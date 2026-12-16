"""Independent SDK audit of the frozen joint inline MS+PS compiler trial.

python -IB scripts/translation_inline_roots.py INLINE_ARCHIVE OBSERVED/loops-01
    [--dxc SDK/dxc.exe] [--out NEW_PRIVATE.json]

Requires blake3, the adjacent successful archive log and the pinned observed
layout report. Only trusted offline SDK outputs. Read the ordinary b0 users
from dxc -dumpbin, derive the complete layout without the compiler's moves,
and predict the packed listing including SSA IDs, blocks and declarations.
Compare all decoded lines and the non-DXIL parts. The container checksum
protects the raw bytes, but this is not a new DXIL validator. Counts are
static per pair. No evidence of runtime selection, root writes, device
correctness, invocation frequency or performance is produced.
"""
import argparse
from bisect import bisect_right
from collections import defaultdict
import csv
from dataclasses import dataclass
from hashlib import sha256
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_mesh_joint as joint
from translation_mesh_link_audit import container, require
import translation_observed_layout as seen


LAYOUT = "28d82c90d1f8c0b8121dff7f092e6287f2241d85b7a12fc363494450889ed7df"
PROFILE = "e1f4095bba1c28751bf6e5ef9a5ddb7cd5324b712ebb97c6b528f4c084e4d8b3"
EVENTS = "235d604fa8c78416503d2e47d28bb72a59f3349f69054bb3e7288b4b75c26e59"
COHORT = "7262944549aaf4757d86abab77024be9af933273a3f5389719cac7619e6fb37a"
TAGS = ("ms", "ps")
REF = re.compile(r"%(\d+)\b")
LABEL = re.compile(r"; <label>:(\d+)\s+; preds = (%\d+(?:, %\d+)*)")
RAW = ("call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, "
       "%dx.types.ResBind { i32 0, i32 0, i32 0, i8 2 }, i32 0, i1 false)")


def annotation(raw, width):
    return ("call %dx.types.Handle @dx.op.annotateHandle(i32 216, "
            f"%dx.types.Handle %{raw}, %dx.types.ResourceProperties {{ i32 13, i32 {4*width} }})")


def read(cb, address):
    return ("call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32"
            f"(i32 59, %dx.types.Handle %{cb}, i32 {address})")


def extract(load, lane):
    return f"extractvalue %dx.types.CBufRet.i32 %{load}, {lane}"


def declarations(width):
    return (f";   [{4*width} x i8] (type annotation not present)",
            f"%UserData = type {{ [{width} x i32] }}",
            '!{i32 0, %UserData* undef, !"", i32 0, i32 0, i32 1, i32 ' + str(4*width) + ', null}')


def single(seq, why):
    values = list(seq)
    require(len(values) == 1, why)
    return values[0]


@dataclass(frozen=True)
class Image:
    width: int
    zero: int
    populated: int

    def __post_init__(self):
        require(4 <= self.width <= 64 and self.width % 4 == 0
                and 0 <= self.zero < self.width and 0 < self.populated < 1 << self.width
                and self.populated & (1 << self.zero), "invalid physical user layout")


def local(row):
    words = row["rows"]
    zero = single((i for i, w in enumerate(words) if w == (0, "Other(266)", 0)),
                  "missing or duplicate user zero")
    require(all(tag in ("Table", "Constants", "Other(267)", "Other(268)")
                for i, (_, tag, _) in enumerate(words) if i != zero)
            and (len(words) + 3) & ~3 == row["width"], "unproven local layout")
    return Image(row["width"], zero, (1 << len(words)) - 1)


@dataclass(frozen=True)
class Load:
    result: int
    fixed: bool
    helper: int | None
    fields: tuple  # (extract instruction, absolute physical DWORD)


class Program:
    """Decode every consumer of the unique b0, including sunk extracts."""

    def __init__(self, text, image, bias=0):
        require(type(bias) is int and 0 <= bias < image.width // 4, "invalid bootstrap bias")
        self.image = image
        self.lines = [line.strip() for line in text.splitlines()]
        self.start = single((i for i, line in enumerate(self.lines)
                             if line == "define void @main() {"), "missing main")
        self.end = single((i for i, line in enumerate(self.lines) if line == "}"), "main end")
        require(self.start < self.end and sum(x.startswith("define ") for x in self.lines) == 1,
                "unexpected entry point")
        self.decls = []
        for j, old in enumerate(declarations(image.width)):
            idx = single((i for i, line in enumerate(self.lines)
                          if (line == old if j < 2 else re.fullmatch(r"!\d+ = " + re.escape(old), line))),
                         "incorrect b0 definition, type or metadata")
            require(idx < self.start if j < 2 else idx > self.end, "misplaced b0 declaration")
            self.decls.append(idx)
        single((line for line in self.lines[:self.start]
                if re.fullmatch(r";\s+cbuffer\s+NA\s+NA\s+CB0\s+cb0\s+1", line)), "b0 binding")
        self.defs, self.pos, self.users = {}, {}, defaultdict(list)
        block, number = 0, 0
        for i in range(self.start + 1, self.end):
            line = self.lines[i]
            if not line:
                continue
            if label := LABEL.fullmatch(line):
                block = int(label[1])
                self.lines[i] = f"; <label>:{block} ; preds = {label[2]}"
                number += 1
                require(block == number, "nonsequential block")
                continue
            result = None
            code = line.split(";", 1)[0].rstrip()
            if assign := re.fullmatch(r"%(\d+) = (.+)", code):
                result = int(assign[1])
                number += 1
                require(result == number, "nonsequential SSA definition")
                code = assign[2]
                self.defs[result] = code
                self.pos[result] = (i, block)
            else:
                require(code.startswith(("br ", "call ", "ret ", "store ")), "unknown statement")
            for reference in REF.findall(code):
                self.users[int(reference)].append(result)
        require(all(0 < k <= number for k in self.users.keys() if k != 0),
                "out-of-range SSA operand")
        self.raw = single((i for i, code in self.defs.items() if code == RAW),
                          "absent or ambiguous b0")
        self.cb = single(self.users[self.raw], "raw b0 handle escaped")
        require(self.defs.get(self.cb) == annotation(self.raw, image.width)
                and self.entry(self.raw) and self.entry(self.cb), "b0 annotation")
        self.loads, self.words = [], set()
        readers = self.users[self.cb]
        require(2 <= len(readers) <= 17, "invalid b0 reader count")
        helpers = []
        self.bootstrap = None
        for ld in readers:
            require(self.entry(ld), "b0 use outside entry")
            addr = re.fullmatch(re.escape(read(self.cb, "?")).replace(r"\?", r"(%?\d+)"),
                                self.defs[ld])
            require(addr and self.users[ld], "escaped b0 handle or dead tuple")
            helper = None
            fixed = not addr[1].startswith("%")
            if fixed:
                require(self.bootstrap is None and not self.loads and int(addr[1]) == image.zero // 4,
                        "unexpected fixed b0 address")
                row = int(addr[1])
                self.bootstrap = single(self.users[ld], "escaped bootstrap")
                require(self.entry(self.bootstrap), "nonlocal bootstrap")
            else:
                ident = int(addr[1][1:])
                require(self.bootstrap is not None, "dynamic address before zero")
                row = 0
                if ident != self.bootstrap:
                    helper = ident
                    add = re.fullmatch(rf"add i32 (\d+), %{self.bootstrap}", self.defs.get(ident, ""))
                    require(add and self.entry(ident) and self.users[ident] == [ld]
                            and self.bootstrap < ident < ld, "shared or unknown b0 row arithmetic")
                    row = int(add[1])
                row += bias
                helpers.append(helper if helper is not None else ld)
            fields = []
            require(row < image.width // 4, "b0 row outside image")
            for ex in self.users[ld]:
                lane = re.fullmatch(re.escape(extract(ld, "?")).replace(r"\?", "([0-3])"),
                                    self.defs.get(ex, ""))
                require(lane and ex > ld, "unexpected b0 field consumer")
                word = row*4 + int(lane[1])
                require(image.populated & (1 << word) and fixed == (word == image.zero),
                        "b0 padding, wrong bootstrap or unexpected zero read")
                self.words.add(word)
                fields.append((ex, word))
            self.loads.append(Load(ld, fixed, helper, tuple(fields)))
        require(self.bootstrap is not None and None not in self.users[self.bootstrap]
                and sorted(self.users[self.bootstrap]) == sorted(helpers),
                "unexpected zero consumer")

    def entry(self, ident):
        return ident in self.pos and self.pos[ident][1] == 0

    def prediction(self, moves, width, bias=0):
        """Change only b0, plus a private row add if old row 0 moves."""
        require(set(moves) == self.words and len(set(moves.values())) == len(moves)
                and all(0 <= n < width for n in moves.values()), "invalid stage copies")
        lines = self.lines.copy()
        for i, a, b in zip(self.decls, declarations(self.image.width), declarations(width), strict=True):
            lines[i] = lines[i].replace(a, b)
        patches = {self.cb: annotation(self.raw, width)}
        inserts = {}
        for ld in self.loads:
            row = single({moves[word] // 4 for _, word in ld.fields}, "split tuple")
            for ident, word in ld.fields:
                patches[ident] = extract(ld.result, moves[word] % 4)
            if ld.fixed:
                patches[ld.result] = read(self.cb, row)
            elif ld.helper is not None:
                require(row >= bias, "negative row displacement")
                patches[ld.helper] = f"add i32 {row-bias}, %{self.bootstrap}"
            elif row != bias:
                require(row > bias, "bootstrap after a dynamic row")
                inserts[ld.result] = row - bias
                patches[ld.result] = read(self.cb, "$address")
        for v, op in patches.items():
            i, _ = self.pos[v]
            lines[i] = lines[i].replace(self.defs[v], op, 1)

        # One numbering space for unnamed blocks and instruction results,
        # including phi backedges and predecessor comments.
        boundaries = sorted(inserts)
        at = {self.pos[v][0]: v for v in inserts}

        def renumber(n):
            return n + bisect_right(boundaries, n)

        expected = lines[:self.start+1]
        for i in range(self.start+1, self.end):
            line = REF.sub(lambda m: f"%{renumber(int(m[1]))}", lines[i])
            line = re.sub(r"^; <label>:(\d+)", lambda m: f"; <label>:{renumber(int(m[1]))}", line)
            if i in at:
                v = at[i]
                helper = renumber(v)-1
                expected.append(f"%{helper} = add i32 {inserts[v]}, %{renumber(self.bootstrap)}")
                line = line.replace("$address", f"%{helper}")
            expected.append(line)
        return expected + lines[self.end:], len(boundaries)


def derive(images, demands):
    """Rank whole dynamic rows by size, stage and row. Zero travels alone."""
    ranked = []
    for stage, (image, used) in enumerate(zip(images, demands, strict=True)):
        require(image.zero in used and len(used) > 1 and
                all(0 <= i < image.width and image.populated & (1 << i) for i in used),
                "invalid demanded words")
        groups = defaultdict(list)
        for src in sorted(used):
            groups[16 if src == image.zero else src // 4].append(src)
        ranked.extend((-len(words), stage, row, words) for row, words in groups.items())
    moves = [{}, {}]
    free = [4] * 16
    for size, stage, _, words in sorted(ranked):
        slot = next((n for n, left in enumerate(free) if left >= -size), None)
        require(slot is not None, "joint root too large")
        for src in words:
            moves[stage][src] = slot * 4 + 4 - free[slot]
            free[slot] -= 1
    width = 4 * sum(n < 4 for n in free)
    require(width <= sum(s.width for s in images) <= 64, "invalid joint root size")
    return width, moves


def relative_layout(images, moves, width):
    """Reconstruct row permutations solely from the original SDK reads."""
    targets, anchors = [], []
    for img, stage in zip(images, moves, strict=True):
        rows = {src // 4: dst // 4 for src, dst in stage.items() if src != img.zero}
        require(all(rows[src // 4] == dst // 4 for src, dst in stage.items() if src != img.zero),
                "split relative row")
        anchors.append(rows.get(0))
        targets.append(set(rows.values()))
    for order in (anchors, anchors[::-1]):
        bins = list(dict.fromkeys([a for a in order if a is not None] + list(range(width // 4))))
        offsets = [bins.index(a) if a is not None else 0 for a in anchors]
        if all(all(bins.index(row) >= offset for row in group)
               for group, offset in zip(targets, offsets, strict=True)):
            return [{k: bins.index(v // 4)*4 + v % 4 for k, v in stage.items()}
                    for stage in moves], offsets
    raise ValueError("incompatible relative rows")


def compare(base, listing, moves, width, bias=0):
    expected, adds = base.prediction(moves, width, bias)
    image = Image(width, moves[base.image.zero], sum(1 << v for v in moves.values()))
    actual = Program(listing, image, bias)
    require(len(expected) == len(actual.lines), "unexpected decoded instruction or declaration count")
    for n, (want, got) in enumerate(zip(expected, actual.lines), 1):
        require(want == got, f"unexpected SDK listing change at line {n}")
    require(actual.words == set(moves.values()) and len(actual.loads) == len(base.loads),
            "incomplete assignment or changed b0 load count")
    return dict(b0_reads=len(base.loads), extracts=sum(len(ld.fields) for ld in base.loads),
                live_words=len(base.words), added_row_adds=adds, before_ssa=len(base.defs),
                after_ssa=len(actual.defs), moves=sorted(moves.items()))


def data_sources(observed):
    layout = seen.checked(observed/"layout.tsv", LAYOUT)
    seen.checked(observed/"settings.txt", PROFILE)
    events = json.loads(seen.checked(observed.parent/"layout-audit-01.json", EVENTS))["events"]
    sources = {}
    for row in csv.DictReader(layout.decode("ascii").splitlines(), delimiter="\t"):
        if row["form"] == "base":
            name = row["source"][:16]
            require(name not in sources, "ambiguous shader prefix")
            sources[name] = seen.decode(row)
    pairs = ["+".join(e["ids"]) for e in events if e["matched"] and not e["known_replacement"]
             and len(e["ids"]) == 2 and [sources[k]["stage"] for k in e["ids"]] == ["Ms", "Ps"]]
    require(len(set(pairs)) == len(pairs) == 20
            and sha256("\n".join(pairs).encode()).hexdigest() == COHORT, "wrong observed cohort")
    return sources, pairs


def receipt(text, expected):
    joint.sdk_log(text, "archived_inline_pairs")
    lines = [s for s in text.splitlines() if "inline-" in s]
    require(lines == expected + [f"inline-total checked={len(expected)//3} accepted={len(expected)//3}"],
            "missing, extra, reordered or incorrect inline claim")


def inventory(folder, pairs):
    expected = {f"{p.replace('+', '.')}.{tag}.{form}.dxil"
                for p in pairs for tag in TAGS for form in ("base", "packed")}
    items = {p.name: p for p in folder.iterdir()}
    require(items.keys() == expected, "incomplete or unexpected archive")
    identities = set()
    for p in items.values():
        st = p.stat()
        require(p.is_file() and not p.is_symlink() and st.st_nlink == 1
                and (st.st_dev, st.st_ino) not in identities, "aliased file")
        identities.add((st.st_dev, st.st_ino))


def dump(dxc, path, blob):
    r = subprocess.run([str(dxc), "-dumpbin", str(path)], capture_output=True, timeout=25)
    require(not r.returncode and not r.stderr and 0 < len(r.stdout) <= 32 << 20, "SDK dump failure")
    require(joint.read(path) == blob, "changed archive member")
    return r.stdout.decode("ascii")


def pair_audit(pair, sources, observed, folder, dxc, relative=False):
    from blake3 import blake3

    base, packed, hashes = [], [], {}
    charge = 0
    for name, tag in zip(pair.split("+"), TAGS, strict=True):
        meta = sources[name]
        image = local(meta)
        charge += meta["root"]
        parts = []
        for form in ("base", "packed"):
            path = folder / f"{pair.replace('+', '.')}.{tag}.{form}.dxil"
            blob = joint.read(path)
            if form == "base":
                require(blob == joint.read(observed / f"{name}.base.dxil")
                        and blake3(blob).hexdigest() == meta["module"], "unmatched base module")
            require(blob[4:20] == joint.dxbc_checksum(blob[20:]), "bad DXBC checksum")
            chunks = container(blob, tag == "ms")
            chunks.pop(b"DXIL")
            parts.append(chunks)
            hashes[f"{tag}.{form}"] = sha256(blob).hexdigest()
            text = dump(dxc, path, blob)
            if form == "base":
                base.append(Program(text, image))
            else:
                packed.append(text)
        require(parts[0] == parts[1], "signature, feature or PSV change")
    images = [s.image for s in base]
    width, moves = derive(images, [s.words for s in base])
    offsets = [0, 0]
    if relative:
        moves, offsets = relative_layout(images, moves, width)
    mw, pw = [s.width for s in images]
    expected = [f"inline-pair {pair} widths={mw},{pw} packed={width}"]
    stages = {}
    for i, tag in enumerate(TAGS):
        image = images[i]
        bias = offsets[i]
        stages[tag] = compare(base[i], packed[i], moves[i], width, bias)
        if relative:
            require(stages[tag]["added_row_adds"] == 0, "relative root inserted arithmetic")
        copy = ",".join(f"{k}:{v}" for k, v in stages[tag]["moves"])
        expected.append(f"inline-stage {pair} {tag} mask={image.populated:016x} "
                        f"zero={image.zero} moves={copy}")
        if relative:
            expected[-1] += f" bias={moves[i][image.zero]}:{bias}" if bias else " bias=none"
    return dict(**({"row_offsets": offsets} if relative else {}),
                pair=pair, widths=[mw, pw], packed=width, shrinks=width < mw + pw,
                ordinary_root=charge, proposed_root=charge-mw-pw+width,
                stages=stages, sha256=hashes), expected


def audit(folder, observed, dxc, relative=False):
    require(dxc.name.lower() == "dxc.exe", "SDK dxc.exe required")
    for name, digest in seen.SDK.items():
        seen.checked(dxc.parent/name, digest)
    sources, pairs = data_sources(observed)
    inventory(folder, pairs)
    log_path = folder.with_name(folder.name + ".log")
    raw = joint.read(log_path)
    log = raw.decode("utf-8")
    joint.sdk_log(log, "archived_inline_pairs")
    results, claims = [], []
    for pair in pairs:
        try:
            item, expected = pair_audit(pair, sources, observed, folder, dxc, relative)
        except ValueError as e:
            raise ValueError(f"{pair}: {e}") from e
        results.append(item)
        claims.extend(expected)
    receipt(log, claims)
    require(raw == joint.read(log_path), "changed log")
    inventory(folder, pairs)
    for item in results:
        for tag, digest in item["sha256"].items():
            path = folder / (item["pair"].replace("+", ".") + "." + tag + ".dxil")
            require(sha256(joint.read(path)).hexdigest() == digest, "changed cohort")
    stages = [stage for p in results for stage in p["stages"].values()]
    summary = dict(pairs=len(results), changed_width=sum(p["shrinks"] for p in results),
                   ordinary_words=sum(sum(p["widths"]) for p in results),
                   packed_words=sum(p["packed"] for p in results),
                   ordinary_root_sum=sum(p["ordinary_root"] for p in results),
                   proposed_root_sum=sum(p["proposed_root"] for p in results),
                   **{k: sum(stage[k] for stage in stages) for k in stages[0] if k != "moves"})
    return dict(scope="static unlinked ordinary MS+PS pairs, unweighted, no dispatch or timing",
                observed_layout=LAYOUT, observed_events=EVENTS, profile=PROFILE, cohort=COHORT,
                log_sha256=sha256(raw).hexdigest(), sdk=seen.SDK, summary=summary, pairs=results)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("observed", type=Path, help="pinned observed-01/loops-01 directory")
    parser.add_argument("--dxc", type=Path, default=shutil.which("dxc"))
    parser.add_argument("--relative", action="store_true", help="require exact per-stage row biases and no extra adds")
    parser.add_argument("--out", type=Path, help="fresh private JSON path")
    args = parser.parse_args()
    if not args.dxc:
        parser.error("SDK dxc not found")
    report = audit(args.archive.resolve(), args.observed.resolve(), args.dxc.resolve(), args.relative)
    if args.out:
        with args.out.open("x", encoding="utf-8") as out:
            json.dump(report, out, sort_keys=True, indent=2)
            out.write("\n")
    print(json.dumps(report["summary"], sort_keys=True))


if __name__ == "__main__":
    main()
