"""Inspect a private grading inventory. Never emit shader inputs or a replay pack."""

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import fullscreen_reference as ref
from native.fullscreen import physical

ORIGINAL = "104f3b4fe5710bbbb8ded6eab537f1e48ac7ed74bc4ce79556f10a35cb11664e"
TRIAL = "7adccc5a9eaa1dd237d0420f0e9f9c7905eeb6e325a58692b8d4a4cf8d886d54"
COMPACT = "47335340d789ac73c661cb9f74d795c3ef240898e17ae43d08ab65ce803fd2b1"
BUNDLE = "30dfff441923b992c3cae67a454015a9f750df1bf45bfec142b4e6c3e440cfbe"
PACKED_FIELDS = {"twin_indices", "twin_gpu_indices", "raw_shift_slots", "raw_shift_bytes"}
BUNDLE_FIELDS = {"twin_bundle_first", "twin_bundle_count", "twin_bundle_bias"}
# descriptor/host.rs and host/grade_bundle.rs. The first single is
# reserved for the fixed fed view. Only the portable heap is supported.
FED = 606_783
STAGED_START = FED + (1 << 17)
NULL = 999_999
BUNDLE_SHAPES = (11, 11, 11, 2, 2, 2, 7, 4, 2, 2, 1, 4, 2, 4, 2, 4, 4, 10, 2, 1, 10, 1, 2)


def dwords(value, count):
    words = json.loads(value)
    if type(words) is not list or len(words) != count:
        raise ValueError("wrong dword count")
    return [ref.u32(v) for v in words]


def decimal(fields, name):
    value = fields.get(name, "")
    if type(value) is not str or not re.fullmatch(r"(?:0|[1-9][0-9]{0,9})", value):
        raise ValueError("invalid " + name)
    return ref.u32(int(value))


def invocation(fields):
    """Recheck the IA range evidence. This cannot establish actual index values."""
    def number(name):
        return decimal(fields, name)

    capacity = number("vertex_capacity")
    kind = fields.get("draw_kind")
    topology = fields.get("topology")
    if topology not in ("Some(4)", "Some(5)") or capacity < 3:
        raise ValueError("unsupported topology or insufficient vertices")
    if kind not in ("direct", "indexed"):
        raise ValueError("unsupported draw class")
    args = dwords(fields.get("draw", ""), 4 if kind == "direct" else 5)
    if args[:2] != [3, 1] or json.dumps(args) != fields["draw"]:
        raise ValueError("expected exactly one triangle")
    # Earlier list captures had no guest topology fields. No earlier
    # writer could authorize a strip, so both attestations are mandatory.
    strip = topology == "Some(5)"
    if strip or "title_topology" in fields or "expanded" in fields:
        if fields.get("expanded") != "false" or fields.get("title_topology") != ("5" if strip else "4"):
            raise ValueError("unproven physical topology")
    if strip and (kind != "direct" or args != [3, 1, 3, 0]):
        raise ValueError("unsupported strip invocation")
    end = args[2] + args[0]
    if kind == "direct":
        if "index_format" in fields or "index_bytes" in fields or end > capacity:
            raise ValueError("inconsistent direct vertex range")
    else:
        width = {57: 2, 42: 4}.get(number("index_format"))
        length = number("index_bytes")
        if not width or length % width or end * width > length:
            raise ValueError("invalid index range")
        # No readback of the current indices. The entire unsigned domain
        # must fit after the nonnegative signed vertex offset.
        if args[3] >= 2**31 or args[3] + 2**(width * 8) > capacity:
            raise ValueError("unproven indexed vertex range")
    return dict(kind=kind, args=args, vertex_capacity=capacity, topology=5 if strip else 4)


def bundle_fields(fields):
    keys = {name for name in fields if name.startswith("twin_bundle")}
    if keys != (BUNDLE_FIELDS if fields.get("twin_blake3") == BUNDLE else set()):
        raise ValueError("missing or unexpected fixed-table evidence")


def parse(data):
    lines = data.splitlines()
    if not lines or lines[0] not in ("FS_PROBE_1", "FS_PROBE_2", "FS_PROBE_3", "FS_PROBE_4"):
        raise ValueError("unknown probe format")
    fields = {}
    for line in lines[1:]:
        name, sep, value = line.partition("=")
        if not sep or name in fields or not value:
            raise ValueError("invalid inventory")
        fields[name] = value
    bundle_fields(fields)
    for key, expected in (
        ("complete", "false"), ("replay_allowed", "false"), ("vertex", "7affbd5bbaa830f3"),
        ("pixel", "7c649c422f6208e4"),
    ):
        if fields[key] != expected:
            raise ValueError("unexpected draw or unsupported eligibility claim")
    if lines[0] in ("FS_PROBE_3", "FS_PROBE_4"):
        if (fields.get("submission_receipt") != "launcher"
                or not re.fullmatch("[1-9][0-9]{0,19}", fields.get("list", ""))
                or int(fields["list"]) >= 2**64):
            raise ValueError("missing recording identity")
    elif "submission_receipt" in fields:
        raise ValueError("unexpected recording evidence in legacy inventory")
    if lines[0] == "FS_PROBE_1":
        if (fields.get("draw") != "[3, 1, 0, 0]" or
                {"draw_kind", "vertex_capacity", "index_format", "index_bytes"}.intersection(fields)):
            raise ValueError("invalid legacy draw")
    else:
        invocation(fields)
        if fields.get("pixel_blake3") != ORIGINAL:
            raise ValueError("unexpected grading shader digest")
    if not re.fullmatch(r"104f3b4fe5710bbb[0-9a-f]{48}", fields["pixel_blake3"]):
        raise ValueError("unrecognized original replacement")
    return fields


def tables(fields):
    if fields["table_words"] == "unavailable":
        return {"gpu_words": 0}
    ud = dwords(fields["pixel_words"], 12)
    layout = ref.reference(ref.SHADER.read_text(encoding="utf-8"))[1]
    indices = dwords(fields["table_indices"], len(layout))
    words = dwords(fields["table_words"], len(layout))
    kinds = Counter()
    same_index, inline, invalid = [], [], []
    constant_sizes = {}
    missing, typed_mismatch, typed_checked = [], [], 0
    typed_kinds = {"Buffer<float4>": 10, "Texture1D<float4>": 1, "Texture2D<float4>": 2,
                   "Texture2DArray<float4>": 7, "Texture3D<float4>": 4}
    for i, (view, idx, word) in enumerate(zip(layout, indices, words, strict=True)):
        base = ud[8 + int(view["table"] == "B")]
        if base % 32 or ref.u32(base + view["offset"]) // 32 != idx:
            raise ValueError("inconsistent lookup indices")
        # Hints only. A matching guest index does not prove the host
        # descriptor was immutable or that it addressed the requested data.
        hint = fields[f"recording_view[{i}]"]
        match = re.fullmatch(r"Some\(\((\d+), (\d+), (\d+), (\w+).*\)\)", hint)
        kinds[match[4] if match else "unavailable"] += 1
        if not match:
            missing.append(view["name"])
        if match and int(match[1]) == word:
            same_index.append(view["name"])
            if view["kind"] in typed_kinds and int(match[3]) != 0:
                typed_checked += 1
                if int(match[3]) != typed_kinds[view["kind"]]:
                    typed_mismatch.append(view["name"])
        if view["kind"] == "cbuffer":
            size = re.search(r"Constant\((\d+), (\d+)\)", hint)
            constant_sizes[view["name"]] = {
                "needed": view["required_bytes"], "guest": int(size[2]) if size else None,
                "guest_alignment_mod_256": int(size[1]) % 256 if size else None,
            }
            if word >> 31:
                inline.append(view["name"])
                if ((word << 4) & 0xffffffff) + view["required_bytes"] - 4 > 2147483584:
                    invalid.append(view["name"])
                continue
        if word >= 999999:
            invalid.append(view["name"])
    return dict(gpu_words=len(words), recording_view_kinds=dict(kinds),
                slot_number_agreements=len(same_index), inline_constants=inline,
                missing_recording_views=missing, typed_shapes_observed_at_same_index=typed_checked,
                typed_shape_disagreements=typed_mismatch,
                constant_bytes=constant_sizes, null_or_clamped=invalid)


def bundle_table(fields, sources, shifts):
    """Check necessary range and alias conditions. No claim of slot ownership."""
    first = decimal(fields, "twin_bundle_first")
    count = decimal(fields, "twin_bundle_count")
    bias = decimal(fields, "twin_bundle_bias")
    if count != 23 or first <= FED or first + count > STAGED_START:
        raise ValueError("invalid dynamic descriptor range")
    if bias != (shifts[0] | shifts[1] << 8 | shifts[2] << 16):
        raise ValueError("root bias disagrees with independent raw shift reads")
    # Repeated sources are legal, but one immutable descriptor cannot
    # have conflicting shapes or report two distinct t253 shifts.
    seen = {}
    for i, (slot, kind) in enumerate(zip(sources, BUNDLE_SHAPES, strict=True)):
        if not FED < slot < NULL or first <= slot < first + count:
            raise ValueError("invalid or overlapping fixed-table source")
        metadata = (kind, shifts[i] if i < 3 else 0)
        if seen.setdefault(slot, metadata) != metadata:
            raise ValueError("inconsistent reused descriptor")
    return dict(bundle_first=first, bundle_count=count, bundle_bias=bias)


def twin(fields, hashes, verified):
    """Only classify a trial with an exact same-list control and proven CBV offsets."""
    bundle_fields(fields)
    shader = fields.get("twin_blake3")
    if not verified or fields["pixel_blake3"] != ORIGINAL or shader not in (TRIAL, COMPACT, BUNDLE):
        raise ValueError("unverified twin or program identity")
    if "twin_unavailable" in fields or fields["shift_buffer_bound"] != "true":
        raise ValueError("incomplete comparison")
    start = int(fields["twin_heap_start"])
    direct = json.loads(fields["twin_direct"])
    if (not 0 < start < (1 << 64) or type(direct) is not list or len(direct) != 3
            or any(type(used) is not bool for used in direct)):
        raise ValueError("invalid heap or CBV copy flags")
    expected = dwords(fields["twin_expected"], 3)
    observed = dwords(fields["table_words"], 26)
    if expected != observed[:3]:
        raise ValueError("GPU used different CBV locations")
    packed = shader in (COMPACT, BUNDLE)
    table = {}
    if packed:
        if fields.get("submission_receipt") != "launcher" or not PACKED_FIELDS.issubset(fields):
            raise ValueError("incomplete mirrored slot evidence")
        indices = observed[3:] + [0]
        if any(dwords(fields[k], 24) != indices for k in ("twin_indices", "twin_gpu_indices")):
            raise ValueError("packed indices differ from original GPU table")
        slots = [min(word, 2_097_151) for word in indices[:3]]
        shifts = dwords(fields["raw_shift_bytes"], 3)
        if dwords(fields["raw_shift_slots"], 3) != slots or any(n not in (0, 4, 8, 12) for n in shifts):
            raise ValueError("unexpected raw shift coverage")
        if shader == BUNDLE:
            table = bundle_table(fields, observed[3:], shifts)
    elif PACKED_FIELDS.intersection(fields):
        raise ValueError("unexpected mirrored slot evidence")
    for i, needed in enumerate((1360, 80, 64)):
        view = re.fullmatch(r"Some\(\(\d+, \d+, \d+, Constant\((\d+), (\d+)\)\)\)",
                            fields[f"recording_view[{i}]"])
        if view is None or int(view[2]) < needed:
            raise ValueError("missing or short CBV")
        offset = int(view[1]) - start
        if (offset < 0 or offset % 16 or offset + needed > 0x7fff0000
                or expected[i] != (0x80000000 | (offset >> 4)) or (direct[i] and offset % 256)):
            raise ValueError("inconsistent inline CBV")
    if hashes["before"] == hashes["after"]:
        raise ValueError("original draw did not change target")
    if hashes["repeat"] != hashes["after"]:
        raise ValueError("original repeat diverged from title draw")
    result = dict(exact=hashes["trial"] == hashes["after"], direct_cbvs=direct,
                  scope="one draw on one command list")
    if packed:
        result.update(packed_indices=23, raw_shift_bytes=shifts, shader_blake3=shader, **table)
    return result


def recording(directory, fields, digest):
    """The first readback fence does not exclude subsequent submissions."""
    prefix = "fullscreen recording closed"
    expected = f' once list={fields["list"]} inventory={digest}'
    receipts = []
    with (directory.parent / "launcher.log").open(encoding="utf-8-sig") as log:
        for line in log:
            if "fullscreen recording submitted again" in line:
                raise ValueError("repeated recording")
            if prefix in line:
                receipts.append(line.rstrip("\r\n").partition(prefix)[2])
    if receipts != [expected]:
        raise ValueError("missing, duplicate or mismatched recording receipt")
    return dict(list=int(fields["list"]), submissions=1, inventory_blake3=digest)


def dynamic(f, mode):
    """Join the live VS selector and exact output state to the immutable PSO."""
    check = physical.check
    expected = {"dynamic_" + name for name in ("viewport", "scissor", "rtv", "blend", "stencil", "vertex")}
    check({k for k in f if k.strip().lower().startswith("dynamic_")} == expected, "unexpected dynamic fields")
    width, height = decimal(f, "width"), decimal(f, "height")
    vp = dwords(f["dynamic_viewport"], 6)
    scissor = dwords(f["dynamic_scissor"], 4)
    blend = dwords(f["dynamic_blend"], 4)
    stencil = physical.uint(f["dynamic_stencil"], 255)
    # Check the full GetDesc evidence independently of the typed RTV.
    target = re.fullmatch(
        r"D3D12_RESOURCE_DESC \{ Dimension: D3D12_RESOURCE_DIMENSION\(3\), Alignment: (?:0|65536), "
        rf"Width: {width}, Height: {height}, DepthOrArraySize: 1, MipLevels: 1, Format: DXGI_FORMAT\(24\), "
        r"SampleDesc: DXGI_SAMPLE_DESC \{ Count: 1, Quality: 0 \}, Layout: D3D12_TEXTURE_LAYOUT\(0\), "
        r"Flags: D3D12_RESOURCE_FLAGS\(([15])\) \}", f.get("target", ""))
    check(target, "unverified target allocation")
    check(vp == list(struct.unpack("<6I", struct.pack("<6f", 0, 0, width, height, 0, 1)))
          and scissor == [0, 0, width, height] and f["rtv"] == "Some((24, 4))"
          and dwords(f["dynamic_rtv"], 4) == [24, 4, 0, 0] and f["format"] == "24"
          and all((w & 0x7f800000) != 0x7f800000 for w in blend)
          and f["stencil"] == f"Some({stencil})", "inconsistent fullscreen output state")
    vertex = dwords(f["dynamic_vertex"], 4 if mode == "indexed" else 12)
    if "physical_vs" in f:
        check(f["vs_b128_space1"].startswith("cbv param=1 "), "wrong VS constant root")
        if mode == "indexed":
            check(f["vs_texture"].startswith("Texture2D source=Word(2) b0_param=0 ")
                  and vertex[1] == 0 and vertex[2] == physical.array(f, "vs_physical_srv", 14)[0],
                  "wrong indexed vertex texture")
        else:
            check(f["vs_texture"].startswith("Texture2D source=Table(2) b0_param=0 "),
                  "wrong table vertex texture")
    return dict(viewport=vp, scissor=scissor, blend=blend, stencil=stencil, vertex=vertex,
                target_flags=int(target[1]))


def inspect(directory, *, require_physical=False):
    path = directory / "inventory.txt"
    physical.regular(directory, directory=True)
    physical.regular(path)
    if path.stat().st_size > 65536:
        raise ValueError("oversized inventory")
    data = path.read_bytes()
    fields = parse(data.decode("utf-8"))
    has_payloads = physical.present(directory, fields)
    v4 = data.splitlines()[0] == b"FS_PROBE_4"
    archive = {k for k in fields if k.strip().lower().startswith("pso_")}
    if archive or any(k.strip().lower().startswith("dynamic_") for k in fields) or v4:
        from native.fullscreen import pso
        if not has_payloads or archive != pso.FIELDS:
            raise ValueError("incomplete original graphics state")
    if has_payloads:
        if fields.get("submission_receipt") != "launcher":
            raise ValueError("physical evidence requires final recording receipt")
        physical.preflight(directory)
    width, height, fmt, stride = (int(fields[k]) for k in ("width", "height", "format", "row_bytes"))
    bpp = 8 if 9 <= fmt <= 14 else 4 if 23 <= fmt <= 32 or fmt in (87, 88, 90, 91, 92, 93) else None
    if not bpp or not 0 < width <= 4096 or not 0 < height <= 2160 or stride != width * bpp:
        raise ValueError("invalid image layout")
    try:
        import blake3
    except ImportError:
        blake3 = None
    receipt = None
    if "submission_receipt" in fields:
        if not blake3:
            raise ValueError("BLAKE3 required for recording receipt")
        receipt = recording(directory, fields, blake3.blake3(data).hexdigest())
    hashes = {}
    names = ["before", "after"]
    paired = any(k in fields for k in ("twin_blake3", "twin_expected", "trial_blake3", "repeat_blake3", *PACKED_FIELDS))
    if paired:
        names += ["repeat", "trial"]
    for name in names:
        path = directory / (name + ".bin")
        if path.stat().st_size != height * stride:
            raise ValueError("incorrect image size")
        original = fields[name + "_blake3"]
        if not re.fullmatch("[0-9a-f]{64}", original):
            raise ValueError("missing capture digest")
        with path.open("rb") as stream:
            hashes[name] = hashlib.file_digest(stream, "sha256").hexdigest()
            if blake3:
                stream.seek(0)
                if hashlib.file_digest(stream, blake3.blake3).hexdigest() != original:
                    raise ValueError("capture digest mismatch")
    if (hashes["before"] == hashes["after"]) != (fields["before_blake3"] == fields["after_blake3"]):
        raise ValueError("inconsistent capture digest comparison")
    result = dict(replay_allowed=False, complete=False, missing=fields["missing"].split(","),
                presents_at_record=int(fields["presents_at_record"]), size=[width, height], format=fmt,
                image_sha256=hashes, capture_digests_verified=bool(blake3),
                target_changed=hashes["before"] != hashes["after"], tables=tables(fields))
    if "draw_kind" in fields:
        result["draw"] = invocation(fields)
    if receipt:
        result["recording"] = receipt
    if paired:
        result["twin"] = twin(fields, hashes, bool(blake3))
    elif "twin_unavailable" in fields:
        result["twin_unavailable"] = fields["twin_unavailable"]
    if has_payloads:
        result["physical"] = physical.validate(directory, fields, result)
    if archive:
        pipeline = pso.inspect(directory, fields)
        result["dynamic"] = dynamic(fields, pipeline["vs_addressing"])
        result["pipeline"] = pipeline
    if v4:
        if (fields["missing"] != "independent_inputs,original_output_replay"
                or not result["physical"]["pixel"] or not result["physical"]["vertex"]):
            raise ValueError("incomplete original inputs")
        if result["physical"]["verified"] and result["target_changed"]:
            result["original_input_check"] = True
            result["missing"] = ["original_output_replay"]
    if require_physical and not result.get("physical", {}).get("verified"):
        raise ValueError("verified VS and PS payloads with an exact twin are required")
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--require-twin", action="store_true")
    parser.add_argument("--require-physical", action="store_true",
                        help="require both stages' physical payloads and an exact same-list comparison")
    args = parser.parse_args()
    try:
        report = inspect(args.directory, require_physical=args.require_physical)
    except (KeyError, ValueError, OSError) as exc:
        parser.error(f"invalid or incomplete inventory ({exc})")
    print(json.dumps(report, indent=2))
    if not report.get("twin", {}).get("exact", not args.require_twin):
        raise SystemExit("CBV trial differed or was unavailable")
