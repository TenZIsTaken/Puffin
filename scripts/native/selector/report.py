"""Offline receipt audit of guarded selector dispatches. No compiler or device calls."""
from array import array
import argparse
import json
from pathlib import Path
import re
import statistics
import struct
import sys

sys.path.insert(0,str(Path(__file__).resolve().parent))
import prepare
from prepare import need,sha,read

N, GUARD = 131072, 64
U32 = 0xffffffff
CORE = "70a6d47d335b4a15180544c01a35b84474522a369dc582d85fe057313a3aeaa0"
CPU_PIN = "a3d18a04076f011052ab9ab3b108a6bd071f67736ca755b1784e08a28f8e343e"
NAMES = ("scalar_uniform","scalar_divergent","wave_uniform","wave_divergent","wave_mixed")
SCHEDULE = ("ABDC","BCAD","CDBA","DACB","DACB","CDBA","BCAD","ABDC")


def mix(x):
    x &= U32
    x = ((x ^ (x>>16))*0x7feb352d) & U32
    x = ((x ^ (x>>15))*0x846ca68b) & U32
    return x ^ (x>>16)


def inactive(n):
    values = (U32,0,27,31,0x80000000,32)
    return values[n%8] if n%8 < 6 else mix(n) | 0x40000000


def region(table, x, y, mask, primary=(0,0), aux=(0,0)):
    a,b = list(aux),list(primary)
    for i,raw in enumerate((x,y)):
        if mask & (1<<i):
            k = raw & 31
            b[i] = table[k]
            if k not in range(26) and k not in (28,29):
                a[i] = table[27] if k == 27 else 0
    return a+b


def expected(profile,table):
    """Reconstruct every guard, high bit, carry and lane independently."""
    paired = profile >= 2
    mixed = profile == 4
    cells = N*(8 if paired else 1) + 2*GUARD
    seed = array('I',(mix(i+profile*N) | 0xc0000000 for i in range(cells)))
    need(sys.byteorder=="little" and seed.itemsize==4,"requires little endian uint32")
    inputs = array('I',(mix(i^0x11335577) for i in range(GUARD)))
    result = seed[:GUARD]
    skipped = enabled = disabled = residual = 0
    for i in range(N):
        b = mix(i+0xb71d2913)
        if not paired:
            k = (i//64 if not profile else 17*i)%32
            inputs.append(b//32*32+k)
            result.append(table[k])
            enabled += 1
            continue
        n = i//64 if profile==2 else (i//4%1024 if mixed else i)
        p = 677*n%1024
        q = (109*p+311)%1024
        m = (i//4096 ^ n)%16 if mixed else 15
        skip = mixed and (i%4 == 3 or i//64 == N//128)
        a1,a0 = divmod(p,32)
        b1,b0 = divmod(q,32)
        carry = [inactive(i//4 + h + i//4096) for h in (0,3)]
        seeds = [0x80000000 + mix(b+j)%0x40000000 for j in range(8,12)]
        inputs.extend([(b & ~31)+a0,(mix(b)&~31)+a1,
                       (b & 0x7ffffffc) + (m%4) + (int(skip)<<31),
                       (mix(b+1)&~3) + (m//4),
                       (mix(b+2)&~31)+b0,(mix(b+3)&~31)+b1,*carry,*seeds])
        if skip:
            skipped += 1
            result.extend(seed[GUARD+8*i:GUARD+8*i+8])
            continue
        result.extend(region(table,a0,a1,m))
        result.extend(region(table,b0,b1,m//4,seeds[:2],seeds[2:]))
        enabled += m.bit_count()
        disabled += 4-m.bit_count()
        residual += sum(1 for j,k in enumerate((a0,a1,b0,b1)) if m & (1<<j) and k in (26,27,30,31))
    first = len(inputs)
    inputs.extend(mix(i^0x11335577) for i in range(first,first+GUARD))
    result.extend(seed[-GUARD:])
    need(len(result)==cells and len(inputs)==N*(12 if paired else 1)+2*GUARD,"model dimensions")
    return (f"case={NAMES[profile]} inputs={len(inputs)} outputs={cells} skipped={skipped} "
            f"enabled={enabled} disabled={disabled} residual={residual} "
            f"input={sha(inputs)} seed={sha(seed)} expected={sha(result)}")


def plan(exports,native):
    table = read(exports/"table.bin",128)
    need(sha(table)==prepare.TABLE,"unknown table")
    prepare.seal(exports,native,table)
    values = struct.unpack("<32I",table)
    lines = [f"selector=1 seal={prepare.SEAL} groups=2048 threads={N} guard_words={GUARD} arms=4 profiles=5",
             *(expected(j,values) for j in range(5)), "cpu=pass"]
    need(sha(("\n".join(lines)+"\n").encode())==CPU_PIN,"CPU model drift")
    return lines


def positive(raw):
    need(re.fullmatch("[1-9][0-9]{0,19}",raw) and int(raw)<1<<64,"invalid counter value")
    return int(raw)


def summary(rows,rate,field):
    values = {a:[(row[a][field][1]-row[a][field][0]) for row in rows] for a in 'ABCD'}
    # Extremely short command recording spans can quantize to zero.
    if any(min(v)<(16 if field=="gpu" else 3) for v in values.values()):
        need(field=="cpu","unresolved GPU timestamp")
        return dict(usable=False,reason="one or more recording spans below three QPC ticks")
    paired = {}
    for a,b in ("AD","AB","BC","AC"):
        ratios = [x/y for x,y in zip(values[a],values[b],strict=True)]
        paired[a+"_over_"+b] = dict(median=statistics.median(ratios),per_block=ratios)
    return dict(usable=True,median_us={a:statistics.median(v)*1e6/rate for a,v in values.items()},ratios=paired)


def audit(raw,prefix,prior=None,pin=None):
    need(raw.endswith(b"\n") and b"\r" not in raw,"preserve exact binary stdout")
    lines = raw.decode("ascii").splitlines()
    need(lines[:7]==prefix,"CPU plan, oracle, guards or digests differ")
    result = dict(scope="one isolated compute selector experiment",score=False,seal=prepare.SEAL,
                  log_sha256=sha(raw),cpu=prefix[1:6],mode="cpu")
    if len(lines)==7:
        need(prior is None and pin is None,"unexpected prior")
        return result
    i = 7

    def take(pattern):
        nonlocal i
        need(i<len(lines),"missing receipt rows")
        match = re.fullmatch(pattern,lines[i])
        need(match is not None,f"malformed receipt row {i+1}")
        i += 1
        return match.groups()

    def literal(text):
        take(re.escape(text))

    def check(j,order,fence):
        words = 4*(N*(8 if j>=2 else 1)+2*GUARD)
        literal(f"checked={NAMES[j]} order={order} fence={fence} cs_each={N} exact_words={words} different=0")

    gpu_hz = positive(take(r"adapter=10de:2c05 wave=32 gpu_hz=(\d+)")[0])
    qpc_hz = positive(take(rf"sdk=620 core={CORE} qpc_hz=(\d+)")[0])
    need(10**5<=gpu_hz<=10**11 and 10**5<=qpc_hz<=10**11,"clock resolution")
    fence = 1
    for order in ("ABCD","DCBA"):
        for j in range(5):
            fence += 1
            check(j,order,fence)
    literal("verified=40 differing_words=0")
    result.update(mode="verify",verified=40,gpu_hz=gpu_hz,qpc_hz=qpc_hz,core_sha256=CORE)
    if i==len(lines):
        need(prior is None and pin is None,"unexpected prior")
        return result
    need(prior and sha(prior)==pin and prior==("\n".join(lines[:i])+"\n").encode(),
         "missing or different prior verification")
    blocks = []
    previous_cpu = previous_gpu = 0
    for sweep,order in enumerate(SCHEDULE):
        for slot in range(5):
            j = (slot+sweep)%5
            fence += 1
            clock = list(map(positive,take(
                rf"sweep={sweep} job={NAMES[j]} order={order} fence={fence} "
                r"pre=(\d+),(\d+),(\d+),(\d+) batch=(\d+),(\d+) post=(\d+),(\d+),(\d+),(\d+) different=0")))
            a,g,c,b,s,e,x,h,d,y = clock
            need(previous_cpu<a<=c<=b<=s<e<=x<=d<=y and previous_gpu<g<h,"clock order")
            need((x-b)/qpc_hz-.000010 <= (h-g)/gpu_hz <= (y-a)/qpc_hz+.000010,
                 "incoherent calibrated spans")
            obs = {}
            previous_gpu = g
            for arm in order:
                p,q,u,v = map(positive,take(rf"arm={arm} cpu=(\d+),(\d+) gpu=(\d+),(\d+)"))
                need(previous_cpu<=p<=q<=a and previous_gpu<u<v<h and v-u>=16,"invalid or unresolved draw")
                obs[arm] = dict(cpu=[p,q],gpu=[u,v])
                previous_cpu,previous_gpu = q,v
            previous_cpu,previous_gpu = y,h
            blocks.append(dict(sweep=sweep,job=NAMES[j],order=order,fence=fence,clock=clock,samples=obs))
    for j in range(5):
        fence += 1
        check(j,"DCBA",fence)
    literal("timed=160 postflight=20 differing_words=0")
    need(i==len(lines),"trailing observations")
    summaries = {}
    for name in NAMES:
        group = [row["samples"] for row in blocks if row["job"]==name]
        summaries[name] = dict(gpu=summary(group,gpu_hz,"gpu"),cpu=summary(group,qpc_hz,"cpu"))
    result.update(mode="measure",receipt_sha256=pin,postflight=20,timed=160,blocks=blocks,summary=summaries)
    return result


def main():
    cli = argparse.ArgumentParser(description=__doc__,allow_abbrev=False)
    cli.add_argument("exports",type=Path)
    cli.add_argument("native",type=Path)
    cli.add_argument("log",type=Path)
    cli.add_argument("--prior",type=Path)
    cli.add_argument("--prior-sha256")
    cli.add_argument("--expect",choices=("cpu","verify","measure"))
    cli.add_argument("--out",type=Path)
    args = cli.parse_args()
    raw = read(args.log,1<<20)
    prior = read(args.prior,32768) if args.prior else None
    report = audit(raw,plan(args.exports,args.native),prior,args.prior_sha256)
    need(args.expect is None or args.expect==report["mode"],"receipt is for another action")
    if args.out:
        with args.out.open("x",encoding="utf-8") as f:
            json.dump(report,f,indent=2,sort_keys=True)
    print(json.dumps({k:v for k,v in report.items() if k not in {"cpu","blocks"}}))


if __name__=="__main__":
    main()
