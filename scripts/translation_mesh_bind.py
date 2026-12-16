"""Compare the 4d13 adaptive, single-table and bundled mesh archives.

Run python -IB scripts/translation_mesh_bind.py ADAPTIVE SINGLES BUNDLE
with the blake3 package and SDK dxc.exe on PATH. Each private directory
contains the six frozen .base.dxil and .bind.txt pairs. A proved two-DWORD
split is reported separately and exits 2 (unmatched memory instructions).

This is a CPU-only structural audit of trusted, SDK-validated compiler
outputs. It does not prove emitted PSO selection, actual descriptor contents
or lifetime, nulls, runtime bounds, driver execution, or game performance.
The different root arrangements for the two fixed modes are a host contract.
Their shader binaries must be identical.
"""
import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_mesh_link_audit as dx
from translation_mesh_prefix_audit import Mesh
import translation_packed_audit as packed
from translation_packed_audit import require, stamp, STEM


MODES = ("adaptive", "singles", "bundle")
SWITCHES = {f"LARP_{key}": "1" for key in (
    "MESH_FINAL_INDICES", "MESH_SCHEDULE", "MESH_EARLY_COUNTS", "DENSE_USER_DATA",
    "BOUNDED_STRIDE_LOADS", "PACKED_RECORDS", "TABLE_FORWARD", "MESH_SHARED_PREFIX",
)}
SWITCHES["LARP_INDEXED_SRVS"] = "adaptive"
# The previously inspected mesh-sibling-01 control, also in the ordinary
# column and joint archives. Altering all three inputs together cannot move it.
ADAPTIVE = "0d2bd148d118a256cd94678d1a5f54afe100938a4c0cd2a0808fd39b8729fd29"
SOURCE = STEM + "1c711c3d1a348ed6c23ea24db8adad77804b69e6a280f568"
COHORT = (STEM, "0fb6c60a7fb33330", "43e24028d4a1faef", "64ea0f3428db6a24",
          "adc5c689b0552cc2", "b7a81f5b96f4ca93")
CONTROL_METADATA = "7e417822cb75a6fe3dcbbcde79c4533a38a91e710085759ec61d556f81211331"
DRIVER = "02bcad0abd49779bd09fa1b2391fc00851fc4fc262a2ba762b78f80355b849b9"
DRIVER_METADATA = "c70cc0c2198577779bf4aac86b9d9eaf4b5ee95c5a1fbdb2e60c59efb3e6942b"
ROWS = ("0,0,Table,0", "1,1,Table,0", "2,2,Table,0", "3,4,Constants,0",
        "4,0,Other(266),0", "5,0,Other(267),0")
INDEX = ("6,0,Other(268),0", "7,0,Other(268),1", "8,0,Other(268),2")
ROOT_LAYOUT = {"adaptive": (17, 12, 3, 0), "singles": (16, 8, 0, 0), "bundle": (14, 8, 0, 3)}


def profile(mode):
    require(mode in MODES, "unsupported mesh layout")
    return SWITCHES | ({} if mode == "adaptive" else {"LARP_MESH_BIND": mode})


def metadata(text, mode, digest, stem=STEM):
    switches = profile(mode)
    fields, rows = {}, []
    for line in text.splitlines():
        key, sep, value = line.partition("=")
        require(sep and key and value and key not in fields, "duplicate or malformed archive key")
        if key == "row":
            rows.append(value)
        else:
            fields[key] = value
    require(fields.keys() == switches.keys() | {
        "source", "module", "root", "width", "indexed", "bundle", "packed", "table", "roots", "promoted"
    } and all(fields[k] == v for k, v in switches.items()), "wrong compiler profile")
    require(re.fullmatch(stem + r"[a-f0-9]{48}", fields["source"])
            and re.fullmatch(r"[a-f0-9]{64}", digest) and fields["module"] == digest,
            "unbound source or module digest")
    if stem != STEM:
        # All other stages are pinned byte-for-byte against the original
        # sidecars and binaries, after stripping just the experiment switch.
        return {k: v for k, v in fields.items() if k != "LARP_MESH_BIND"}, rows
    require(fields["source"] == SOURCE and fields["packed"] == "true"
            and fields["table"] == "[(0, 0, 40, 11), (1, 0, 43, 11), (2, 0, 60, 11)]"
            and fields["roots"] == "[252, 3, 128]"
            and fields["promoted"] == "[(128, 0, 79, 252)]", "changed promotion plan")
    require(tuple(rows) == ROWS + (INDEX if mode == "adaptive" else ()), "changed user rows")
    root, width, indexed, bundle = ROOT_LAYOUT[mode]
    require([fields[k] for k in ("root", "width", "indexed", "bundle")]
            == list(map(str, (root, width, indexed, bundle))), "wrong physical root layout")
    return fields


def archives(folders):
    from blake3 import blake3

    expected = {s + suffix for s in COHORT for suffix in (".base.dxil", ".bind.txt")}
    seen, companions, manifests, targets = set(), {}, {}, {}
    for mode, folder in zip(MODES, folders, strict=True):
        files = {f.name: f for f in folder.iterdir()}
        require(set(files) == expected, "unexpected or missing shader archive files")
        for file in files.values():
            info = file.stat()
            identity = info.st_dev, info.st_ino
            require(file.is_file() and 0 < info.st_size <= 512 * 1024
                    and not file.is_symlink() and identity not in seen, "invalid or aliased archive")
            seen.add(identity)
        for stem in COHORT:
            path = files[stem + ".base.dxil"]
            blob = path.read_bytes()
            text = files[stem + ".bind.txt"].read_text(encoding="ascii")
            fields = metadata(text, mode, blake3(blob).hexdigest(), stem)
            if mode == "adaptive":
                manifests[stem] = text
            if stem == STEM:
                targets[mode] = path, blob, fields
            else:
                require(companions.setdefault(stem, (blob, fields)) == (blob, fields),
                        "changed companion " + stem)
    key = targets["adaptive"][2]["module"], stamp(manifests)
    require(key in ((ADAPTIVE, CONTROL_METADATA), (DRIVER, DRIVER_METADATA)), "unrecognized adaptive control")
    require(targets["singles"][1] == targets["bundle"][1], "unequal fixed modules")
    return targets, {k: fields[0]["module"] for k, (_, fields) in companions.items()}


def validate_lanes(audit, load):
    """Every requested lane must feed exactly one local extract. No status uses."""
    handle, addr, lanes = packed.raw(audit.defs[load])
    seen = []
    for v in audit.uses[load]:
        lane, = audit.need(v, packed.PART + f"%{load}, #")
        require(audit.owners[v][0] == audit.owners[load][0] and audit.uses[v],
                "nonlocal or dead raw lane")
        seen.append(lane)
    require(sorted(seen) == list(lanes), "missing, duplicated or inactive raw lane")
    return handle, addr, lanes


class Bindings(packed.Audit):
    """Reuse the packed-index loop proof with a dense b0 in both layouts.

    The previous packed audit's fixed arm used a sparse 80-byte payload
    and WORD18 for shifts. Here the confirmed source is WORD5 in both arms.
    """

    def __init__(self, text, mode):
        super().__init__(Mesh(text).g, True)
        self.mode = mode
        self.indexed = mode == "adaptive"
        self.width = ROOT_LAYOUT[mode][1]
        self.hidden_header = set()
        self.names = {}
        self.walk = {}
        self.hidden_walk = set()
        self.split = False
        self.live()

    def live(self):
        """Backward slice from all terminators and observable operations."""
        live = set()
        todo = [int(ref) for rows in self.g.code.values() for v, op, _ in rows
                if v is None for ref in packed.REF.findall(op)]
        while todo:
            v = todo.pop()
            if v in self.defs and v not in live:
                live.add(v)
                todo.extend(map(int, packed.REF.findall(self.defs[v])))
        require(live == self.defs.keys(), "dead SSA operation")

    def user_word(self, v, dense, wanted):
        require(dense == self.indexed, "wrong binding domain")
        if not dense:
            require(wanted == 18, "unexpected sparse input")
            wanted = 5
        buf, component = self.need(v, packed.CBPART + "?, #")
        cb, row = self.need(buf, packed.CBLOAD + "?, i32 ?)")
        number, zero = self.need(row, "add i32 #, ?")
        require(number * 4 + component == wanted and component < 4 and wanted < self.width,
                "wrong dense user word")
        first, = self.need(zero, packed.CBPART + "?, 0")
        self.need(first, packed.CBLOAD + f"%{cb}, i32 1)")
        init, = self.need(cb, packed.HANDLE + "annotateHandle(i32 216, %dx.types.Handle ?, "
                          + f"%dx.types.ResourceProperties {{ i32 13, i32 {4*self.width} }})")
        self.need(init, packed.HANDLE + "createHandleFromBinding(i32 217, %dx.types.ResBind "
                  "{ i32 0, i32 0, i32 0, i8 2 }, i32 0, i1 false)")
        self.consistent("user buffer", (cb, zero))
        self.consistent(f"b0.word{wanted}", v)
        self.consistent(f"b0.row{number}", buf)
        self.consistent(f"b0.row{number}.index", row)
        self.names[cb] = "b0"
        if wanted >= 6:
            self.hidden_header.add(v)
        if number == 2:
            self.hidden_header.update((buf, row))

    def promoted(self):
        """Derive the physical SRVs from the checked 60-byte loop accesses.

        Only the three promoted bindings and b0 byte count may differ.
        No canonicalized handle producer can escape into another operation.
        """
        result = []
        for slot in (252, 3, 128):
            init, = [v for v, op, _ in self.g.code[0] if op == packed.HANDLE
                     + "createHandleFromBinding(i32 217, %dx.types.ResBind "
                     + f"{{ i32 {slot}, i32 {slot}, i32 1, i8 0 }}, i32 {slot}, i1 false)"]
            handle, = self.uses[init]
            self.handle(handle, slot, 1)
        for reg in range(3):
            key = f"heap[cb0.word{reg+6}]" if self.indexed else f"t{reg},space2"
            handle = self.registry[key]
            init, = self.need(handle, packed.HANDLE + "annotateHandle(i32 216, %dx.types.Handle ?, "
                                "%dx.types.ResourceProperties { i32 11, i32 0 })")
            require(self.uses[init] == [handle], "unannotated handle escaped")
            if self.indexed:
                require(self.uses[self.registry[f"b0.word{reg+6}"]] == [init], "heap index escaped")
            self.hidden_header.add(init)
            self.names[handle] = f"raw{reg}"
            result.append(self.reads(reg, handle))
        require(all(self.owners[v][0] == 0 for v in self.hidden_header | self.names.keys()),
                "binding outside entry")
        return result

    def heaps(self, driver):
        """The three direct b0 indices are *not* clamped by this shader."""
        kinds = Counter()
        for v, op in self.defs.items():
            if "createHandleFromHeap" not in op:
                continue
            call = packed.HANDLE + "createHandleFromHeap(i32 218, i32 "
            if ", i1 true," in op:
                sampler, = self.need(v, call + "#, i1 true, i1 false)")
                kinds[f"sampler{sampler}"] += 1
            elif v in self.hidden_header:
                kinds["raw_unclamped"] += 1
            else:
                index, = self.need(v, call + "?, i1 false, i1 false)")
                if not driver:
                    kinds["offline_other"] += 1
                    continue
                source, limit = self.need(index, packed.UMIN + "i32 ?, i32 #)")
                require(self.uses[index] == [v], "escaped heap clamp")
                if limit == 606782:
                    self.need(source, "and i32 ?, 134217727")
                    kinds["title"] += 1
                else:
                    require(limit == 999999, "bad descriptor heap clamp")
                    if self.defs[source].startswith("select"):
                        test, masked = self.need(source, "select i1 ?, i32 606783, i32 ?")
                        word, = self.need(test, "icmp slt i32 ?, 0")
                        self.need(masked, f"and i32 %{word}, 268435455")
                        kinds["heap_null_select"] += 1
                    else:
                        self.need(source, "and i32 ?, 268435455")
                        kinds["heap_masked"] += 1
        expected = Counter(sampler65=1, sampler66=3, sampler67=4, raw_unclamped=3*self.indexed)
        expected.update(dict(title=2, heap_null_select=34, heap_masked=12) if driver
                        else dict(offline_other=48))
        require(kinds == expected, "unexpected heap or sampler handle")
        self.driver = driver
        return dict(kinds)

    def reads(self, reg, handle):
        shift = 28 - 2 * reg
        sites = []
        for v in self.uses[handle]:
            require(v in self.defs, "non-load promoted consumer")
            bound, addr, lanes = validate_lanes(self, v)
            require(bound == handle, "wrong loaded handle")
            block = self.owners[v][0]
            # Packed records have a bounded 8-bit index. The source object
            # mixes fixed offsets and clamped dynamic offsets.
            offset = self.shifted(addr, shift, False)
            clamp = self.defs[offset].startswith(packed.UMIN)
            inner = self.shifted(addr, shift, clamp)
            if reg == 2:
                self.source(self.order[block], inner, lanes, clamp, v)
            else:
                require(not clamp and len(self.loops[block]) == 1, "unexpected record read")
            sites.append((self.order[block], len(lanes), bool(self.loops[block]), clamp))
        if reg == 2:
            self.walk_proof()
        count = (13, 13, 12 + self.split)[reg]
        cyclic = sum(loop for _, _, loop, _ in sites)
        dwords = sum(n for _, n, _, _ in sites)
        require((len(sites), cyclic, dwords) == (count, (13, 13, 7 + self.split)[reg], (30, 30, 16)[reg]),
                "promoted call/lane count")
        return dict(register=reg, handle=handle, domain=self.handle(handle, reg),
                    bias_word=5, bias_bits=[shift+2, shift+3], byte_shift=f"(bias >> {shift}) & 12",
                    raw_loads=len(sites), cyclic_loads=cyclic, dwords=dwords, sites=sites)

    def source(self, block, at, lanes, clamp, load):
        """Verify all twelve accesses to the packed source (t2).

        Four are already proven by Audit.index, including counter bounds,
        clamping and byte extraction. The 16-byte walk is a separate loop.
        """
        root = self.registry["source base"]
        fixed = {25: (124, 4), 81: (20, 1), 103: (0, 1), 117: (60, 1), 139: (40, 1)}
        if block in fixed:
            offset, n = fixed[block]
            self.consistent(("fixed", block), load)
            require(len(lanes) == n and not clamp, "fixed object read")
            if offset:
                self.need(at, f"add i32 %{root}, {offset}")
            else:
                require(at == root, "object base")
            return
        require(clamp, "missing dynamic read clamp")
        if block in (83, 105, 119, 141):
            require(len(lanes) == 1, "packed source shape")
            return
        require((block, len(lanes)) in ((36, 2), (36, 1), (37, 1)), "unknown object read")
        plus = self.defs[at].endswith(", 4")
        if plus:
            at, = self.need(at, "add i32 ?, 4")
        inner, = self.need(at, f"add i32 %{root}, ?")
        step, = self.need(inner, f"add i32 ?, {148 if block == 36 else 140}")
        i, = self.need(step, "shl i32 ?, 4")
        self.consistent("16-byte counter", i)
        self.consistent(("16-byte base", block), at)
        key = block, plus
        require(key not in self.walk, "duplicate 16-byte access")
        self.walk[key] = load

    def walk_proof(self):
        """Prove the one possible f32x2 -> 2*f32 lowering at byte 148.

        The two clamps cannot change the address. Even if the signed count
        is corrupt, an independent watchdog ends the loop after 256 bodies.
        Both operands and the high 16-bit source scaled by 912 fit in i32.
        This statement concerns addresses, not dynamic descriptor bounds.
        """
        i = self.registry["16-byte counter"]
        head = self.owners[i][0]
        require(self.order[head] == 36 and self.loops[head] == {head}, "16-byte loop header")
        start, tail = sorted(self.pred[head], key=self.order.get)
        require(self.g.succ[start] == (head,) and self.g.succ[tail][1:] == (head,)
                and self.g.succ[tail][0] != head, "16-byte loop branch")
        cond, = packed.match(self.g.code[tail][-1][1], "br i1 ?, ")
        done, limit = self.need(cond, "or i1 ?, ?")
        watch, = self.need(limit, "icmp uge i32 ?, 256")
        advance, count = self.need(done, "icmp sge i32 ?, ?")
        f, = self.need(count, "bitcast float ? to i32")
        self.need(f, packed.PART + f"%{self.registry['fixed', 25]}, 3")
        for inc in (watch, advance):
            counter, = self.need(inc, "add i32 ?, 1")
            self.need(counter, f"phi i32 [ 0, %{start} ], [ %{inc}, %{tail} ]")
            require((counter == i) == (inc == advance) and self.owners[counter][0] == head
                    and self.owners[inc][0] == tail, "unbounded 16-byte counter")
        require(watch != advance, "aliased 16-byte counters")
        first = self.walk[36, False]
        handle, addr, lanes = packed.raw(self.defs[first])
        self.split = len(lanes) == 1
        expect = {(36, False), (37, False), (37, True)}
        require(set(self.walk) == (expect | {(36, True)} if self.split else expect),
                "missing 16-byte lane")
        if not self.split:
            return
        require(not self.indexed, "split in control")
        second = self.walk[36, True]
        h, addr2, lanes2 = packed.raw(self.defs[second])
        require(h == handle and lanes2 == (0,), "invalid split lane")
        clamped, shift = self.need(addr, "add i32 ?, ?")
        clamped2, = self.need(addr2, f"add i32 ?, %{shift}")
        origin, bound = self.need(clamped, packed.UMIN + "i32 ?, i32 ?)")
        origin2, = self.need(clamped2, packed.UMIN + f"i32 ?, i32 %{bound})")
        self.need(origin2, f"add i32 %{origin}, 4")
        extract, = self.uses[second]
        # No interleaving effects. In both layouts the second extract comes
        # immediately after the first extract and its integer bitcast.
        pos = self.owners[first][1]
        hidden = [origin2, clamped2, addr2, second]
        require([v for v, _, _ in self.g.code[head][pos+3:pos+8]] == hidden + [extract],
                "reordered split")
        for a, b in zip(hidden, hidden[1:] + [extract]):
            require(self.uses[a] == [b], "escaped split operation")
        self.hidden_walk.update(hidden)
        self.pair, self.second_extract = first, extract

    def schedule(self):
        """Only three t3 reads may move over pure, independent arithmetic.

        Move each back to the adaptive scheduling position. A dependency
        introduced by such a movement fails the subsequent ordered traces.
        """
        code = {b: rows.copy() for b, rows in self.g.code.items()}
        self.moves = []
        t3 = self.registry["t3,space1"]
        at = 31 if self.driver else 30
        for block, target, other, offset, mask, allowed in (
            (13, 2, 0, "0", 15, ("shl i32 ", "add i32 ")),
            (13, at, at-1, "112", 15, ("bitcast float ",)),
            (22, 13, 17, "?", 1, ("lshr i32 ", "lshr i32 ", "and i32 ", "and i32 ")),
        ):
            rows = code[list(code)[block]]
            pattern = ("call %dx.types.ResRet.f32 @dx.op.rawBufferLoad.f32(i32 139, %dx.types.Handle "
                       f"%{t3}, i32 {offset}, i32 undef, i8 {mask}, i32 4)")
            if not rows[target][1].startswith("call %dx.types.ResRet.f32 @dx.op.rawBufferLoad."):
                require(not self.indexed, "unexpected control schedule")
                rows.insert(target, rows.pop(other))
                self.moves.append((block, other, target))
            packed.match(rows[target][1], pattern)
            start = target + 1 if other > target else other
            require(all(rows[start+j][1].startswith(prefix) for j, prefix in enumerate(allowed)),
                    "unsupported t3 scheduling change")
        return code

    def trace(self, stage=None):
        """Compare independent bitcode records and SDK disassembly.

        Treat the proven b0 and three SRV handles as inputs. Only reorder
        entry materializations (unique expressions and no side effects).
        Account for a proved 16-byte split and t3 scheduling separately. Preserve order,
        operands, control edges, labels and every phi in the full body.
        """
        hidden = self.hidden_header | self.hidden_walk
        code = self.schedule()
        names = {b: f"B{i}" for b, i in self.order.items()}
        names.update(self.names)
        for b, rows in code.items():
            for v, _, _ in rows:
                if b and v is not None and v not in hidden:
                    names[v] = f"v{len(names)}"
        binary, inputs = {}, {}
        if stage:
            rows = ((self.order[b], v) for b, ops in self.g.code.items() for v, _, _ in ops)
            for (block, v), op in zip(rows, stage.ops, strict=True):
                require(op.block == block and (v is None) == (op.result is None), "SDK/bitcode order")
                if v is not None:
                    inputs[op.result] = v
                    binary[v] = op

        def ref(v):
            require(v in names, "erased input has an extra consumer")
            return names[v]

        def canonical(v, line, op):
            if v in self.names:
                return self.names[v]
            if not stage:
                if self.split and v == self.pair:
                    line = line.replace("i8 1, i32 4)", "i8 3, i32 4)")
                if self.split and v == self.second_extract:
                    line = packed.PART + f"%{self.pair}, 1"
                return packed.REF.sub(lambda m: ref(int(m[1])), line)
            args, traits = op.args, op.traits
            if self.split and v == self.pair:
                require(op.name == "dx.op.rawBufferLoad.f32" and args[-2] == (4, 2, (2,)),
                        "unexpected split mask")
                args = (*args[:-2], (4, 2, (6,)), args[-1])
            if self.split and v == self.second_extract:
                require(op.name == "extract" and traits == (0,), "unexpected split extraction")
                traits, args = (1,), (binary[self.pair].result,)
            return op.name, traits, tuple(ref(inputs[x]) if type(x) is int else x for x in args)

        trace = []
        pos = 0
        for b, rows in code.items():
            ops = []
            for v, line, _ in rows:
                op = binary.get(v, stage.ops[pos]) if stage else None
                pos += 1
                if v in hidden:
                    continue
                expr = canonical(v, line, op)
                if not b and v is not None and v not in self.names:
                    require(line.startswith((packed.CBLOAD, packed.CBPART, packed.HANDLE,
                                             "call i32 @dx.op.flattenedThreadIdInGroup.",
                                             "add i32 1, ", "icmp eq i32 ")), "unrecognized entry op")
                    key = "input" + stamp(expr)
                    require(key not in names.values(), "duplicate entry expression")
                    names[v] = key
                ops.append(expr)
            if not b:
                require(rows[-1][0] is None and all(v is not None for v, _, _ in rows[:-1]),
                        "entry side effect")
                ops[:-1] = sorted(ops[:-1], key=stamp)
            trace.append((tuple(self.order[t] for t in self.g.succ[b]), ops))
        return trace


def resource_plan(mode):
    regs = [(1, 252), (1, 3), (1, 128)]
    if mode != "adaptive":
        regs.extend(((2, 2), (2, 1), (2, 0)))
    return regs


def checked_psv(psv, regs):
    expected = [(2, 0, 0, 0, 13, 0)] + [(4, s, r, r, 11, 0) for s, r in regs]
    plan = struct.pack("<II", len(expected), 24)
    plan += b"".join(struct.pack("<6I", *row) for row in expected)
    require(psv[52:52 + len(plan)] == plan, "PSV binding ranges, order or resource type")
    return psv[:52], psv[52 + len(plan):]


def checked_resources(resources, regs, size):
    # DXIL serialized metadata constants, including exact type IDs (i32,
    # undef ByteAddressBuffer*, undef b0*) and no additional properties.
    def i(n):
        return 4, 3, (2*n,)

    srvs = tuple((i(j), (3, 71, ()), "", i(space), i(reg), i(1), i(11), i(0), None)
                 for j, (space, reg) in enumerate(regs))
    cb = i(0), (3, 66, ()), "", i(0), i(0), i(1), i(size), None
    require(resources == (srvs, None, (cb,), None), "DXIL binding or user buffer metadata")


def abi(blob, stage, mode):
    """Erase only the proven resource rows and size from the comparison."""
    parts = dx.container(blob, True)
    fixed = {k: v for k, v in parts.items() if k not in (b"PSV0", b"HASH", b"DXIL")}
    regs = resource_plan(mode)
    fixed[b"PSV0"] = checked_psv(parts[b"PSV0"], regs)
    width = ROOT_LAYOUT[mode][1]
    sfi, _, (named, properties), declarations, types, inputs = stage.abi
    named = named.copy()
    checked_resources(named.pop("dx.resources"), regs, width * 4)
    require(types[72] == (11, (width, 3)), "DXIL b0 array length")
    return (fixed, stage.rows, stage.accesses, stage.deps, sfi, named, properties, declarations,
            types[:72], types[73:], inputs)


def inspect(blob, text, mode, driver):
    graph = Bindings(text, mode)
    stats = graph.analyze()
    stats["promoted"] = graph.promoted()
    stats["heap_handles"] = graph.heaps(driver)
    stage = dx.parse(blob, True)
    interface = abi(blob, stage, mode)
    sdk, binary = graph.trace(), graph.trace(stage)
    stats.update(t3_moves_to_control=graph.moves, split_at_148=graph.split,
                 live_results=len(graph.defs), sdk_trace_sha256=stamp(sdk),
                 bitcode_trace_sha256=stamp(binary), binding_ranges=resource_plan(mode),
                 dwords_read=sum(s["dwords"] for s in stats["promoted"]))
    return stats, (interface, sdk, binary)


def audit(adaptive, singles, bundle, dxc=None):
    targets, companions = archives((Path(adaptive), Path(singles), Path(bundle)))
    tool = shutil.which(str(dxc) if dxc else "dxc")
    require(tool, "DXC executable missing")
    modes = {}
    driver = targets["adaptive"][2]["module"] == DRIVER
    for mode in MODES:
        path, blob, fields = targets[mode]
        process = subprocess.run([tool, "-dumpbin", str(path.resolve())], capture_output=True,
                                 text=True, timeout=30, check=True)
        require(not process.stderr.strip() and path.read_bytes() == blob, "DXC warning or changed blob")
        stats, contract = inspect(blob, process.stdout, mode, driver)
        if mode == "adaptive":
            reference = contract
        else:
            for kind, a, b in zip(("interface", "SDK trace", "bitcode trace"), reference, contract):
                require(a == b, f"{mode} {kind} differs beyond recognized binding transforms")
        stats.update(compiler=fields, module_bytes=len(blob), sdk_dump_sha256=sha256(
            process.stdout.encode("ascii")).hexdigest())
        modes[mode] = stats
    return dict(source=SOURCE, companions=companions, modes=modes, driver_heap_limits=driver,
                dxc_sha256=sha256(Path(tool).read_bytes()).hexdigest(),
                fixed_modules_identical=True, checked_address_lane_and_consumer_traces=True,
                matched_load_shapes=not any(s["split_at_148"] for s in modes.values()),
                scope="Static DXIL and exported host layout. Pressure is live SSA, not physical registers. "
                      "The split check assumes defined in-range source DWORDs. No descriptor, device, "
                      "output, timing or workload-level claims.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for mode in MODES:
        parser.add_argument(mode, type=Path)
    parser.add_argument("--dxc", type=Path)
    try:
        report = audit(**vars(parser.parse_args()))
    except (ValueError, OSError, KeyError, IndexError, TypeError, ImportError, struct.error,
            subprocess.SubprocessError) as error:
        raise SystemExit(f"refused mesh binding comparison: {error}") from error
    print(json.dumps(report, sort_keys=True, indent=2))
    if not report["matched_load_shapes"]:
        raise SystemExit(2)


if __name__ == "__main__":
    main()
