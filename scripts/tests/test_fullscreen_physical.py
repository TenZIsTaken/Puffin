"""Synthetic and adversarial physical inventories, with and without a PSO."""

import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from native.fullscreen import inventory, physical
from native.fullscreen.original import check

try:
    from blake3 import blake3
except ImportError:
    blake3 = None


def edited(text, index, value):
    values = json.loads(text)
    values[index] = value
    return json.dumps(values)


@unittest.skipUnless(blake3, "sealed inventories require blake3")
class Physical(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "grade.fsprobe"
        self.path.mkdir()
        self.log = self.path.parent / "launcher.log"
        self.slots = list(range(737860, 737883))
        self.offsets = [0, 1536, 1792]
        self.words = [0x80000000 | (o >> 4) for o in self.offsets] + self.slots
        shifts = [4, 12, 8]
        self.f = f = dict(
            complete="false", replay_allowed="false", missing="standalone_replay",
            list="81", submission_receipt="launcher", presents_at_record="9",
            width="4", height="3", format="28", row_bytes="16",
            vertex="7affbd5bbaa830f3", pixel="7c649c422f6208e4", pixel_blake3=inventory.ORIGINAL,
            draw_kind="direct", draw="[3, 1, 3, 0]", topology="Some(5)", title_topology="5",
            expanded="false", vertex_slots="1", inputs="1", vertex_capacity="7",
            root_constants="Some((2, 12))", root_srvs="[(252, 3), (253, 4)]",
            pixel_words=json.dumps([0] * 8 + [0, 2304, 0, 0]),
            table_indices=json.dumps([114, 113, 112, 4, 6, 75, 110, 76, 108, 21, 109, 101,
                                      111, 94, 90, 104, 96, 107, 78, 103, 72, 80, 86, 73, 77, 105]),
            table_words=json.dumps(self.words), shift_buffer_bound="true", twin_heap_start="4096",
            twin_expected=json.dumps(self.words[:3]), twin_direct="[true, true, true]",
            twin_blake3=inventory.TRIAL, physical_ps=physical.VERSION,
            physical_gpu_shifts=json.dumps(shifts), physical_vs=physical.VERSION,
            vs_scope="bindings_only", vs_access_proven="false",
            vs_list="81 part=0 frame=2 refresh=0 indirect=1 descriptors=8 textures=6 live=9 root_generation=2",
            vs_position="POSITION0 format=16 slot=0 stride=8 size=56 width=64 offsets=[24, 32, 40] bytes=8",
            vs_b128_space1="cbv param=1 table=1 entry=6 record_size=256 bytes=48 aligned256=true source=Fed { offset: 256 }",
            vs_texture="Texture2D source=Word(2) b0_param=0 table=0 entry=4 slot=737894 path=Staged view_mip=0 xy=0,0 channels=xy",
            vs_program_blake3=physical.PROGRAM["indexed"], vs_addressing="indexed",
            vs_physical_srv="[737894, 810, 2, 0, 3, 256, 128, 1, 1, 15, 1, 0, 0, 0]",
            vs_physical_view="[16, 4, 5768, 0, 0, 1, 0, 0, 0, 0]",
            vs_ia_resource="[0, 64, 0, 2]", vs_cbv_resource="[1, 65536, 4, 1, 256, 48]",
            vs_cbv_path="fed",
        )
        for i in range(26):
            f[f"recording_view[{i}]"] = "None"
        for i, n in enumerate((1360, 80, 64)):
            offset = self.offsets[i]
            f[f"recording_view[{i}]"] = f"Some(({i}, 0, 0, Constant({4096 + offset}, {n})))"
            f[f"physical_cbv[{i}]"] = json.dumps([0, offset, n])
            self.pixel(i, 0, n, 1)
        dimensions = [1, 1, 1, 4, 4, 4, 5, 8, 4, 4, 2, 8, 4, 8, 4, 8, 8, 1, 4, 2, 1, 2, 4]
        for i, dim in enumerate(dimensions):
            if dim == 1:
                raw = i < 3
                size = {0: 8, 1: 1536, 2: 64, 17: 16, 20: 32}[i]
                desc = [1, 65536, 1, 1, 1, 0, 1, 0, 1, 4]
                view = [39 if raw else 2, 1, 5768, 0, 4, 0, size // (4 if raw else 16), 0, int(raw), 0]
                self.pixel(i + 3, 0, size, 1)
            else:
                # Nonzero mip selection, two array slices from slice one,
                # and a true 3D volume (all depth rows in a single file).
                w, h, depth = {2: (16, 1, 1), 4: (16, 8, 1), 5: (128, 128, 4), 8: (16, 8, 8)}[dim]
                desc = [{2: 2, 4: 3, 5: 3, 8: 4}[dim], w, h, depth, 2, 27, 1, 0, 0, 0]
                view = [28, dim, 5768, 0, 1, 1] + ([1, 2, 0, 0] if dim == 5 else [0] * 4)
                for j in range(2 if dim == 5 else 1):
                    self.pixel(i + 3, j, w // 2 * 4, max(h // 2, 1) * (4 if dim == 8 else 1))
            f[f"physical_srv[{i}]"] = json.dumps([self.slots[i], 300 + i, i + 1, shifts[i] if i < 3 else 0] + desc)
            f[f"physical_view[{i}]"] = json.dumps(view)
        for name, n in (("positions", 24), ("b128", 48), ("texel", 8)):
            blob = bytes(range(n))
            (self.path / f"vs_{name}.bin").write_bytes(blob)
            f[f"vs_file[{name}]"] = f"{n},1,{blake3(blob).hexdigest()}"
        for name in ("before", "after", "repeat", "trial"):
            blob = bytes([int(name != "before")]) * 48
            (self.path / f"{name}.bin").write_bytes(blob)
            f[name + "_blake3"] = blake3(blob).hexdigest()
        self.seal()

    def pixel(self, i, j, width, rows, blob=None):
        if blob is None:
            blob = bytes([i + j]) * (width * rows)
        (self.path / f"ps_{i:02}_{j:03}.bin").write_bytes(blob)
        self.f[f"physical_file[{i},{j}]"] = f"{width},{rows},{blake3(blob).hexdigest()}"

    def seal(self, overrides=None, extra="", version=3):
        fields = {**self.f, **(overrides or {})}
        data = (f"FS_PROBE_{version}\n" + "".join(f"{k}={v}\n" for k, v in fields.items() if v is not None) + extra).encode()
        (self.path / "inventory.txt").write_bytes(data)
        self.log.write_text(f"fullscreen recording closed once list=81 inventory={blake3(data).hexdigest()}\n",
                            encoding="utf-8")

    def bad(self, **overrides):
        self.seal(overrides)
        with self.subTest(keys=list(overrides)), self.assertRaises((ValueError, KeyError, OSError)):
            inventory.inspect(self.path)

    def test_both_stages_and_single_receipt_do_not_grant_replay(self):
        with self.assertRaisesRegex(ValueError, "requires the physical original-input format"):
            check.stream(self.path)
        result = inventory.inspect(self.path, require_physical=True)
        self.assertEqual(result["physical"], physical.inspect(self.path))
        self.assertTrue(result["physical"]["verified"])
        self.assertEqual(result["physical"]["files"], 30)
        self.assertEqual(result["physical"]["descriptor_slots"], 24)
        self.assertFalse(result["complete"] or result["replay_allowed"])
        self.assertFalse(result["physical"]["complete"] or result["physical"]["replay_allowed"])
        self.log.write_text(self.log.read_text() * 2)
        with self.assertRaisesRegex(ValueError, "receipt"):
            physical.inspect(self.path)

    def test_v4_missing_pipeline_or_dynamic_state_denied(self):
        self.seal(version=4)
        with self.assertRaisesRegex(ValueError, "original graphics state"):
            check.stream(self.path)

    def test_dynamic_selector_and_original_reader(self):
        # Isolate the dynamic reader. Fake static files never reach a driver.
        for name in physical.PSO_FILES:
            (self.path / name).write_bytes(b".")
            self.f[Path(name).stem] = "1," + blake3(b".").hexdigest()
        self.f.update(
            missing="independent_inputs,original_output_replay", format="24",
            target="D3D12_RESOURCE_DESC { Dimension: D3D12_RESOURCE_DIMENSION(3), Alignment: 65536, "
                   "Width: 4, Height: 3, DepthOrArraySize: 1, MipLevels: 1, Format: DXGI_FORMAT(24), "
                   "SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Layout: D3D12_TEXTURE_LAYOUT(0), "
                   "Flags: D3D12_RESOURCE_FLAGS(5) }",
            rtv="Some((24, 4))", stencil="Some(255)", dynamic_rtv="[24, 4, 0, 0]",
            dynamic_stencil="255", dynamic_scissor="[0, 0, 4, 3]", dynamic_blend="[0, 0, 0, 0]",
            dynamic_viewport="[0, 0, 1082130432, 1077936128, 0, 1065353216]",
            dynamic_vertex="[0, 0, 737894, 0]")
        self.seal(version=4)
        with self.assertRaises(ValueError):
            check.stream(self.path)
        with patch("native.fullscreen.pso.inspect", return_value=dict(vs_addressing="indexed")):
            blob, result = check.stream(self.path)
            self.assertEqual(blob[:8], b"PFGOR001")
            self.assertEqual(int.from_bytes(blob[44:48], "little"), 5)
            self.assertEqual(result["missing"], ["original_output_replay"])
            self.assertFalse(result["complete"] or result["replay_allowed"])
            for name, value in (
                    ("dynamic_scissor", "[0, 0, 4, 4]"), ("dynamic_stencil", "0"),
                    ("dynamic_blend", "[0, 0, 2139095040, 0]"), ("dynamic_unused", "0"),
                    ("dynamic_vertex", "[0, 1, 737894, 0]"), ("dynamic_vertex", "[0, 0, 737895, 0]"),
                    ("target", self.f["target"].replace("Width: 4", "Width: 8"))):
                self.seal({name: value}, version=4)
                with self.subTest(name=name), self.assertRaises(ValueError):
                    check.stream(self.path)

    def test_table_variant_and_dynamic_single(self):
        self.seal(dict(vs_program_blake3=physical.PROGRAM["table"], vs_addressing="table",
                       root_constants="Some((3, 12))", root_srvs="[(253, 5), (252, 4)]",
                       vs_texture=self.f["vs_texture"].replace("Word(2)", "Table(2)").replace(
                           "737894 path=Staged", "610000 path=Single"),
                       vs_physical_srv=edited(self.f["vs_physical_srv"], 0, 610000)))
        self.assertTrue(physical.inspect(self.path)["verified"])

    def test_bundle_must_agree_with_independent_physical_shifts(self):
        packet = json.dumps([*self.slots, 0])
        self.f.update(twin_blake3=inventory.BUNDLE, twin_indices=packet, twin_gpu_indices=packet,
                      raw_shift_slots=json.dumps(self.slots[:3]), raw_shift_bytes="[4, 12, 8]",
                      twin_bundle_bias=str(0x080C04), twin_bundle_count="23", twin_bundle_first="606784")
        self.seal()
        self.assertTrue(physical.inspect(self.path)["verified"])
        # A self-consistent twin bias and selector pair still conflicts
        # with the original shift buffer read at capture.
        self.bad(raw_shift_bytes="[0, 12, 8]", twin_bundle_bias=str(0x080C00))

    def test_cross_stage_publication_requires_matching_first_texel(self):
        source = json.loads(self.f["physical_srv[3]"])
        source[2] = 2  # local VS identifier
        view = json.loads(self.f["physical_view[3]"])
        view[4] = 0
        self.f["physical_view[3]"] = self.f["vs_physical_view"] = json.dumps(view)
        self.f["vs_physical_srv"] = json.dumps(source)
        self.f["vs_texture"] = self.f["vs_texture"].replace("737894", str(source[0]))
        self.pixel(6, 0, 64, 8)
        path = self.path / "vs_texel.bin"
        for byte in (6, 7):
            data = bytes([byte]) * 4
            path.write_bytes(data)
            self.seal({"vs_file[texel]": f"4,1,{blake3(data).hexdigest()}"})
            if byte == 6:
                self.assertTrue(physical.inspect(self.path)["verified"])
            else:
                with self.assertRaisesRegex(ValueError, "overlapping"):
                    physical.inspect(self.path)

    def test_partial_and_failed_trials_never_pass_the_required_gate(self):
        altered = b"X" * 48
        (self.path / "trial.bin").write_bytes(altered)
        self.f["trial_blake3"] = blake3(altered).hexdigest()
        self.seal()
        self.assertFalse(inventory.inspect(self.path)["physical"]["verified"])
        with self.assertRaises(ValueError):
            physical.inspect(self.path)
        (self.path / "trial.bin").write_bytes((self.path / "after.bin").read_bytes())
        self.f["trial_blake3"] = self.f["after_blake3"]
        for key in tuple(self.f):
            if key.startswith("vs_") or key == "physical_vs":
                del self.f[key]
        for p in self.path.glob("vs_*.bin"):
            p.unlink()
        self.seal(dict(vs_unavailable="binding", vs_payload_unavailable="binding"))
        partial = inventory.inspect(self.path)["physical"]
        self.assertTrue(partial["pixel"])
        self.assertFalse(partial["verified"] or partial["vertex"])
        with self.assertRaises(ValueError):
            physical.inspect(self.path)
        self.bad()

    def test_stale_table_shift_extent_descriptor_and_resource_mutations(self):
        f = self.f
        for key, index, value in [
            ("table_words", 5, 0), ("table_indices", 3, 5), ("pixel_words", 8, 32),
            ("physical_cbv[0]", 1, 16), ("physical_cbv[1]", 2, 72), ("physical_cbv[2]", 0, 1),
            ("physical_gpu_shifts", 1, 4), ("physical_gpu_shifts", 2, 16),
            ("physical_srv[0]", 3, 12), ("physical_srv[1]", 1, 300),
            ("physical_srv[2]", 2, 4), ("physical_srv[3]", 0, 606783),
            ("physical_srv[2]", 5, 79), ("physical_view[1]", 6, 383),
            ("physical_view[0]", 4, 1), ("physical_view[1]", 5, 1),
            ("physical_view[4]", 2, 0), ("physical_view[6]", 6, 3),
            ("physical_view[6]", 7, 1), ("physical_view[6]", 4, 2),
            ("physical_view[6]", 8, 1), ("physical_view[7]", 1, 5),
            ("physical_view[7]", 9, 1), ("physical_srv[7]", 5, 17_000),
            ("physical_srv[7]", 7, 3), ("physical_srv[7]", 10, 2),
            ("physical_srv[7]", 13, 2), ("physical_view[8]", 0, 16),
            ("physical_view[17]", 6, 0), ("physical_view[20]", 6, 1),
            ("physical_view[20]", 8, 1), ("physical_view[8]", 6, True),
        ]:
            with self.subTest(key=key, index=index):
                self.bad(**{key: edited(f[key], index, value)})
        self.bad(**{"physical_file[9,1]": None})
        self.bad(physical_ps="future")
        self.bad(physical_unavailable="refused")
        self.bad(root_srvs="[(252, 3), (252, 4)]")

    def test_vs_epoch_layout_slot_and_range_mutations(self):
        for key, old, new in [
            ("vs_list", "81", "82"), ("vs_list", "live=9", "live=0"),
            ("vs_list", "indirect=1", "indirect=0"), ("vs_position", "24, 32", "24, 36"),
            ("vs_position", "stride=8", "stride=4"), ("vs_position", "size=56", "size=47"),
            ("vs_b128_space1", "param=1", "param=2"), ("vs_b128_space1", "256", "47"),
            ("vs_b128_space1", "offset: 256", "offset: 0"), ("vs_texture", "Word(2)", "Word(3)"),
            ("vs_texture", "Staged", "Single"), ("vs_texture", "737894", "737895"),
            ("vs_physical_srv", "810", "300"), ("vs_physical_view", "16", "15"),
            ("vs_ia_resource", "64", "63"), ("vs_cbv_resource", "65536", "511"),
            ("vs_cbv_resource", "256", "260"), ("vs_cbv_resource", "48", "40"),
        ]:
            with self.subTest(key=key, before=old):
                self.bad(**{key: self.f[key].replace(old, new)})
        self.bad(vs_program_blake3=physical.PROGRAM["table"])
        self.bad(vs_cbv_path="upload_block")
        self.bad(vs_payload_unavailable="failed")
        self.bad(vertex_capacity="6")
        self.bad(**{"vs_file[texel]": self.f["vs_file[texel]"].replace("8,1,", "4,2,")})

    def test_repeated_slots_and_overlapping_ranges_must_read_identical_bytes(self):
        self.f["table_words"] = edited(self.f["table_words"], 25, self.slots[5])
        for name in ("srv", "view"):
            self.f[f"physical_{name}[22]"] = self.f[f"physical_{name}[5]"]
        self.bad()
        self.pixel(25, 0, 32, 4, (self.path / "ps_08_000.bin").read_bytes())
        self.seal()
        self.assertEqual(physical.inspect(self.path)["descriptor_slots"], 23)
        self.bad(**{"physical_srv[22]": edited(self.f["physical_srv[22]"], 2, 23)})
        self.bad(**{"physical_srv[22]": edited(self.f["physical_srv[22]"], 1, 901)})
        self.bad(**{"physical_view[22]": edited(self.f["physical_view[22]"], 0, 29)})
        # An apparently self-consistent CBV is actually a different snapshot
        # of overlapping bytes. Rewrite every independent address receipt.
        offset = 256
        self.f["recording_view[1]"] = f"Some((1, 0, 0, Constant({4096+offset}, 80)))"
        self.f["physical_cbv[1]"] = "[0, 256, 80]"
        for name in ("table_words", "twin_expected"):
            self.f[name] = edited(self.f[name], 1, 0x80000010)
        self.bad()
        self.pixel(1, 0, 80, 1, bytes(80))
        self.seal()
        self.assertTrue(physical.inspect(self.path)["verified"])

    def test_absent_extra_duplicate_linked_and_changed_file_refusals(self):
        self.seal(extra="physical_ps=" + physical.VERSION + "\n")
        with self.assertRaises(ValueError):
            physical.inspect(self.path)
        self.bad(**{"physical_file[03,0]": self.f["physical_file[3,0]"]})
        self.bad(**{" PHYSICAL_file[3,0] ": self.f["physical_file[3,0]"]})
        self.bad(**{"physical_srv[23]": self.f["physical_srv[0]"]})
        self.bad(**{"vs_file[../escape]": self.f["vs_file[texel]"]})
        self.seal()
        extra = self.path / "ps_28_000.bin"
        extra.write_bytes(b"")
        with self.assertRaisesRegex(ValueError, "unexpected files"):
            inventory.inspect(self.path)
        extra.unlink()
        image = self.path / "vs_positions.bin"
        other = self.path.parent / "alias"
        os.link(image, other)
        with self.assertRaisesRegex(ValueError, "link"):
            inventory.inspect(self.path)
        other.unlink()
        image.write_bytes(b"x" * 24)
        with self.assertRaisesRegex(ValueError, "digest"):
            inventory.inspect(self.path)
        image.write_bytes(b"x" * 25)
        with self.assertRaisesRegex(ValueError, "size"):
            inventory.inspect(self.path)
        image.unlink()
        with self.assertRaisesRegex(ValueError, "missing"):
            inventory.inspect(self.path)


class PhysicalLayout(unittest.TestCase):
    def test_plane_zero_depth_and_array_subresource_equations(self):
        d = (3, 64, 32, 6, 3, 19, 1, 0, 0, 2)
        view = (21, 5, 5768, 0, 1, 1, 2, 3, 0, 0)
        self.assertEqual(physical.plane(d, view), physical.Plane(128, 16, 7, 3, 3))
        for index, value in [(0, 41), (2, 5769), (4, 3), (5, 2), (6, 4), (8, 1)]:
            bad = list(view)
            bad[index] = value
            with self.assertRaises(ValueError):
                physical.plane(d, bad)
        with self.assertRaises(ValueError):
            physical.plane(d, view, vertex=True)

    def test_checked_high_buffer_offsets_and_minimum_raw_reach(self):
        desc = (1, 1 << 36, 1, 1, 1, 0, 1, 0, 1, 4)
        view = (39, 1, 5768, 0, 4, 1, 384, 0, 1, 0)
        self.assertEqual(physical.buffer_span(desc, view, 12, True, 1524), ((1 << 34) + 16, 1536))
        for index, value in [(4, 1), (5, 4), (5, 0xffffffff), (6, 383), (6, 2**23), (8, 0)]:
            bad = list(view)
            bad[index] = value
            with self.assertRaises(ValueError):
                physical.buffer_span(desc, bad, 12, True, 1524)


if __name__ == "__main__":
    unittest.main()
