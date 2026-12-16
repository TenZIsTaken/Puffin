"""Independent static check of the paired compute wave selector trial.

python -IB scripts/translation_wave_selector.py CONTROL_DIR TRIAL_DIR [--out NEW.json]

Use private, SDK-validated <id>.base.dxil files. Check exactly the two
regions of the pinned adaptive control. For a participating invocation a
successful WaveAllTrue implies its own predicate is true. Check every such
exit locally, then force continuation even if the local predicate is true.
This covers any other participants without assuming a particular vote
outcome, active mask, wave width, or coupling between the two logical lanes.

The proof requires defined original inputs to the votes. Disabled carried
words may be arbitrary, including literal zero and all tested labels.
This does not validate a device, certify upstream float conversions, or
measure execution. Only counts and hashes are exported.
"""
import argparse
from collections import defaultdict
from dataclasses import dataclass, replace
from hashlib import sha256
import json
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_selector as scalar
from translation_selector import Op, dx, hot, num, require, word


CONTROL = "bf97ea3e95af38dac93e6e0fe6c84361c4996db4603c4bf8a606fff56eef1e78"
FILE = "be6ce5d849d51127.base.dxil"
NAME = "puffin.wave.select.0"
VOTE = "dx.op.waveAllTrue"
CALL = (0, 32768, 26)
TRUE = (4, 1, (3,))
GATES = 26
LABELS = set(range(24)) | {28, 29}


@dataclass(frozen=True)
class Lane:
    key: int
    enable: int
    primary: object
    aux: object


@dataclass(frozen=True)
class Region:
    head: int
    join: int
    carried: bool
    lanes: tuple
    gates: tuple
    tail: tuple
    phis: tuple


def gate(block, defs):
    """Recover both pending bits behind a single, local AllTrue input."""
    b, term = block[0].block, block[-1]
    claimed = set()

    def take(v, name, traits):
        op = defs.get(v)
        require(op and v not in claimed and op.block == b and (op.name, op.traits) == (name, traits),
                "missing, shared or foreign vote expression")
        claimed.add(v)
        return op.args

    root, = term.args
    code, predicate = take(root, VOTE, CALL)
    require(code == num(114), "wrong wave operation")
    steps = []
    for neg in take(predicate, "binary", (10,)):
        pending, one = take(neg, "binary", (12,))
        cmp, prior = take(pending, "binary", (10,))
        constant, key = take(cmp, "compare", (33,))
        require(one == TRUE and key in defs and prior in defs, "unknown vote inputs")
        steps.append((word(constant), key, prior, pending))
    require(len(steps) == 2 and len(claimed) == 8 and steps[0][0] == steps[1][0],
            "incomplete or mismatched lane tests")
    return steps, tuple(o for o in block[:-1] if o.result in claimed)


def inputs(head, carried, steps, phis, defs):
    lanes = []
    for i, (_, key, enable, _) in enumerate(steps):
        select = defs[key]
        require(select.block == head and select.name == "select" and not select.traits
                and select.args[2] == enable, "missing enabled key")
        masked, disabled, _ = select.args
        mask = defs.get(masked)
        require(mask and mask.block == head and mask.name == "binary" and mask.traits == (10,)
                and mask.args[0] == num(31) and mask.args[1] in defs,
                "unproved five-bit key")
        primary, aux = phis[2+i].args[0], phis[i].args[0]
        if carried:
            seed = defs.get(primary)
            require(disabled in defs and seed and seed.block == head and seed.name == "select"
                    and not seed.traits and seed.args[0] == num(0) and seed.args[1] in defs
                    and seed.args[2] == enable and aux in defs and defs[aux].block == head,
                    "wrong carried selector seeds")
        else:
            require(primary == aux == disabled == num(0), "first region must start at zero")
        lanes.append(Lane(key, enable, primary, aux))
    ids = [v for lane in lanes for v in (lane.enable, lane.key, lane.primary, lane.aux)
           if type(v) is int]
    require(len(ids) == len(set(ids)), "ambiguous input identities")
    return tuple(lanes)


def regions(ops):
    blocks, preds, defs = defaultdict(list), defaultdict(list), {}
    for op in ops:
        blocks[op.block].append(op)
        if op.result is not None:
            require(op.result >= 0 and op.result not in defs, "ambiguous SSA definition")
            defs[op.result] = op
        if op.name == "term":
            for t in op.traits:
                preds[t].append(op.block)
    joins = sorted({o.block for o in ops if o.name == "phi" and len(o.args) >= GATES+1})
    require(len(joins) == 2 and joins[0] >= 53 and joins[1] > joins[0]+53, "expected two ladders")
    found = []
    for position, join in enumerate(joins):
        head = join-53
        exits = tuple(range(join-1, head+GATES-1, -1))
        phis = tuple(blocks[join][:4])
        require(len(blocks[join]) > 4 and blocks[join][4].name != "phi"
                and sorted(preds[join]) == sorted(exits)
                and all(o.name == "phi" and o.traits == (3, *exits)
                        and len(o.args) == GATES+1 and o.result is not None for o in phis),
                "unexpected join, PHI type or input edge")
        tests, seen = [], set()
        for n in range(GATES):
            b, exit_block = head+n, exits[n]
            block = blocks[b]
            require(block and block[-1].name == "term" and block[-1].traits == (exit_block, b+1)
                    and preds[exit_block] == preds[b+1] == [b]
                    and blocks[exit_block] == [Op(exit_block, "term", (join,), (), None)],
                    "side entrance, exit or effect")
            steps, gate_ops = gate(block, defs)
            label = steps[0][0]
            require(label in LABELS-seen and (n or label == 0), "unexpected or duplicate label")
            seen.add(label)
            if n == 0:
                lanes = inputs(head, bool(position), steps, phis, defs)
                pending = [lane.enable for lane in lanes]
                body = gate_ops
            else:
                body = tuple(block[:-1])
                require(len(body) == 10 and all(o in gate_ops or o.name == "select" for o in body),
                        "extra operation inside continuation")
            for i, (_, key, prior, new) in enumerate(steps):
                require(key == lanes[i].key and prior == pending[i], "changed predicate chain")
                pending[i] = new
            require(body[-1].name == VOTE and body[-1].result == block[-1].args[0],
                    "unexpected vote position")
            tests.append((label, body))
        tail = blocks[head+GATES]
        require(len(tail) == 25 and tail[-1] == Op(head+GATES, "term", (join,), (), None),
                "unexpected default arm")
        found.append(Region(head, join, bool(position), lanes, tuple(tests), tuple(tail[:-1]), phis))
    return found


def inserted(region, array, table):
    """Emit an independent prediction with old PHI result identities."""
    require(len(table) == 32 and all(type(x) is int and 0 <= x < 1 << 32 for x in table),
            "invalid table")
    out = []
    aux = table[27]
    literal = (4, 3, (aux*2 if aux < 1 << 31 else (2**32-aux)*2+1,))

    def emit(name, traits, args, result=None):
        if result is None:
            result = -1-32*int(region.carried)-len(out)
        out.append(Op(region.head, name, traits, args, result))
        return result

    for i, lane in enumerate(region.lanes):
        index = lane.key
        if region.carried:
            index = emit("select", (), (lane.key, num(0), lane.enable))
        pointer = emit("gep", (0, array), (("symbol", NAME), num(0), index))
        primary = region.phis[i+2].result
        secondary = region.phis[i].result
        data = emit("load", (3, 3, 0), (pointer,), None if region.carried else primary)
        hit = emit("compare", (32,), (index, num(27)))
        extra = emit("select", (), (literal, num(0), hit), None if region.carried else secondary)
        if region.carried:
            emit("select", (), (data, lane.primary, lane.enable), primary)
            bits = emit("binary", (10,), (index, num(26)))
            residual = emit("compare", (32,), (bits, num(26)))
            emit("select", (), (extra, lane.aux, residual), secondary)
    return out


class Cases:
    """An integer bit set represents a Boolean over all state pairs.
    Each i32 is a partition mapping a word (or opaque seed) to its bit set.
    Distinct seed tokens prove passthrough for *all* simultaneous concrete
    substitutions, even when seeds alias, are zero or equal tested labels.
    """
    def __init__(self, region):
        states = [(True, n) for n in range(32)]
        # All equality tests are against labels in 0..31. One opaque class
        # suffices for every other disabled key. No opaque GEP is allowed.
        states += ([(False, n) for n in range(32)]+[(False, "other")]
                   if region.carried else [(False, 0)])
        self.n = len(states)**2
        self.all = (1 << self.n)-1
        self.env = {}
        self.keys = {lane.key for lane in region.lanes}
        for i, lane in enumerate(region.lanes):
            enabled = 0
            words = defaultdict(int)
            for pos in range(self.n):
                on, key = states[divmod(pos, len(states))[i]]
                words[key] |= 1 << pos
                if on:
                    enabled |= 1 << pos
            self.env[lane.enable] = enabled
            self.env[lane.key] = dict(words)
            if region.carried:
                self.env[lane.primary] = {0: enabled, ("seed", lane.primary): self.all ^ enabled}
                self.env[lane.aux] = {("seed", lane.aux): self.all}

    def boolean(self, v):
        value = self.all if v == TRUE else self.env.get(v)
        require(type(value) is int, "unknown Boolean")
        return value

    def words(self, v):
        if type(v) is tuple:
            return {word(v): self.all}
        value = self.env.get(v)
        require(type(value) is dict, "unknown or mistyped scalar")
        return value

    def run(self, ops, table=None):
        for op in ops:
            a = op.args
            require(op.result is not None and op.result not in self.env, "duplicate or void op")
            if op.name == "compare" and op.traits in ((32,), (33,)):
                literal, index = a if table is None else a[::-1]
                n = word(literal)
                require(n < 32 and (table is not None or index in self.keys),
                        "non-key test or unsupported label")
                result = self.words(index).get(n, 0)
                if op.traits == (33,):
                    result ^= self.all
            elif op.name == "binary" and op.traits == (10,) and table is not None:
                result = defaultdict(int)
                for k, mask in self.words(a[0]).items():
                    require(type(k) is int, "arithmetic on opaque state")
                    result[k & word(a[1])] |= mask
                result = dict(result)
            elif op.name == "binary" and op.traits in ((10,), (12,)):
                left, right = map(self.boolean, a)
                result = left & right if op.traits == (10,) else left ^ right
            elif op.name == "select" and not op.traits:
                yes, no, test = a
                enabled = self.boolean(test)
                result = defaultdict(int)
                for ref, bits in ((yes, enabled), (no, self.all ^ enabled)):
                    for k, mask in self.words(ref).items():
                        if mask & bits:
                            result[k] |= mask & bits
                result = dict(result)
            elif op.name == "gep" and table is not None:
                require(a[:2] == (("symbol", NAME), num(0)), "nonlocal address")
                indices = self.words(a[2])
                require(all(type(v) is int and 0 <= v < 32 for v in indices), "unsafe table index")
                result = ("pointer", indices)
            elif op.name == "load" and table is not None:
                kind, indices = self.env[a[0]]
                require(kind == "pointer", "unexpected read")
                result = defaultdict(int)
                for index, bits in indices.items():
                    result[table[index]] |= bits
                result = dict(result)
            else:
                raise ValueError("unexpected selector effect, access or arithmetic")
            self.env[op.result] = result


def prove(region, replacement, table):
    control, trial = Cases(region), Cases(region)
    trial.run(replacement, table)

    def edge(n, mask):
        for op in region.phis:
            original = control.words(op.args[n])
            actual = trial.words(op.result)
            for token, bits in original.items():
                require((bits & mask) == (bits & mask & actual.get(token, 0)),
                        "vote exit or carried value differs")

    permitted = 0
    pending = [control.boolean(lane.enable) for lane in region.lanes]
    for n, (label, body) in enumerate(region.gates):
        control.run(body[:-1])
        local = control.boolean(body[-1].args[1])
        for i, lane in enumerate(region.lanes):
            pending[i] &= ~control.words(lane.key).get(label, 0)
        require(local == control.all ^ (pending[0] | pending[1]), "bad local vote implication")
        # Regardless of other threads, a true wave result requires this
        # predicate locally. Check that edge and still take the false path.
        edge(n, local)
        permitted += local.bit_count()
    control.run(region.tail)
    edge(GATES, control.all)
    return dict(carried=region.carried, votes=GATES, logical_pairs=33*33,
                state_pairs=control.n, admissible_local_exits=permitted,
                forced_continuations=control.n, outputs=len(region.phis))


def compare_ops(before, after, array, table):
    sites = regions(before)
    extra, removed, proofs = {}, set(), []
    for site in sites:
        extra[site.head] = inserted(site, array, table)
        proofs.append(prove(site, extra[site.head], table))
        removed.update(site.gates[0][1])
        removed.update(site.phis)

    def label(b):
        require(not any(s.head < b < s.join for s in sites), "edge into eliminated region")
        return b-sum(s.join-s.head-1 for s in sites if b >= s.join)

    expected = []
    for op in before:
        if op in removed or any(s.head < op.block < s.join for s in sites):
            continue
        b = label(op.block)
        traits = op.traits
        if op.name == "term" and op.block in extra:
            expected.extend(replace(o, block=b) for o in extra[op.block])
            expected.append(Op(b, "term", (b+1,), (), None))
            continue
        if op.name == "term":
            traits = tuple(map(label, traits))
        elif op.name == "phi":
            traits = (traits[0], *map(label, traits[1:]))
        expected.append(replace(op, block=b, traits=traits))
    require(len(expected) == len(after), "unexpected operation count")
    require(all((o.result is None or o.result >= 0) and all(
        type(v) is not int or v >= 0 for v in o.args) for o in after), "invalid SSA index")
    try:
        for i, (a, b) in enumerate(zip(hot.model.normalized(expected),
                                       hot.model.normalized(after), strict=True)):
            require(a == b, f"unexpected operation, dependency or edge at {i}")
    except KeyError as error:
        raise ValueError("escaped removed operation or missing SSA definition") from error
    return dict(regions=proofs, original_blocks=before[-1].block+1, trial_blocks=after[-1].block+1,
                original_ops=len(before), trial_ops=len(after),
                votes_removed=sum(o.name == VOTE for o in before)-sum(o.name == VOTE for o in after),
                surviving_phi_edges=sum(len(o.args) for o in after if o.name == "phi"))


def abi(old, new):
    # Reuse the exact internal-array proof. Check the new name first and
    # adapt just its symbol record for that checker. Decode the actual body
    # and all symbol operands independently from the unmodified records.
    types, _, decl = dx.declarations(old)
    ordinal = len(decl[0])
    require(types[1] == (7, (1,)) and types[CALL[-1]] == (21, (0, 1, 3, 1))
            and dict(decl[-1])[VOTE] == (CALL[-1], 0, 1, 0, 2, *([0]*9)),
            "unexpected AllTrue declaration")
    symbols = new[14].copy()
    require(symbols[ordinal] == (1, (ordinal, *NAME.encode())), "wrong internal symbol")
    symbols[ordinal] = (1, (ordinal, *scalar.NAME.encode()))
    return scalar.abi(old, {**new, 14: symbols})


def compare(before, after):
    require(sha256(before).hexdigest() == CONTROL, "wrong adaptive control")
    try:
        original, old, ops = scalar.decode(before)
        candidate, new, trial = scalar.decode(after)
        require(original == candidate, "non-DXIL container change")
        array, table = abi(old, new)
        proof = compare_ops(ops, trial, array, table)
    except (KeyError, IndexError, TypeError, StopIteration, struct.error) as error:
        raise ValueError("unsupported wave selector module") from error
    return dict(scope="Static wave selector only. Requires defined original vote inputs. "
                "No driver or timing claims.", control_sha256=CONTROL,
                trial_sha256=sha256(after).hexdigest(), **proof)


def audit(control, trial):
    return compare(hot.joint.read(control/FILE), hot.joint.read(trial/FILE))


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("control", type=Path)
    parser.add_argument("trial", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    try:
        report = json.dumps(audit(args.control, args.trial), indent=2, sort_keys=True)
        if args.out:
            with args.out.open("x", encoding="utf-8") as stream:
                print(report, file=stream)
        else:
            print(report)
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
