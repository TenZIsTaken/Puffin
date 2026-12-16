"""Check the 4d13 packed index cursor against the observed adaptive control.

Usage: python -IB scripts/translation_packed_cursor.py CONTROL TRIAL [--out NEW.json]

The proof requires a valid, immutable raw SRV for each original dynamic
read, or a defined null/out-of-bounds response. It does not treat an
invalid descriptor, racing write or undefined input as a stable value.
No device work, index distribution estimates or timing claims.
"""
import argparse
from collections import Counter
from dataclasses import dataclass, replace
from hashlib import sha256
import json
from pathlib import Path
import re
import sys

sys.path.insert(0,str(Path(__file__).resolve().parent))
import translation_mesh_predicate as mesh
from translation_mesh_link_audit import Op, require
from translation_record_address import counters, literal, num, RAW, UM

SOURCE = "4d13d75c51c8ffca"
NAME = SOURCE+".base.dxil"
CONTROL = "cff2b171a9e3d744bcb22e906409f55094cdfe5dfae27b344e8e3c67a1a4a4a4"
LAYOUT = "aa87b0a5a42dbcf3877b05c9d0874ebb3d8c2a9c45185eeeecaf485e0886a87a"
FLAG = "LARP_PACKED_CURSOR=1"
SITES = {83:24,105:4,119:64,141:44}
MASK = (4,3,(9,))  # encoded -4
LIMIT = 0x7fffffc0
FALSE = (4,1,(0,))
PURE_CALLS = {
    UM: {40}, RAW: {139}, "dx.op.binary.f32": {35,36},
    "dx.op.unary.f32": {6,7,24,25}, "dx.op.tertiary.f32": {46}, "dx.op.tertiary.i32": {52},
}
CALLS = {
    **PURE_CALLS, "dx.op.unary.f32": {6,7,12,13,21,22,23,24,25,26,29},
    "dx.op.tertiary.i32": {49,51,52}, "dx.op.binaryWithTwoOuts.i32": {42},
    "dx.op.legacyF32ToF16": {130}, "dx.op.legacyF16ToF32": {131},
    "dx.op.annotateHandle": {216}, "dx.op.createHandleFromHeap": {218},
    "dx.op.createHandleFromBinding": {217}, "dx.op.rawBufferLoad.i32": {139},
    "dx.op.cbufferLoadLegacy.i32": {59}, "dx.op.sampleLevel.f32": {62},
    "dx.op.bufferLoad.f32": {68}, "dx.op.waveReadLaneFirst.i32": {118},
    "dx.op.flattenedThreadIdInGroup.i32": {96}, "dx.op.groupId.i32": {94},
    "dx.op.barrier": {80}, "dx.op.setMeshOutputCounts": {168},
    "dx.op.emitIndices": {169}, "dx.op.storeVertexOutput.f32": {171},
    "dx.op.storeVertexOutput.i32": {171},
}


def operation(op, name, traits, *args):
    require(op.result is not None and (op.name,op.traits,op.args) == (name,traits,args),
            f"unexpected {name} operands or flags in block {op.block}")
    return op.result


def binary(op, opcode, left, right):
    return operation(op,"binary",(opcode,),left,right)


def checked_graph(ops):
    """Validate operand availability on the actual incoming edge of each phi."""
    g = mesh.Graph(ops)
    dom = {b:set(g.blocks) if b else {0} for b in g.blocks}
    require(not g.pred[0], "entry is cyclic")
    changed = True
    while changed:
        changed = False
        for b in list(g.blocks)[1:]:
            common = set.intersection(*(dom[p] for p in g.pred[b]))
            here = common | {b}
            if here != dom[b]:
                changed = True
                dom[b] = here
    assigned = set()
    for body in g.blocks.values():
        leading = True
        for op in body:
            if op.name=="phi":
                require(leading, "late phi")
            else:
                leading = False
            for i,v in enumerate(op.args):
                if type(v) is not int:
                    continue
                source = op.traits[i+1] if op.name=="phi" else op.block
                require(g.defs[v].block in dom[source] and (op.name=="phi" or v in assigned),
                        "use precedes a definition or bypasses a required edge")
            if op.result is not None:
                assigned.add(op.result)
    return g


def memory(stage):
    """No resource writes anywhere. Recover the exact group-shared row source.

    The only stores target an internal array of six i32 values. Every
    thread executes the same barrier after the unique leader writes them.
    The original full-width row input is the fifth shared DWORD.
    """
    g = checked_graph(stage.ops)
    types = [x for x in stage.abi[4] if x[0] not in (1,19)]
    require(stage.abi[3][0]==(("lds",59,14,None,0,3,0),)
            and types[59]==(11,(6,3)) and types[3]==(7,(32,)), "unknown TGSM allocation")
    branch = g.blocks[0][-1]
    require(branch.traits==(1,2) and g.pred[1]=={0} and g.pred[2]=={0,1}
            and g.blocks[1][-1].traits==(2,), "leader bypass")
    leader = g.defs[branch.args[0]]
    flat = g.defs[leader.args[0]]
    operation(leader,"compare",(32,),flat.result,num(0))
    operation(flat,"dx.op.flattenedThreadIdInGroup.i32",(0,32768,13),num(96))
    stores,loads,barriers = [],[],[]
    for op in stage.ops:
        if op.name in ("binary","extract","compare","select","phi","cast","term","gep"):
            continue
        if op.name in ("store","load"):
            is_store = op.name=="store"
            entries = stores if is_store else loads
            require(op.block==(1 if is_store else 2) and op.traits==((3,0) if is_store else (3,3,0)),
                    "unknown shared access")
            ptr = g.defs[op.args[0]]
            operation(ptr,"gep",(0,59),("symbol","lds"),num(0),num(len(entries)))
            entries.append(op)
            continue
        require(op.name in CALLS and literal(op.args[0]) in CALLS[op.name],"unrecognized shader effect")
        if op.name=="dx.op.annotateHandle":
            require(literal(op.args[2][2][0]) in (1,2,10,11,13,14),"unrecognized or writable view")
        if op.name=="dx.op.barrier":
            barriers.append(op)
    require(barriers==[Op(2,"dx.op.barrier",(0,32768,61),(num(80),num(9)),None)]
            and barriers[0]==g.blocks[2][0] and len(stores)==len(loads)==6, "unsynchronized TGSM source")
    bits = g.defs[stores[4].args[1]]
    scalar = g.defs[bits.args[0]]
    raw = g.defs[scalar.args[0]]
    operation(bits,"cast",(3,11),scalar.result)
    operation(scalar,"extract",(0,),raw.result)
    operation(raw,RAW,(0,32768,32),num(139),raw.args[1],raw.args[2],(3,3,()),(4,2,(2,)),num(4))
    for h in SITES:
        add = next(o for o in g.blocks[h] if o.name!="phi")
        record_base = g.defs[g.blocks[h][g.blocks[h].index(add)+2].args[0]]
        row = g.defs[record_base.args[0]]
        integer = g.defs[row.args[0]]
        fp = g.defs[integer.args[0]]
        operation(integer,"cast",(3,11),fp.result)
        operation(fp,"cast",(4,11),loads[4].result)
    return dict(lds_words=6,row_word=4,barriers=1,resource_writes=0)


def user_words(g, handle, packed):
    """Track the actual heap and bias words back to the same b0 load.

    User rows have a dynamic bootstrap. Preserve it as an operand and
    establish its identity, without constant-folding its value.
    """
    defs = g.defs
    def view(v, kind, span):
        initial = defs[v].args[1]
        operation(defs[v],"dx.op.annotateHandle",(0,32768,19),num(216),initial,
                  (7,7,(num(kind),num(span))))
        return defs[initial]

    def word(v, lane, row):
        read = defs[defs[v].args[0]]
        operation(defs[v],"extract",(lane,),read.result)
        _,cb,which = read.args
        operation(read,"dx.op.cbufferLoadLegacy.i32",(0,32768,21),num(59),cb,which)
        anchor = defs[which].args[1]
        binary(defs[which],0,num(row),anchor)
        return cb,anchor

    heap = view(handle,11,0)
    selector = heap.args[1]
    operation(heap,"dx.op.createHandleFromHeap",(0,32768,30),num(218),selector,FALSE,FALSE)
    cb,anchor = word(selector,0,2)
    require((cb,anchor) == word(packed,1,1), "bias and heap selector disagree on user buffer")
    base = defs[anchor].args[0]
    operation(defs[anchor],"extract",(0,),base)
    operation(defs[base],"dx.op.cbufferLoadLegacy.i32",(0,32768,21),num(59),cb,num(1))
    binding = view(cb,13,48)
    operation(binding,"dx.op.createHandleFromBinding",(0,32768,17),num(217),
              (7,8,(num(0),num(0),num(0),(4,2,(4,)))),num(0),FALSE)


def region(g, h):
    """Recover the two recurrences and exclude any alternate entry or effect."""
    clock,index = g.blocks[h][:2]
    tail = clock.traits[-1]
    require(h < tail and g.blocks[h-1][-1].traits == (h,), "invalid control preheader")
    require(index.result == counters(g.blocks,h,tail,g.defs), "wrong step")
    for b in range(h,tail+1):
        body = g.blocks[b]
        if b < tail:
            require(body[-1].traits and all(b < target <= tail for target in body[-1].traits),
                    "early exit, nested loop or side entry")
        for op in body[:-1]:
            require(op.result is not None and (op.name in {"binary","cast","compare","select","extract","phi"}
                    or (op.name in PURE_CALLS and literal(op.args[0]) in PURE_CALLS[op.name])),
                    "unrecognized loop effect, synchronization, vote or access")
    old_tick = g.defs[clock.args[1]]
    step = g.defs[index.args[1]]
    test = g.defs[g.blocks[tail][-1].args[0]]
    eq, watchdog = [g.defs[v] for v in test.args]
    require(eq.block == tail and type(eq.args[1]) is int and g.defs[eq.args[1]].block < h,
            "dynamic stop count inside loop")
    operation(eq,"compare",(32,),step.result,eq.args[1])
    require(g.users[clock.result] == [old_tick]
            and Counter(g.users[old_tick.result]) == Counter([clock,watchdog]),
            "the old clock is observable")
    return tail,old_tick,watchdog


@dataclass
class Site:
    head: int
    offset: int
    tail: int
    start: int
    tick: Op
    watchdog: Op
    domain: tuple


def inspect(g,h):
    tail,tick,watchdog = region(g,h)
    body = g.blocks[h]
    start = next(i for i,op in enumerate(body) if op.name!="phi")
    p = body[start:start+17]
    index = body[1].result
    # Recover the complete published DWORD address including wrapping and
    # the clamp. No assumption that a requested byte defines a valid word.
    binary(p[0],10,index,MASK)
    off = literal(p[1].args[1])
    binary(p[1],0,p[0].result,num(off))
    base = p[2].args[0]
    binary(p[2],0,base,p[1].result)
    packed = p[3].args[0]
    binary(p[3],8,packed,num(24))
    bias = binary(p[4],10,p[3].result,num(12))
    maximum = binary(p[5],1,num(LIMIT),bias)
    clamped = operation(p[6],UM,(0,32768,26),num(40),p[2].result,maximum)
    addr = binary(p[7],0,clamped,bias)
    handle = p[8].args[1]
    load = operation(p[8],RAW,(0,32768,32),num(139),handle,addr,(3,3,()),(4,2,(2,)),num(4))
    elt = operation(p[9],"extract",(0,),load)
    raw = operation(p[10],"cast",(3,11),elt)
    low = binary(p[11],10,index,num(3))
    bits = binary(p[12],7,low,num(3))
    flagged = binary(p[13],11,bits,num(0x80000))
    shift = binary(p[14],10,flagged,num(31))
    byte = binary(p[15],8,raw,shift)
    selected = binary(p[16],10,byte,num(255))
    binary(body[start+17],2,selected,num(60))
    require(g.users[selected]==[body[start+17]],"missing or shared index consumer")
    # All rewritten definitions, including the old word, are private
    # to this selector. They may not reach another user, even via a phi.
    nonlinear = {2:[p[6]],4:[p[5],p[7]],10:[p[15]]}
    for i,o in enumerate(p[:16]):
        expected = nonlinear.get(i,[p[i+1]])
        require(g.users[o.result] == expected,"packed decode value escapes")
    domain = (base,packed,handle)
    for v in domain:
        owner = g.defs[v].block
        require(owner < h and h not in g.reachable(omit=owner), "loop-variant packed source")
    row = g.defs[base].args[0]
    binary(g.defs[base],2,row,num(912))
    source = g.defs[row].args[0]
    binary(g.defs[row],8,source,num(16))
    require(type(source) is int and g.defs[source].name=="cast" and g.defs[source].traits==(3,11),
            "unknown record number")
    user_words(g,handle,packed)
    return Site(h,off,tail,start,tick,watchdog,domain)


def semantics(offset):
    """Symbolic induction, for every possible trip prefix and bias.

    After j active trips the original two counters are both j. Each
    branch compares j+1 to the unchanged stop count and to 256. A stop
    count of zero or greater than 256 cannot evade the watchdog.
    Keep the row (a 16-bit quantity) symbolic. All four biases are
    enumerated. Bound each affine expression using its two endpoints.
    """
    require(offset in SITES.values(), "unsupported offset")
    last = 0
    for bias in (0,4,8,12):
        carried = None
        fetches = 0
        for i in range(256):
            # A token for bit n of the exact DWORD returned by the raw
            # SRV. Null, OOB, short data and arbitrary float bit patterns
            # are covered without assuming a leading or trailing byte.
            delta = (i & ~3)+offset
            upper = 65535*912+delta
            require(0<=delta<=upper<=LIMIT-bias and delta%4==0,"wrapping or misaligned offset")
            last = max(last,upper+bias+3)
            result = tuple((delta+bias,bit) for bit in range(32))
            start = (((i&3)<<3) | 0x80000) & 31
            needed = result[start:start+8]
            if i%4 == 0:
                carried = result
                fetches += 1
            require(carried[:8] == needed and fetches==(i+4)//4,
                    "wrong byte, stale word or speculative refill")
            carried = carried[8:]+(None,)*8
    return dict(prefixes=256,biases=4,byte_cases=1024,bits_per_byte=8,
                last_possible_byte=last,maximum_trips=256,maximum_refills=64)


def predict(control):
    """Reconstruct the unique permitted program. All phis with a split
    predecessor must name Decode, while all original successors target H.
    """
    graph = checked_graph(control)
    sites = {}
    for h,body in graph.blocks.items():
        ops = [o for o in body if o.name!="phi"]
        if len(body)-len(ops)>=2 and ops and ops[0].name=="binary" and ops[0].args[-1]==MASK:
            sites[h] = inspect(graph,h)
    require({h:s.offset for h,s in sites.items()} == SITES and len({s.domain for s in sites.values()})==1,
            "wrong source or incomplete packed loop coverage")
    require(all(a.tail<b.head for a,b in zip(sites.values(),list(sites.values())[1:])),
            "overlapping loops")

    def label(b):
        return b+2*sum(h<b for h in sites)

    output = []
    new = max(graph.defs)+1
    patches = {}
    for b,body in graph.blocks.items():
        target = label(b)
        if b in sites:
            site = sites[b]
            at = site.start
            clock,index = body[:2]
            for phi in body[:at]:
                output.append(replace(phi,block=target,traits=(phi.traits[0],*map(label,phi.traits[1:]))))
            prefix = body[at:at+17]
            low = prefix[11]
            test,word = new,new+1
            new += 2
            fetch,decode = target+1,target+2
            output.extend([replace(low,block=target),
                           Op(target,"compare",(32,),(low.result,num(0)),test),
                           Op(target,"term",(fetch,decode),(test,),None)])
            output.extend(replace(o,block=fetch) for o in prefix[:11])
            output.extend([Op(fetch,"term",(decode,),(),None),
                           Op(decode,"phi",(3,target,fetch),(clock.result,prefix[10].result),word),
                           replace(prefix[16],block=decode,args=(word,num(255)))])
            body = body[at+17:]
            target = decode
            patches[site.tick.result] = replace(site.tick,traits=(8,),args=(word,num(8)))
            patches[site.watchdog.result] = replace(site.watchdog,args=(index.args[1],num(256)))
        for op in body:
            op = patches.get(op.result,op)
            traits = op.traits
            if op.name=="term":
                traits = tuple(map(label,traits))
            elif op.name=="phi":
                traits = (traits[0],*(label(p)+(2 if p in sites else 0) for p in traits[1:]))
            output.append(replace(op,block=target,traits=traits))
    return output,sites


def compare(control,trial):
    require((control.abi,control.deps,control.rows,control.accesses) ==
            (trial.abi,trial.deps,trial.rows,trial.accesses),"changed mesh ABI or exports")
    expected,sites = predict(control.ops)
    require(len(expected)==len(trial.ops),"different instruction count")
    checked_graph(trial.ops)
    for i,(a,b) in enumerate(zip(mesh.normal(expected),mesh.normal(trial.ops),strict=True)):
        require(a==b,f"unexpected instruction, block, dependency or flag at op {i}, expected block {a[0]}")
    return dict(original_ops=len(control.ops),candidate_ops=len(trial.ops),
                index_reads_per_active_loop="n to ceil(n/4) for n = 1..256",
                original_blocks=control.ops[-1].block+1,candidate_blocks=trial.ops[-1].block+1,
                original_values=sum(o.result is not None for o in control.ops),
                candidate_values=sum(o.result is not None for o in trial.ops),
                retained_raw_f32_sites=sum(o.name==RAW for o in trial.ops),
                loops=[dict(head=h,tail=s.tail,k=s.offset,**semantics(s.offset)) for h,s in sites.items()])


def verify(directory,blob):
    from blake3 import blake3
    lines = (directory/"layout.tsv").read_text(encoding="ascii").splitlines()
    require(lines[0].startswith("source\tform\tstage\tmodule\t"),"layout columns")
    rows = [row.split("\t") for row in lines[1:]]
    base = [r for r in rows if r[0].startswith(SOURCE) and r[1:3]==["base","Ms"]]
    require(len(base)==1 and base[0][3]==blake3(blob).hexdigest(),"wrong SDK program")
    stable = "\t".join(base[0][:3]+base[0][4:]).encode("ascii")
    require(sha256(stable).hexdigest()==LAYOUT, "source or root layout drift")
    log = directory.with_suffix(".log").read_text(encoding="utf-8-sig")
    records = re.findall(r"^observed bindings sources=(\d+) validated=(\d+)$",log,re.M)
    require(records==[(str(len({r[0] for r in rows})),str(len(rows)))]
            and log.count("observed_bindings ... ok")==log.count("test result:")==1
            and "test result: ok. 1 passed; 0 failed;" in log and not (directory/"declined.txt").read_bytes(),
            "incomplete SDK acceptance")


def audit(control,trial):
    original,candidate = [(d/NAME).read_bytes() for d in (control,trial)]
    require(sha256(original).hexdigest()==CONTROL,"unrecognized 4d13 control")
    settings = (control/"settings.txt").read_bytes()
    require(sha256(settings).hexdigest()==mesh.SETTINGS[False], "unrecognized control profile")
    flags = (trial/"settings.txt").read_text(encoding="ascii").splitlines()
    require(sorted(flags)==sorted([*settings.decode("ascii").splitlines(),FLAG]),
            "extra, missing or repeated options")
    verify(control,original)
    verify(trial,candidate)
    require(original!=candidate,"cursor left 4d13 unchanged")
    before,after = mesh.modules(original,candidate)
    return dict(scope="4d13 cursor on defined immutable SRV reads",score=False,
                control=CONTROL,candidate=sha256(candidate).hexdigest(),**compare(before,after),
                shared_input=memory(before))


def main():
    cli = argparse.ArgumentParser(description=__doc__,allow_abbrev=False)
    cli.add_argument("control",type=Path)
    cli.add_argument("trial",type=Path)
    cli.add_argument("--out",type=Path)
    args = cli.parse_args()
    try:
        report = json.dumps(audit(args.control,args.trial),sort_keys=True,indent=2)
        if args.out:
            with args.out.open("x",encoding="ascii") as f:
                print(report,file=f)
        print(report)
    except (OSError, ValueError, KeyError, IndexError, TypeError, StopIteration) as e:
        cli.error(str(e))


if __name__=="__main__":
    main()
