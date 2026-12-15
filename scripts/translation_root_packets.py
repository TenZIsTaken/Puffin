"""CPU proof for ordered D3D12 indirect graphics packets. No device or title access."""

from dataclasses import dataclass
import json
import struct


MAX_U32 = 2**32 - 1
MAX_U64 = 2**64 - 1
MAX_DRAWS = 64


@dataclass(frozen=True)
class Heap:
    identity: int
    generation: int
    base: int
    increment: int
    count: int

    def index(self, handle):
        if not (0 < self.base <= handle <= MAX_U64 and 0 < self.increment <= MAX_U32
                and 0 < self.count <= MAX_U32 and self.base + (self.count - 1) * self.increment <= MAX_U64):
            raise ValueError("invalid descriptor heap")
        index, offset = divmod(handle - self.base, self.increment)
        if offset or index >= self.count:
            raise ValueError("descriptor outside the active heap")
        return index


@dataclass(frozen=True)
class Context:
    # Exact identities with generation. No equality based on hashes.
    recording: int
    signature: int
    pipeline: int
    views: Heap
    samplers: int
    input_assembler: tuple
    raster: tuple
    targets: tuple


@dataclass(frozen=True)
class Root:
    # single_srv is an eligible one-entry promoted SRV table. fixed_table
    # is a prevalidated opaque table on the view heap. Raw views are VAs.
    kind: str
    width: int = 1
    stage: str = "vs"

    @property
    def cost(self):
        return 2 if self.kind in ("cbv", "raw_srv") else self.width


@dataclass(frozen=True)
class Draw:
    context: Context
    shape: tuple
    values: tuple
    args: tuple
    # The producer must have resolved all reads, pinned all lifetimes,
    # and proved that nothing observable intervenes. Unknown is a cut.
    proven: bool = False


def _uint(value, limit=MAX_U32):
    return type(value) is int and 0 <= value <= limit


def _valid(d):
    if (not isinstance(d, Draw) or d.proven is not True or not d.shape or len(d.shape) != len(d.values)
            or len(d.args) not in (4, 5) or sum(s.cost for s in d.shape) > 64):
        return False
    for i, value in enumerate(d.args):
        if len(d.args) == 5 and i == 3:
            if type(value) is not int or not -(2**31) <= value < 2**31:
                return False
        elif not _uint(value):
            return False
    for slot, value in zip(d.shape, d.values):
        if slot.stage not in ("vs", "ps") or not _uint(slot.width, 64) or not slot.width:
            return False
        if slot.kind == "constants":
            if type(value) is not tuple or len(value) != slot.width or not all(map(_uint, value)):
                return False
        elif slot.width != 1 or not _uint(value, MAX_U64) or value == 0:
            return False
        elif slot.kind in ("single_srv", "fixed_table"):
            try:
                d.context.views.index(value)
            except ValueError:
                return False
        elif slot.kind in ("cbv", "raw_srv"):
            if value % (256 if slot.kind == "cbv" else 4):
                return False
        else:
            return False
    return True


def _mapping(shape, indexed):
    # Optional second shader ABI. A table consumes one root DWORD. Use
    # that DWORD for a descriptor index in the same stage's constants.
    groups = {}
    if indexed:
        for stage in ("vs", "ps"):
            targets = [i for i, s in enumerate(shape) if s.stage == stage and s.kind == "constants"]
            tables = tuple(i for i, s in enumerate(shape) if s.stage == stage and s.kind == "single_srv")
            if tables and len(targets) == 1:
                groups[targets[0]] = tables
    omitted = {i for members in groups.values() for i in members}
    return tuple((i, groups.get(i, ())) for i in range(len(shape)) if i not in omitted)


def _physical(d, mapping):
    values = []
    for i, members in mapping:
        value = d.values[i]
        if members:
            value += tuple(d.context.views.index(d.values[j]) for j in members)
        values.append(value)
    return tuple(values)


@dataclass(frozen=True)
class Packet:
    context: Context
    shape: tuple
    mapping: tuple
    draw_indexed: bool
    inherited: tuple  # None means changed by the command signature
    restore: tuple  # (original parameter, final value)
    count: int
    stride: int
    data: bytes
    direct_call_floor: int

    @property
    def indexed_tables(self):
        return len(self.mapping) != len(self.shape)

    @property
    def host_calls(self):
        # Single ExecuteIndirect, conservative full inherited setup, exact
        # post-state restoration. Charge both PSO and root changes each way
        # for a hypothetical ABI switch. No command signature creation here.
        return (1 + sum(v is not None for v in self.inherited) + len(self.restore)
                + 4 * self.indexed_tables)


def _encode(run, mapping):
    first = run[0]
    rows = [_physical(draw, mapping) for draw in run]
    inherited = tuple(v if all(row[i] == v for row in rows) else None for i, v in enumerate(rows[0]))
    indirect = [i for i, value in enumerate(inherited) if value is None]
    alternate = len(mapping) != len(first.shape)
    restores = range(len(first.shape)) if alternate else indirect
    restore = tuple((i, run[-1].values[i]) for i in restores)
    indexed = len(first.args) == 5
    data = bytearray()
    for row, draw in zip(rows, run):
        for i in indirect:
            v = row[i]
            if isinstance(v, tuple):
                data.extend(struct.pack(f"<{len(v)}I", *v))
            else:
                if first.shape[mapping[i][0]].kind not in ("raw_srv", "cbv"):
                    raise ValueError("descriptor tables cannot be indirect arguments")
                data.extend(struct.pack("<Q", v))
        data.extend(struct.pack("<IIIiI" if indexed else "<IIII", *draw.args))
    # Even if the first direct draw inherits every value for free, each
    # changed root and each draw still needs a call on the original path.
    floor = len(run) + sum(a != b for prev, cur in zip(run, run[1:])
                           for a, b in zip(prev.values, cur.values))
    return Packet(first.context, first.shape, mapping, indexed, inherited, restore,
                  len(run), len(data) // len(run), bytes(data), floor)


def compile_packets(stream, indexed=False, budget=1 << 20):
    """Return unchanged commands or whole packets, preserving chronological order."""
    result = []
    at = 0
    while at < len(stream):
        first = stream[at]
        if not _valid(first):
            result.append(first)
            at += 1
            continue
        mapping = _mapping(first.shape, indexed)
        fixed = [i for i, _ in mapping if first.shape[i].kind in ("single_srv", "fixed_table")]
        end = at + 1
        while end < min(len(stream), at + MAX_DRAWS):
            d = stream[end]
            if (not _valid(d) or d.context != first.context or d.shape != first.shape
                    or len(d.args) != len(first.args) or any(d.values[i] != first.values[i] for i in fixed)):
                break
            end += 1
        run = stream[at:end]
        candidate = _encode(run, mapping) if len(run) > 1 else None
        if (candidate and candidate.host_calls < candidate.direct_call_floor
                and len(candidate.data) <= budget):
            result.append(candidate)
            budget -= len(candidate.data)
        else:
            result.extend(run)
        at = end
    return result


def interpret(packet):
    """Read records according to the signature, separately from the encoder."""
    p = packet
    if (not 2 <= p.count <= MAX_DRAWS or p.mapping != _mapping(p.shape, p.indexed_tables)
            or len(p.inherited) != len(p.mapping) or p.stride % 4 or p.stride <= 0
            or len(p.data) != p.count * p.stride):
        raise ValueError("bad command layout")
    rows = []
    for n in range(p.count):
        at = n * p.stride
        end = (n + 1) * p.stride
        roots = [None] * len(p.shape)
        for field, (slot, members) in zip(p.inherited, p.mapping):
            spec = p.shape[slot]
            if field is None:
                if spec.kind == "constants":
                    words = spec.width + len(members)
                    if at + 4 * words > end:
                        raise ValueError("truncated root constants")
                    field = struct.unpack_from(f"<{words}I", p.data, at)
                    at += 4 * words
                elif spec.kind in ("raw_srv", "cbv"):
                    field = int.from_bytes(p.data[at:at + 8], "little")
                    at += 8
                else:
                    raise ValueError("unsupported indirect argument")
            if members:
                if len(field) != spec.width + len(members):
                    raise ValueError("wrong packed constant count")
                roots[slot] = field[:spec.width]
                for destination, index in zip(members, field[spec.width:]):
                    heap = p.context.views
                    if not 0 <= index < heap.count:
                        raise ValueError("descriptor index out of bounds")
                    roots[destination] = heap.base + heap.increment * index
            else:
                roots[slot] = field
        size = 20 if p.draw_indexed else 16
        if at + size != end:
            raise ValueError("wrong byte stride")
        args = tuple(int.from_bytes(p.data[i:i + 4], "little", signed=p.draw_indexed and i == at + 12)
                     for i in range(at, end, 4))
        d = Draw(p.context, p.shape, tuple(roots), args, True)
        if not _valid(d):
            raise ValueError("invalid replayed draw")
        rows.append(d)
    # ExecuteIndirect clears all roots it writes. Switching back from the
    # alternate layout invalidates the entire original signature.
    after = [None] * len(p.shape) if p.indexed_tables else list(p.inherited)
    expected = tuple(i for i, v in enumerate(after) if v is None)
    if tuple(i for i, _ in p.restore) != expected:
        raise ValueError("missing or extraneous root restore")
    for slot, value in p.restore:
        after[slot] = value
    if tuple(after) != rows[-1].values:
        raise ValueError("root state not restored")
    return rows


def verify(stream, plan):
    observed = []
    for command in plan:
        if isinstance(command, Packet):
            observed.extend(interpret(command))
        else:
            observed.append(command)
    if list(stream) != observed:
        raise ValueError("draw checkpoint or external event mismatch")


def example(changing_tables, count=32):
    ctx = Context(1, 2, 3, Heap(4, 1, 1 << 40, 32, 256), 5, ("triangles", 6), (7,), (8,))
    shape = (Root("constants", 3), Root("cbv"), Root("single_srv"), Root("raw_srv"),
             Root("fixed_table", stage="ps"))
    return [Draw(ctx, shape, ((0, n, 0xffffffff), (1 << 36) + n * 256,
                              ctx.views.base + (n if changing_tables else 1) * 32,
                              0x100000004 + n * 4, ctx.views.base + 224),
                 (36, 1, n, -n, 0), True) for n in range(count)]


if __name__ == "__main__":
    for changing in (False, True):
        for indexed in (False, True):
            stream = example(changing)
            plan = compile_packets(stream, indexed)
            verify(stream, plan)
            packets = [p for p in plan if isinstance(p, Packet)]
            print(json.dumps(dict(synthetic=True, changing_tables=changing, indexed=indexed,
                                  packets=len(packets), draws_in_packets=sum(p.count for p in packets),
                                  bytes=sum(len(p.data) for p in packets),
                                  modeled_calls_in_packets=sum(p.host_calls for p in packets),
                                  direct_call_floor_for_same_draws=sum(p.direct_call_floor for p in packets))))
