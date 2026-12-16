"""Private fixture for a pair of pinned pixel modules. Never install the slices."""
from pathlib import Path
import argparse
import hashlib
import json
import re
import subprocess


FILE = "25ebc92075b62822.1cd9bc634417a981.8.base.dxil"
PINS = {"control": "23e63e3f450eae061db95aa585372fe7fa3106c6fce6d5844a61c154075d40e7",
        "folded": "db13ce8eaa479d82d30a379537180299988d3683625d959333ea9df04395f3a7"}


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def require(ok, what):
    if not ok:
        raise ValueError(what)


def dump(path):
    return subprocess.check_output(["dxc", "-dumpbin", str(path)], text=True, encoding="utf-8")


def prefix(src):
    # These definitions and their immediate operands are the original
    # position loads, texture, raw, CBV and sampler-independent handles.
    numbers = (6, 7, 8, 9, 11, 12, 22, 23, 32, 33, 234, 239, 714, 715, 746, 747)
    lines = [re.search(rf"^  %{i} = .+$", src, re.M)[0] for i in numbers]
    return "\n".join(lines) + """
  %h0 = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 0, i32 0, i32 0, i8 2 }, i32 0, i1 false)
  %mode = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %h0, %dx.types.ResourceProperties { i32 13, i32 16 })
  %row = call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %mode, i32 0)
  %which = extractvalue %dx.types.CBufRet.i32 %row, 0
  %24 = mul i32 %which, 5
  %28 = uitofp i32 256 to float
  %29 = uitofp i32 128 to float
  %30 = fdiv float 1.000000e+00, %28
  %31 = fdiv float 1.000000e+00, %29
  %166 = fmul float %12, %30
  %167 = fmul float %11, %31
  %168 = fsub float 1.000000e+00, %166
  %245 = fadd float 2.500000e-01, 2.500000e-01
  %246 = fadd float %245, 2.500000e-01
  %252 = fadd float %245, %245
  %363 = fsub float %166, 5.000000e-01
  %364 = fsub float %167, 5.000000e-01
  %1019 = fmul float %166, 2.500000e-01
  %odd = and i32 %which, 1
  %high = lshr i32 %which, 1
  %1034 = uitofp i32 %odd to float
  %1036 = uitofp i32 %high to float
  br label %1042
"""


def extract(src, arm):
    folded = arm == "folded"
    last = 1350 if folded else 1620
    start = src.index("; <label>:1042 ")
    end = src.index("\n", src.index(f"  %{last} = phi i32", start))
    region = src[start:end]
    require(region.count(" = phi ") == (2 if folded else 26), "unexpected merge shape")
    # Add a third result at each merge which certifies which edges actually
    # executed. The original guard, filter and two results are left alone.
    tags = ({
        1348: "%path = phi i32 [ 0, %1347 ], [ 1, %1345 ], [ 2, %1250 ]",
    } if folded else {
        1342: "%first = phi i32 [ 1, %1338 ], [ 2, %1241 ]",
        1358: "%bridge = phi i32 [ 0, %1357 ], [ %first, %1342 ]",
        1618: "%path = phi i32 [ %bridge, %1617 ], [ 0, %1616 ], [ 1, %1614 ], [ 2, %1519 ]",
    })

    def label(m):
        i = int(m[1])
        return f"q{i}:" + ("\n  " + tags.pop(i) if i in tags else "")

    region = re.sub(r"^; <label>:(\d+).*$", label, region, flags=re.M)
    require(not tags, "missing path tags")
    tail = f"""
  %bits = bitcast float %{last-1} to i32
  %or01 = or i32 %1057, %1059
  %or23 = or i32 %1061, %1063
  %all = or i32 %or01, %or23
  %fa = and i32 %all, 1984
  %fb = and i32 %all, 63488
  %a = icmp ne i32 %fa, 0
  %b = icmp ne i32 %fb, 0
  %l = zext i1 %a to i32
  %r = select i1 %b, i32 2, i32 0
  %flags = or i32 %l, %r
  call void @dx.op.storeOutput.i32(i32 5, i32 0, i32 0, i8 0, i32 %bits)
  call void @dx.op.storeOutput.i32(i32 5, i32 0, i32 0, i8 1, i32 %{last})
  call void @dx.op.storeOutput.i32(i32 5, i32 0, i32 0, i8 2, i32 %flags)
  call void @dx.op.storeOutput.i32(i32 5, i32 0, i32 0, i8 3, i32 %path)
  ret void
"""
    return re.sub(r"%(\d+)", r"%q\1", prefix(src) + region + tail)


def module(shell, src, arm):
    header = "define void @main() {\n"
    pre, rest = shell[shell.index("target datalayout = "):].split(header)
    post = rest[rest.index("\n}"):]
    # The skeleton loads raw words as integers. Both real paths use
    # rawBufferLoad.f32 exclusively. DXIL forbids unused declarations.
    post = re.sub(r"^declare [^\n]+@dx\.op\.rawBufferLoad\.i32\([^\n]+\n", "", post, flags=re.M)
    body = extract(src, arm)
    # LLVM intrinsic properties are the same across the two compilers.
    # The shell and source number the readonly attribute groups differently.
    require("attributes #0 = { nounwind readnone }" in shell and
            "attributes #2 = { nounwind readonly }" in shell and
            "attributes #1 = { nounwind readonly }" in src, "changed attributes")
    extra = []
    for name in sorted(set(re.findall(r"(@dx\.op\.[\w.]+)\(", body))):
        if name + "(" in post:
            continue
        signature, = (s for s in src.splitlines() if s.startswith("declare ") and name + "(" in s)
        require(signature.endswith((" #0", " #1")), "unrecognized intrinsic")
        extra.append(signature.removesuffix("#1") + "#2" if signature.endswith("#1") else signature)
    post = post.replace("\nattributes #0", "\n" + "\n".join(extra) + "\n\nattributes #0", 1)
    return pre + header + body + post


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("control", type=Path)
    ap.add_argument("folded", type=Path)
    args = ap.parse_args()
    shell = Path("shell.txt").read_text(encoding="utf-8")
    pins = {}
    for arm, directory in vars(args).items():
        path = directory / FILE
        require(sha(path) == PINS[arm], "wrong archived input")
        listing = Path(arm + ".ll")
        with listing.open("x", encoding="utf-8", newline="\n") as f:
            f.write(module(shell, dump(path), arm))
        pins[arm] = sha(listing)
    subprocess.run([str(Path("assemble.exe").resolve()), *pins.values()], check=True)
    report = {}
    for arm in pins:
        path = Path(arm + ".dxil")
        code = dump(path)
        with Path(arm + ".txt").open("x", encoding="utf-8", newline="\n") as f:
            f.write(code)
        report[arm] = dict(source=PINS[arm], assembly=pins[arm], shader=sha(path))
    with Path("receipt.json").open("x", encoding="utf-8") as f:
        json.dump(report, f, indent=2)


if __name__ == "__main__":
    main()
