"""Independent path check for the 4d13 repeated mesh regions.

Input is a pair of private, SDK-validated archived_relocate_pixel dumps.
The control's exact mesh bytes are pinned. The verifier decodes the two
programs independently of the optimizer. It gives every SSA input to the
region an opaque symbol, enumerates all predicate outcomes and compares
exact expressions at every external use. No arithmetic simplification,
reassociation or numerical tolerance. Includes all issuing paths of each
read, even if the result is not consumed. Assumes defined input, immutable
SRVs, valid descriptors, no races and identical intrinsic semantics.
No claim about device scheduling, precision choices, occupancy or speed.
"""
import argparse
from collections import Counter, defaultdict
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import require

MESH = "4d13d75c51c8ffca.0fb6c60a7fb33330.12.ms.dxil"
PIN = "faf87d184cdf8c63b588fe5499f606ed685ece9be29d954919c2eb457d34f7fd"
READS = {"dx.op.rawBufferLoad.i32", "dx.op.rawBufferLoad.f32", "dx.op.sampleLevel.f32"}
DESCRIPTORS = {"dx.op.annotateHandle", "dx.op.createHandleFromHeap"}
ALLOWED = READS | {
    "binary", "compare", "select", "extract", "cast",
    "dx.op.tertiary.i32", "dx.op.tertiary.f32", "dx.op.unary.f32", "dx.op.binary.f32",
    "dx.op.annotateHandle", "dx.op.createHandleFromHeap",
}
START = 63
END = 79
# All entry operations including the four external phis precede the first
# predicate. Include them in the ordinary exact comparison in both arms.
PRELUDE = 90


def labels(op, shift):
    def label(n):
        if n > START:
            require(n >= END - shift, "side entrance or early exit")
            return n + shift
        return n

    if op.name == "term":
        return tuple(label(x) for x in op.traits)
    if op.name == "phi":
        return (op.traits[0], *(label(x) for x in op.traits[1:]))
    return op.traits


class Region:
    def __init__(self, ops, shift):
        self.end = END - shift
        blocks = defaultdict(list)
        for op in ops:
            blocks[op.block].append(op)
        require(sorted(blocks) == list(range(181-shift)), "unexpected block count")
        require(all(sum(op.name == "term" for op in row) == 1 and row[-1].name == "term"
                    for row in blocks.values()), "missing terminator")
        entry, exit_block = blocks[START], blocks[self.end]
        require(len(entry) > PRELUDE, "missing entry")
        split = next(i for i, op in enumerate(exit_block) if op.name != "phi")
        require(split == (8 if shift else 4), "missing exit merges")
        outside = ([op for op in ops if op.block < START] + entry[:PRELUDE]
                   + exit_block[split:] + [op for op in ops if op.block > self.end])
        self.before = {op.result: ("input", i) for i, op in enumerate(outside)
                       if op.result is not None and op.block <= START}
        self.after = {op.result: ("outside", i) for i, op in enumerate(outside)
                      if op.result is not None and op.block >= self.end}
        self.outside = [((op.block + (shift if op.block >= self.end else 0), op.name,
                          labels(op, shift), op.result is not None), op.args) for op in outside]
        self.blocks = {k: list(blocks[k]) for k in range(START, self.end+1)}
        self.blocks[START] = entry[PRELUDE:]
        self.blocks[self.end] = exit_block[:split]
        edges = defaultdict(set)
        for k, row in self.blocks.items():
            if k == self.end:
                continue
            br = row[-1]
            require(br.name == "term" and len(br.traits) == 1 + len(br.args) in (1, 2)
                    and all(k < dst <= self.end for dst in br.traits), "unsupported branch")
            for dst in br.traits:
                edges[dst].add(k)
        for k, row in self.blocks.items():
            require(edges[k] or k == START, "unreachable block")
            initial = True
            for op in row:
                if op.name == "phi":
                    pred = op.traits[1:]
                    require(initial and op.traits[0] == 4 and set(pred) == edges[k]
                            and len(pred) == len(edges[k]) == len(op.args),
                            "wrong merge predecessors")
                else:
                    initial = False
                    require(op.name == "term" or (op.name in ALLOWED and op.result is not None),
                            "unsupported operation in repeated region")

    def walk(self, intern, choices):
        assigned = dict(self.before)
        used, reads, work, issued = {}, Counter(), Counter(), {}
        seen = set()
        previous, k = None, START

        def symbol(arg):
            if not isinstance(arg, int):
                return ("constant", arg)
            require(arg in assigned, "use not defined on this path")
            return assigned[arg]

        while True:
            seen.add(k)
            for op in self.blocks[k]:
                if op.name == "term":
                    break
                require(isinstance(op.result, int) and op.result not in assigned,
                        "missing or duplicated value")
                work[op.name] += 1
                if op.name == "phi":
                    i = op.traits[1:].index(previous)
                    # The checked f32 merge selects one incoming value along this edge.
                    value = symbol(op.args[i])
                else:
                    key = (op.name, op.traits, tuple(map(symbol, op.args)))
                    value = ("term", intern.setdefault(key, len(intern)))
                    if op.name in READS:
                        reads[op.name, value] += 1
                    if op.name in READS or op.name in DESCRIPTORS:
                        issued[op.result] = op.name, value
                assigned[op.result] = value
            if k == self.end:
                break
            br = self.blocks[k][-1]
            pick = 0
            if br.args:
                test = symbol(br.args[0])
                if test not in choices:
                    return test, None
                used[test] = choices[test]
                pick = int(choices[test])
            previous, k = k, br.traits[pick]
        assigned.update(self.after)
        residual = [(meta, tuple(map(symbol, args))) for meta, args in self.outside]
        return None, (used, reads, work, residual, seen, issued)


def enumerate_paths(region, intern):
    todo = [{}]
    paths, visited = {}, set()
    while todo:
        state = todo.pop()
        missing, result = region.walk(intern, state)
        if result is None:
            require(len(state) < 5, "too many distinct predicates")
            todo.extend({**state, missing: choice} for choice in (False, True))
            continue
        used, reads, work, suffix, seen, issued = result
        require(used == state and frozenset(used.items()) not in paths, "ambiguous outcome")
        paths[frozenset(used.items())] = reads, work, suffix, issued
        visited |= seen
    require(visited == region.blocks.keys(), "branch was never visited")
    return paths


def activations(paths, order):
    """Preserve each handle's active lanes, including uniform heap lookups.

    Fingerprint a physical site by all paths on which it executes, keeping
    the expression it sees on each path. This rejects a broader read even
    if each scalar path individually sees exactly the same set of addresses.
    Only identical sites with the same activation and operands can coalesce.
    """
    sites = defaultdict(list)
    for i, path in enumerate(order):
        for site, (name, expr) in paths[path][3].items():
            sites[site].append((i, name, expr))
    return Counter(tuple(values) for values in sites.values())


def compare(a, b, *, same=False):
    require((a.abi, a.rows, a.deps, a.accesses) == (b.abi, b.rows, b.deps, b.accesses),
            "interface, declaration or export mismatch")
    intern = {}
    left = enumerate_paths(Region(a.ops, 0), intern)
    right = enumerate_paths(Region(b.ops, 0 if same else 8), intern)
    require(left.keys() == right.keys(), "different predicates, reachability or choices")
    stats = []
    for path, (reads, ops, outward, _) in left.items():
        other, counts, residual, _ = right[path]
        require(reads.keys() == other.keys() and not (other - reads), "read expression or issue path")
        require(all(name != "dx.op.sampleLevel.f32" for name, _ in reads-other), "missing sample")
        require(outward == residual, "changed value at external use or changed residual instructions")
        require(counts.total() <= ops.total(), "higher visited operation count")
        stats.append(dict(conditions=len(path), before=ops.total(), after=counts.total(),
                          removed_reads=(reads-other).total(),
                          original_reads=reads.total(), candidate_reads=other.total()))
    sites = activations(left, left)
    candidate_sites = activations(right, left)
    require(sites.keys() == candidate_sites.keys() and not (candidate_sites - sites),
            "different expression or execution paths at a descriptor or read")
    removed = Counter()
    for signature, n in (sites - candidate_sites).items():
        removed[signature[0][1]] += n
    return dict(paths=stats, predicates=len({k for p in left for k, _ in p}),
                removed_identical_sites=dict(removed),
                static_ops=[len(a.ops), len(b.ops)],
                static_reads=[sum(op.name in READS for op in s.ops) for s in (a, b)])


def load(folder):
    blob = (folder/MESH).read_bytes()
    require(0 < len(blob) < 4 << 20, "mesh size")
    log = folder.with_name(folder.name + ".log").read_text(encoding="utf-8-sig")
    require("test result: ok. 1 passed; 0 failed;" in log
            and "relocated 4d13d75c51c8ffca+0fb6c60a7fb33330 offset=12" in log, "SDK test missing")
    return sha256(blob).hexdigest(), dx.parse(blob, True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    before, a = load(args.control)
    after, b = load(args.candidate)
    require(before == PIN and after != before, "wrong archived control or unchanged candidate")
    report = compare(a, b)
    print(json.dumps(dict(sha256=[before, after], **report), indent=2))


if __name__ == "__main__":
    main()
