"""Independent little-endian reconstruction of mask_walk --cpu evidence.

Run without arguments for the model tests. Add the CPU log and directory
containing the six .dxil binaries to check the actual compiled receipt.
This reader never launches the executable or accesses a device.
"""
from collections import Counter
from functools import lru_cache
from hashlib import sha256
from pathlib import Path
import re
import struct
import sys
import unittest


MASK = 2**32 - 1
SENTINEL = 0xBAD0CAFE


def mix(x):
    x ^= x >> 16
    x = x * 0x7FEB352D & MASK
    x ^= x >> 15
    x = x * 0x846CA68B & MASK
    return x ^ (x >> 16)


def packed(words):
    return struct.pack(f"<{len(words)}I", *words)


def duplicate(rows, fill):
    return tuple(v for b in range(4)
                 for v in ([fill] * (4 + b) + rows + [fill] * (8 - b)))


def sources():
    records = [0x3F000000 + (mix(i + 1) & 0x7FFFFF) for i in range(512 * 34)]
    directory = [0x3F000000 + (mix(i ^ 0xC3B2A153) & 0x7FFFFF) for i in range(256 * 128)]
    for i in range(256):
        key = {1: 7, 2: 19}.get(i % 13, (i * 73 + 17) % 511)
        if i % 19 == 3:
            key = 511
        directory[128 * i + 21] = 0x3F000000 + (i if i % 17 else 511)
        directory[128 * i + 4] = 0x3F000000 + key * 512 + i
    table = [0] * 128
    table[36:38] = table[100:102] = [7, 401]
    table[40:42], table[104:106] = [19, 433], [7, 433]
    yield "records", duplicate(records, 0x451CBADC)
    yield "directory", duplicate(directory, 0x4600CAFE)
    yield "mapping", tuple(table)
    for name in ("edge", "sparse", "dense"):
        values = []
        for z in range(9):
            for g in range(256):
                if not z:
                    lo = g % (7 if name == "sparse" else 5)
                    x = lo + ((lo + (1 if name == "sparse" else 3)) << 16)
                    if name == "edge" and g < 8:
                        x = [0x70000, 0x10005, MASK, 0x70007, 0, 0, 0x30002, 0x70000][g]
                else:
                    x = mix(0x87889443 + (z - 1) * 256 + g)
                    if name == "sparse":
                        x = (1 << (x % 32)) | (0 if g % 3 else 1 << ((x >> 8) % 32))
                    else:
                        x |= x >> 13
                    if name == "edge":
                        x = {0: MASK, 3: 1 << 31, 4: 0, 5: 1, 7: 0x80000001}.get(g, x)
                values.extend([x] + [0xADC53769] * 3)
        yield name, tuple(values)


def fold(row):
    # Lane arithmetic is modulo 2^32 even across intermediate overflows.
    def component(i):
        a, b, c, d, e, f, g = row[i::4]
        pair = (0x85EBCA6B * a + b) ^ (0x9E3779B9 * c + d)
        return ((pair + 0xC2B2AE35 * e + f) ^ (0x27D4EB2D * g)) & MASK
    x, y, z, w = map(component, range(4))
    return ((x + 3 * y) ^ (17 * z + 67 * w)) & MASK


def visits(texture, group):
    header = texture[group * 4]
    start, stop = header & 65535, header >> 16
    active = []
    if header != MASK:
        for z in range(start + 1, stop + 2):
            bits = texture[(z * 256 + group) * 4]
            while bits:
                lowest = bits & -bits
                active.append((z - 1) * 32 + lowest.bit_length() - 1)
                bits -= lowest
    return header, active


def model(data, case):
    trace = case < 24
    groups = 8 if trace else 256
    texture = data["edge" if trace else "sparse" if case < 28 else "dense"]
    salt = int(case != 16) if trace else case * 256 + case % 2
    rb = case % 4 if case < 16 or not trace else 0
    db = case // 4 if case < 16 else 0 if trace else (case + 1) % 4
    shifts = rb << 30 | db << 28
    remaps = data["mapping"][64 if case == 17 else 0:]

    def view(name, bank_words, bias, limit, skip=0):
        base = bias * (bank_words + 12) + 4 + skip
        buf = data[name][base:base + limit]

        def read(at):
            index = at // 4 + bias
            return buf[index] if index < len(buf) else 0
        return read

    read0 = view("records", 17408, (shifts >> 30) % 4,
                 {18: 2184, 20: 0}.get(case, 17408 + rb), 4 if case == 23 else 0)
    read1 = view("directory", 32768, (shifts >> 28) % 4,
                 {19: 8192, 21: 0}.get(case, 32768 + db))
    stats = Counter()
    traces = [SENTINEL] * (8 * 256 * 28 if trace else 0)
    summary = []
    for g in range(groups):
        header, selected = visits(texture, g) if case != 22 else (0, [])
        tokens = []
        for i in selected:
            stats["visits"] += 1
            packet = [i, read1(i * 512 + 84)]
            if packet[1] & 511 == 511:
                stats["skip84"] += 1
            else:
                word = read1(i * 512 + 16)
                key = word >> 9 & 511
                packet.extend([word, key])
                if key == 511:
                    stats["skip511"] += 1
                else:
                    for row in (9, 10):
                        if remaps[4 * row] == key:
                            stats[f"match{row}"] += 1
                            if salt & 1:
                                key = remaps[4 * row + 1]
                                stats["used"] += 1
                            break
                    addr = key * 136
                    branch = 260 if read0(addr) & 3 == 3 else 231
                    stats[f"arm{branch}"] += 1
                    packet.extend([key, read0(addr), read0(addr + 96), read0(addr + 112),
                                   read1(i * 512 + 20), read1(i * 512 + 24), branch, 1])
                    packet.extend(read0(addr + x) for x in (*range(16, 64, 4), 92, 100, 4))
            packet.extend([0] * (28 - len(packet)))
            tokens.append(fold(packet))
            if trace:
                packet[-1] = tokens[-1]
                at = (g * 256 + i) * 28
                traces[at:at + 28] = packet
        for lane in range(32):
            seed = ((lane + 1) * 0x9E3779B9 & MASK) ^ salt ^ g
            x = seed
            y = MASK - seed
            for pos, token in enumerate(tokens, 1):
                x = (x ^ token) * 16777619 & MASK
                y += pos * (token ^ seed)
            summary.extend([x, y & MASK, len(tokens), header])
    image = packed([SENTINEL] * 4 + summary + traces + [SENTINEL] * 4)
    fields = ("visits", "skip84", "skip511", "match9", "match10", "used", "arm231", "arm260")
    row = f"case={case} trace={int(trace)} groups={groups} words={len(image) // 4}"
    return row + "".join(f" {k}={stats[k]}" for k in fields) + " sha256=" + sha256(image).hexdigest()


@lru_cache(maxsize=1)
def receipts():
    data = dict(sources())
    rows = []
    for name, values in data.items():
        binary = packed(values)
        rows.append(f"buffer={name} bytes={len(binary)} sha256={sha256(binary).hexdigest()}")
    rows.extend(model(data, case) for case in range(32))
    return tuple(rows + ["cpu_complete=1 jobs=32"])


def validate(lines, blobs):
    prefix = []
    for arm in range(3):
        for trace in range(2):
            name = f"cs{arm}{trace}"
            blob = blobs[name]
            if blob[:4] != b"DXBC" or len(blob) < 32:
                raise ValueError("bad DXIL container")
            prefix.append(f"shader={name} sha256={sha256(blob).hexdigest()}")
    expected = prefix + list(receipts())
    if len(lines) != len(expected):
        raise ValueError("wrong receipt length")
    for n, (actual, wanted) in enumerate(zip(lines, expected), 1):
        if actual != wanted:
            raise ValueError(f"receipt line {n} differs, expected {wanted}, observed {actual}")


def check_listing(text, arm):
    """Check the paired -Fc listing. A text file alone cannot identify a binary."""
    def require(ok, message):
        if not ok:
            raise ValueError(message)

    entry = True
    handles, rows, slots = {}, {}, {}
    direct, indexed, loads = Counter(), Counter(), Counter()
    terms = text.split("define void @main() {")
    require(len(terms) == 2, "expected one kernel")
    for line in terms[1].split("\n}", 1)[0].splitlines():
        line = line.split(";", 1)[0].strip()
        if line.startswith("br "):
            entry = False
        output = line.split(" =", 1)[0]
        if "@dx.op.createHandleFromBinding" in line:
            site = re.search(r"ResBind \{ i32 (\d+), i32 \1, i32 (\d+), i8 (\d+) \}, i32 \1, i1 false\)$", line)
            require(entry and site, "misplaced or unrecognized fixed handle")
            tag = tuple(map(int, site.groups()))
            handles[output] = tag
            direct[tag] += 1
        elif "@dx.op.createHandleFromHeap" in line:
            site = re.search(r"i32 218, i32 (%\d+), i1 false, i1 false\)$", line)
            require(entry and site and site[1] in slots, "heap producer missing from entry")
            index = slots[site[1]]
            indexed[index] += 1
            logical = {2: 0, 3: 1, 10: 8} if arm == 0 else {8: 8} if arm == 1 else {}
            require(index in logical, "unexpected heap slot")
            handles[output] = (logical[index], 2, 0)
        elif "@dx.op.annotateHandle" in line:
            site = re.search(r"Handle (%\d+), %dx.types.ResourceProperties \{ i32 (\d+), i32 (\d+) \}", line)
            require(site and site[1] in handles, "unresolved annotation")
            src = handles[site[1]]
            if src[1:] == (2, 0):
                expected = (4, 1029) if src[0] == 8 else (11, 0)
                require(tuple(map(int, site.groups()[1:])) == expected, "wrong resource shape")
            handles[output] = src
        elif "@dx.op.cbufferLoadLegacy.i32" in line:
            site = re.search(r"Handle (%\d+), i32 (\d+)\)$", line)
            require(site and site[1] in handles, "unknown constant read")
            if handles[site[1]] == (0, 0, 2):
                rows[output] = int(site[2])
        elif "extractvalue %dx.types.CBufRet.i32" in line:
            site = re.search(r"CBufRet.i32 (%\d+), ([0-3])$", line)
            require(site, "unexpected component")
            if site[1] in rows:
                slots[output] = 4 * rows[site[1]] + int(site[2])
        elif "@dx.op.rawBufferLoad." in line or "@dx.op.textureLoad." in line:
            raw = "@dx.op.rawBufferLoad." in line
            site = re.search(r"Load.i32\(i32 (139|66), %dx.types.Handle (%\d+),", line)
            require(site and site[2] in handles and (site[1] == "139") == raw, "unknown read")
            reg, space, kind = handles[site[2]]
            require((space, kind) == (2, 0) and raw == (reg in (0, 1)), "wrong read source")
            mask = re.search(r"i32 undef, i8 (1|3|15), i32 4\)$", line)
            require(not raw or mask, "unknown raw shape")
            loads[reg, int(mask[1]) if raw else 0] += 1
    fixed = [(0, 1, 1), (128, 1, 2), (0, 0, 2)]
    fixed.extend((reg, 2, 0) for reg in ((), (0, 1), (0, 1, 8))[arm])
    require(not entry and direct == Counter(fixed), "fixed ABI or control flow")
    require(indexed == Counter(((2, 3, 10), (8,), ())[arm]), "indexed ABI")
    expected = {(0, 1): 6, (0, 3): 6, (1, 1): 2, (1, 3): 1, (8, 0): 2}
    if arm == 2:
        expected[0, 15] = 3
    require(loads == expected, "wrong static loads")


class Tests(unittest.TestCase):
    def test_header_and_order(self):
        data = dict(sources())
        self.assertEqual(visits(data["edge"], 0)[1], list(range(256)))
        for i in (1, 2, 4):
            self.assertEqual(visits(data["edge"], i)[1], [])
        self.assertEqual(visits(data["edge"], 3)[1], [255])
        self.assertEqual(visits(data["edge"], 7)[1], [bit + n for n in range(0, 256, 32) for bit in (0, 31)])

    def test_each_word_affects_token(self):
        for i in range(27):
            row = [0] * 28
            row[i] = 1
            self.assertNotEqual(fold(row), 0)

    def test_bias_physical_alias_and_guards(self):
        rows = receipts()[6:38]
        digests = [x.split("sha256=")[1] for x in rows]
        self.assertEqual(len(set(digests[:16])), 1)
        self.assertNotIn(digests[0], digests[16:24])
        self.assertIn("visits=0 ", rows[22])
        self.assertIn("match10=0 ", rows[17])

    def test_partial_and_mutated_cpu_logs(self):
        blobs = {f"cs{i}{t}": b"DXBC" + bytes([i, t]) * 32 for i in range(3) for t in range(2)}
        lines = [f"shader={key} sha256={sha256(blob).hexdigest()}" for key, blob in blobs.items()]
        lines.extend(receipts())
        validate(lines, blobs)
        for bad in (lines[:-1], lines + lines[:1], list(reversed(lines))):
            with self.assertRaises(ValueError):
                validate(bad, blobs)
        for n in range(len(lines)):
            damaged = list(lines)
            damaged[n] += "0"
            with self.assertRaises(ValueError):
                validate(damaged, blobs)

    def test_partial_or_late_handles_refused(self):
        with self.assertRaisesRegex(ValueError, "entry"):
            check_listing("define void @main() {\n br label %1\n %4 = call @dx.op.createHandleFromHeap()", 0)
        with self.assertRaisesRegex(ValueError, "fixed ABI"):
            check_listing("define void @main() {\n br label %1\n ret void\n}", 1)


if __name__ == "__main__":
    if len(sys.argv) == 3:
        folder = Path(sys.argv[2])
        binaries = {f"cs{i}{t}": (folder / f"cs{i}{t}.dxil").read_bytes()
                    for i in range(3) for t in range(2)}
        validate(Path(sys.argv[1]).read_text(encoding="utf-8-sig").splitlines(), binaries)
        for name in binaries:
            check_listing((folder / f"{name}.txt").read_text(encoding="utf-8-sig"), int(name[2]))
        print("Six binaries, six listings, six buffers and 32 CPU outputs matched.")
    else:
        unittest.main()
