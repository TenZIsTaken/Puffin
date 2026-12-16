"""Check the isolated adc5 mesh predicate change against a sealed control.

Pass the two observed_bindings output directories. Select the second
control with --record-address only if both sides use that switch. This
verifies the SDK-accepted modules and the static transformation on defined
inputs, not shader invocations, driver timing or gameplay performance.
"""
from collections import defaultdict
from dataclasses import replace
from hashlib import sha256
from pathlib import Path
import argparse
import json
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import Op, require
import translation_record_address as address

CONTROLS = {
    False: address.CONTROL,
    True: "1bcce0b138bd0a2ed4e135ce9726908d933e849f2189ea7128fdc01856aa16cf",
}
SETTINGS = {
    False: "881a4237ccc0541fffb47ab0a6954eb22572930472ab5e9f43994254895bb602",
    True: "b85b816e1a89dc8122faff72ca66183a288c34c93783e9dbc4d9ad4efad49e0a",
}
LAYOUT = "52b81ec28a915d34946b5d1f187bb6a2f69d3a2cfc81207893aac54254acb073"


FLAG = "LARP_MESH_PREDICATE=1"
# Float order, fast-math flags and zero guards differ in the last two loops.
SITES = {81: 12, 142: 12, 204: 6, 266: 6}
TRUE = (4,1,(3,))
FALSE = (4,1,(0,))
ZERO = (6,4,(0,))
AND, OR, XOR = (10,), (11,), (12,)
LEAF_OPS = {
    "binary": {(0,), (0,31), (1,), (1,31), (2,), (2,31), (8,), AND, OR},
    "compare": {(2,), (4,), (32,)},
    "cast": {(3,11), (4,11), (4,6)},
}
LEAF_CALLS = {
    "dx.op.binary.f32": (43, {35}),
    "dx.op.tertiary.f32": (39, {46}),
    "dx.op.unary.f32": (41, {7,29}),
    "dx.op.legacyF16ToF32": (50, {131}),
    "dx.op.tertiary.i32": (23, {51,52}),
}


class Graph:
    def __init__(self, ops):
        self.ops = ops
        self.defs, self.blocks = {}, defaultdict(list)
        self.users, self.pred = defaultdict(list), defaultdict(set)
        for op in ops:
            body = self.blocks[op.block]
            require(not body or body[-1].name != "term", "instruction after terminator")
            body.append(op)
            if op.result is not None:
                require(type(op.result) is int and op.result >= 0 and op.result not in self.defs,
                        "duplicate or invalid SSA result")
                self.defs[op.result] = op
            for arg in op.args:
                if type(arg) is int:
                    self.users[arg].append(op)
            if op.name == "term":
                require((len(op.traits),len(op.args)) in ((2,1),(1,0),(0,0))
                        and len(set(op.traits)) == len(op.traits), "invalid terminator")
                for target in op.traits:
                    self.pred[target].add(op.block)
        require(list(self.blocks) == list(range(len(self.blocks))) and
                all(body[-1].name == "term" for body in self.blocks.values())
                and self.pred.keys() <= self.blocks.keys() and self.users.keys() <= self.defs.keys()
                and self.reachable() == self.blocks.keys(), "unknown, incomplete or unreachable block")
        for op in ops:
            if op.name == "phi":
                require(len(op.traits)-1 == len(op.args) == len(self.pred[op.block])
                        and set(op.traits[1:]) == self.pred[op.block], "invalid phi edges")

    def reachable(self, cut=None, omit=None):
        pending, seen = [0], set()
        while pending:
            b = pending.pop()
            if b not in seen and b != omit:
                seen.add(b)
                pending.extend(k for k in self.blocks[b][-1].traits if cut != (b,k))
        return seen

    def false_edge(self, b, targets):
        term = self.blocks[b][-1]
        require(len(term.traits) == 2 and term.traits[1] == b+1
                and not self.reachable((b,b+1)).intersection(targets),
                "bypass of required false edge")
        op = self.defs[term.args[0]]
        require(op.block == b and op.name == "select" and not op.traits, "unrecognized branch condition")
        return op

    def sources(self, roots):
        """Reject implicit undef or loop-carried facts in reused conditions.

        Stop only at a component included in the actual raw load mask.
        Assume valid original memory, stable defined input bits and defined
        original arithmetic. Do not treat a fast-math result as a constant.
        """
        done, active, loads = set(), set(), set()
        def visit(v):
            if type(v) is not int:
                require(v[:2] in ((4,3),(6,4)) and len(v[2]) == 1, "undefined comparison input")
                return
            if v in done:
                return
            require(v not in active, "cyclic predicate dataflow")
            active.add(v)
            op = self.defs[v]
            if op.name == "extract":
                lane, = op.traits
                read = self.defs[op.args[0]]
                require(read.name == address.RAW and read.traits == (0,32768,32) and len(read.args) == 6
                        and all(type(v) is int or v[:2]==(4,3) for v in read.args[1:3])
                        and read.args[0] == address.num(139) and read.args[3] == (3,3,())
                        and read.args[5] == address.num(4) and 0 <= lane < 4,
                        "non-raw or unsupported predicate source")
                mask = dx.integer(read.args[4])
                require(mask in (1,3,7,15) and read.args[4] == (4,2,(mask*2,)) and mask & (1<<lane),
                        "undefined unmasked component")
                loads.add(read.result)
            else:
                if op.name in LEAF_CALLS:
                    sig, codes = LEAF_CALLS[op.name]
                    require(op.traits == (0,32768,sig) and address.literal(op.args[0]) in codes,
                            "unknown arithmetic source")
                    if op.name == "dx.op.tertiary.i32":
                        require(tuple(map(address.literal,op.args[:3])) in
                                ((51,16,0),(51,16,16),(52,1,2)), "unbounded bit field")
                elif op.name == "phi":
                    require(op.traits[0] == 4 and 1 <= len(op.args) <= 4, "unknown float join")
                else:
                    require(op.traits in LEAF_OPS.get(op.name,()), "unproved predicate source")
                    if op.name == "binary" and op.traits == (8,):
                        require(op.args[1] == address.num(16), "unbounded shift")
                for arg in op.args:
                    visit(arg)
            active.remove(v)
            done.add(v)
        for root in roots:
            visit(root)
        return len(loads)


def truth(graph, conditions, gate, kept, variables):
    """Evaluate the actual branch and gate instructions, including poison.

    X is strict in an earlier dominating branch, so a defined execution
    cannot carry a poison X here. Other inputs may be poison where masked
    by a select. Model LLVM bitwise operators strictly, without short circuit.
    """
    from itertools import product
    require(len(set(variables)) == len(variables) and all(type(v) is int for v in variables),
            "aliased or missing predicate")
    viable = defined = 0
    for values in product(*[(False,True) if i == 0 else (False,True,None)
                             for i in range(len(variables))]):
        env = {TRUE:True,FALSE:False,**dict(zip(variables,values))}
        def value(v):
            if v in env:
                return env[v]
            op = graph.defs[v]
            if op.name == "select":
                yes,no,test = op.args
                c = value(test)
                result = None if c is None else value(yes if c else no)
            else:
                require(op.name == "binary" and op.traits in (AND,OR,XOR), "unknown gate operation")
                a,b = map(value,op.args)
                result = None if None in (a,b) else {AND:a & b,OR:a | b,XOR:a ^ b}[op.traits]
            env[v] = result
            return result
        if all(value(branch) is False for branch in conditions):
            require(value(gate) is value(kept), "gate differs on reachable input")
            viable += 1
            defined += None not in values
    require(defined, "vacuous truth table")
    return viable,defined


def gates(graph, h):
    """Identify guards by their terminating uses, not transient SSA numbers."""
    first = graph.false_edge(h-4,{h,h+9,h+11,h+13})
    second = graph.false_edge(h-3,{h})
    inner, bypass, q = first.args
    zero, k, r = second.args
    sel = graph.defs[inner]
    require(bypass == TRUE and zero == FALSE and sel.name == "select"
            and not sel.traits and sel.args[0] == FALSE, "wrong outer guards")
    _,x,p = sel.args
    require(all(type(v) is int for v in (p,x,q,k,r)), "undef or literal guard input")
    for v, pred in ((q,1),(r,2),(k,32),(p,32)):
        op = graph.defs[v]
        require(op.name == "compare" and op.traits == (pred,), "wrong comparison")
    producer = graph.defs[x]
    strict = graph.blocks[producer.block][-1]
    require(len(strict.traits) == 2 and producer.block < h-4 and producer.name == "binary"
            and producer.traits == OR, "missing strict observation")
    branch = graph.defs[strict.args[0]]
    require(branch.name == "binary" and branch.traits == OR and x in branch.args,
            "X may be masked poison")
    # Removing both successors must disconnect the outer branch.
    require(h-4 not in graph.reachable(omit=producer.block), "earlier strict observation can be bypassed")
    loads = graph.sources((p,x,r,k))
    return (first.result,second.result),(x,p,q,k,r),loads


def vector(graph, h, start, count, gate):
    """Admit exactly three normalization components and nothing speculative."""
    before = graph.blocks[h-1]
    require(before[-1].traits == (h,) and graph.pred[h] == {h-1,h}
            and graph.blocks[h][-1].traits == (h+1,h), "ambiguous preheader or reentry")
    scale = before[-2]
    require(scale.name == "dx.op.unary.f32" and scale.args[0] == address.num(25),
            "unexpected scaling input")
    ops = graph.blocks[h][start:start+count]
    width = count//3
    require(count in (6,12) and len(ops) == count, "wrong vector length")
    source = set()
    for lane in range(3):
        segment = ops[lane*width:(lane+1)*width]
        mul, final = segment[0], segment[-1]
        require(mul.name == "binary" and mul.traits == ((2,) if width==4 else (2,31))
                and mul.args[0] == scale.result, "changed scale, multiplication or flags")
        x = mul.args[1]
        ext = graph.defs[x]
        require(ext.block == h-1 and ext.name == "extract" and ext.traits == (lane,),
                "component not invariant")
        source.add(ext.args[0])
        carry = mul.result
        if width == 4:
            test, clean = segment[1:3]
            require(test == Op(h,"compare",(1,),(x,ZERO),test.result)
                    and clean == Op(h,"select",(),(ZERO,mul.result,test.result),clean.result),
                    "lost component zero guard")
            carry = clean.result
        require(final == Op(h,"select",(),(carry,ZERO,gate),final.result),
                "changed component selection")
    require(len(source)==1, "different vector producers")
    sample = graph.defs[source.pop()]
    require(sample.block == h-1 and sample.name == "dx.op.sampleLevel.f32"
            and sample.args[0] == address.num(62) and len(sample.args)>=5
            and all(type(v) is int for v in sample.args[3:5]),"unexpected or undefined vector source")
    require(set(graph.users[gate]) == set(ops[width-1::width]), "gate escapes vector")
    return ops


def predict(ops, *, shared=True):
    """Construct the only permitted graph directly from the control."""
    graph = Graph(ops)
    removed, substitutions, moved, insert, proofs = set(), {}, set(), {}, {}
    for site,count in SITES.items():
        h = site if shared else site-2
        edges, variables, loads = gates(graph,h)
        x,p,q,k,r = variables
        checks = []
        for offset in (0,9,11,13):
            b = h+offset
            block = graph.blocks[b]
            starts = [i for i,op in enumerate(block)
                      if op.name == "binary" and op.traits == XOR and op.args == (x,TRUE)]
            require(len(starts)==1,"missing or repeated inversion")
            i, = starts
            inv, common = block[i:i+2]
            require(common == Op(b,"binary",OR,(p,inv.result),common.result), "not the same predicate")
            if offset == 0:
                choose,merge,gate = block[i+2:i+5]
                require(choose == Op(b,"select",(),(FALSE,common.result,k),choose.result)
                        and merge == Op(b,"select",(),(common.result,choose.result,r),merge.result)
                        and gate.args[1] == merge.result, "unknown self-loop predicate")
                nodes = [inv,common,choose,merge,gate]
                changed = [gate]
                group = vector(graph,h,i+5,count,gate.result)
                insert[h-1] = [replace(o,block=h-1) for o in group]
                moved.update(o.result for o in group)
            else:
                changed = graph.users[common.result]
                require(len(changed) == (2 if offset==13 else 1)
                        and changed[0] == block[i+2] and all(g.block == b and g.args[1] == common.result
                                                              for g in changed), "unexpected arm predicate")
                nodes = [inv,common,*changed]
            for gate in changed:
                kept = gate.args[0]
                condition = graph.defs[kept]
                require(gate.name == "binary" and gate.traits == AND and condition.name == "compare"
                        and condition.block == (b if offset else h-1)
                        and condition.traits in ((2,),(4,)), "nonlocal retained test")
                users = graph.users[gate.result]
                require(len(users) == (1 if offset else 3) and all(
                    u.block==b and u.name=="select" and u.args[2]==gate.result for u in users),
                    "replaced predicate has other consumers")
                checks.append(truth(graph,edges[:1] if offset else edges,gate.result,kept,
                                    (*(variables[:3] if offset else variables),kept)))
                substitutions[gate.result] = kept
            for op in nodes:
                require(op.result not in removed and op.result is not None, "overlapping predicate")
                removed.add(op.result)
        proofs[h] = dict(predicate_loads=loads, moved=count, gates=len(checks),
                         feasible_defined=sum(v[1] for v in checks), feasible_with_poison=sum(v[0] for v in checks))
    require(len(removed) == 15*len(SITES) and len(moved) == sum(SITES.values())
            and len(substitutions) == 5*len(SITES) and not moved.intersection(removed),
            "incomplete predicate coverage")
    staged = []
    changed_uses = 0
    for op in ops:
        if op.name == "term" and op.block in insert:
            staged.extend(insert[op.block])
        if op.result not in removed and op.result not in moved:
            staged.append(op)
    projected = []
    for op in staged:
        args = tuple(substitutions.get(v,v) for v in op.args)
        require(not removed.intersection(args),"deleted definition escapes predicate")
        changed_uses += sum(a != b for a,b in zip(op.args,args,strict=True))
        projected.append(replace(op,args=args))
    require(changed_uses == 7*len(SITES), "missing or extra selector use")
    return projected,proofs


def normal(ops):
    """Canonical identities preserve both operands and predecessor ordering."""
    ids = {o.result:i for i,o in enumerate(ops) if o.result is not None}
    for i,op in enumerate(ops):
        args = []
        for arg in op.args:
            if type(arg) is int:
                require(arg in ids and (op.name=="phi" or ids[arg]<i), "invalid SSA reference")
                arg = ids[arg]
            args.append(arg)
        yield op.block, op.name, op.traits, tuple(args), op.result is not None


def compare(control,trial, *, shared=True):
    require((control.abi,control.deps,control.rows,control.accesses) ==
            (trial.abi,trial.deps,trial.rows,trial.accesses), "mesh ABI or output access changed")
    # Acyclic local SSA uses are required before interpreting booleans.
    # Only incoming phi edges may point forward in the decoded stream.
    for _ in normal(control.ops):
        pass
    expected,proofs = predict(control.ops, shared=shared)
    require(len(expected)==len(trial.ops), "unexpected operation count")
    Graph(trial.ops)
    for i,(left,right) in enumerate(zip(normal(expected),normal(trial.ops),strict=True)):
        require(left==right,f"unrelated operation or dependency at instruction {i} in block {left[0]}")
    return dict(original=len(control.ops),candidate_ops=len(trial.ops),removed=len(control.ops)-len(trial.ops),
                moved=sum(SITES.values()),rewired_selects=7*len(SITES),heads=proofs,
                raw_reads=sum(o.name==address.RAW for o in trial.ops),
                unchanged_phi_edges=sum(len(o.args) for o in trial.ops if o.name=="phi"))


def receipt(directory, blob):
    from blake3 import blake3
    layout = (directory/"layout.tsv").read_text(encoding="ascii").splitlines()
    require(layout and layout[0].startswith("source\tform\tstage\tmodule\t"), "layout header")
    rows = [line.split("\t") for line in layout[1:] if line.startswith(address.NAME[:16])]
    base = [r for r in rows if r[1:3] == ["base","Ms"]]
    require(len(base) == 1 and base[0][3] == blake3(blob).hexdigest(), "SDK module or form mismatch")
    stable = "\t".join(base[0][:3]+base[0][4:]).encode("ascii")
    require(sha256(stable).hexdigest() == LAYOUT, "different source or root layout")
    log = directory.with_suffix(".log").read_text(encoding="utf-8-sig")
    checks = re.findall(r"^observed bindings sources=(\d+) validated=(\d+)$",log,re.M)
    require(len(checks) == 1 and int(checks[0][1]) == len(layout)-1
            and int(checks[0][0]) == len({row.split("\t")[0] for row in layout[1:]})
            and log.count("observed_bindings ... ok") == log.count("test result:") == 1
            and "test result: ok. 1 passed; 0 failed;" in log and not (directory/"declined.txt").read_bytes(),
            "absent or incomplete SDK verification")


def modules(before, after):
    """All physical signatures and every non-body record must survive."""
    a,b = [dx.container(blob,True) for blob in (before,after)]
    require(a.keys() == b.keys() and all(a[k] == b[k] for k in a if k != b"DXIL"),
            "changed container sections")
    old,new = [dx.records(parts[b"DXIL"][24:]) for parts in (a,b)]
    require(old.keys() == new.keys() and all(old[k] == new[k] for k in old if k != 12),
            "changed declarations, types, values or metadata")
    return dx.parse(before,True), dx.parse(after,True)


def audit(control, trial, record_address=False):
    original, candidate = [(d/address.NAME).read_bytes() for d in (control, trial)]
    require(sha256(original).hexdigest() == CONTROLS[record_address], "unrecognized adc5 control")
    settings = (control/"settings.txt").read_bytes()
    require(sha256(settings).hexdigest() == SETTINGS[record_address], "unexpected control switches")
    flags = (trial/"settings.txt").read_text(encoding="ascii").splitlines()
    require(sorted(flags) == sorted([*settings.decode("ascii").splitlines(), FLAG]),
            "extra, missing or repeated switches")
    receipt(control,original)
    receipt(trial,candidate)
    report = compare(*modules(original,candidate))
    return dict(scope="adc5 mesh predicate only on defined original inputs",score=False,
                control=CONTROLS[record_address], candidate=sha256(candidate).hexdigest(),
                record_address=record_address, **report)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__,allow_abbrev=False)
    cli.add_argument("control",type=Path)
    cli.add_argument("trial",type=Path)
    cli.add_argument("--record-address",action="store_true")
    cli.add_argument("--out",type=Path)
    args = cli.parse_args()
    try:
        report = json.dumps(audit(args.control,args.trial,args.record_address),indent=2,sort_keys=True)
        if args.out:
            with args.out.open("x",encoding="ascii") as out:
                print(report,file=out)
        print(report)
    except (OSError, ValueError, TypeError, KeyError, IndexError) as exc:
        cli.error(str(exc))
