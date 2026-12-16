"""Independent placement and range checks for the private grading reader."""
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from native.fullscreen import physical


class SlabEvidence(unittest.TestCase):
    def test_pixel_slab_rejects_aliases_and_inconsistent_views(self):
        key = "physical_slab[0]"
        fields = {key: "[7, 96, 1, 0, 0, 192]"}
        audit = physical.Audit(None, fields)
        audit.slab(key, "ps", 7, 65536, 4, 96)
        self.assertIn(key, audit.keys)
        other = "physical_slab[2]"
        for value in [None, "[7, 97, 1, 0, 0, 192]", "[7, 96, 4, 3, 1, 192]"]:
            if value:
                fields[other] = value
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, "inconsistent"):
                audit.slab(other, "ps", 7, 65536, 4, 64)
        fields[other] = fields[key]
        audit.slab(other, "ps", 7, 65536, 4, 64)
        for owner, width, flags, end in [
            (8, 65536, 4, 96), (0, 65536, 4, 96), (7, 96, 4, 96), (7, 131072, 4, 96),
            (7, 65536, 0, 96), (7, 65536, 4, 97),
        ]:
            with self.subTest(owner=owner, width=width, flags=flags, end=end), self.assertRaises(ValueError):
                physical.Audit(None, fields).slab(key, "ps", owner, width, flags, end)
        # Resource zero is the one fed backing and cannot be an ownedslab.
        fields[key] = "[0, 96, 1, 0, 0, 192]"
        with self.assertRaises(ValueError):
            physical.Audit(None, fields).slab(key, "ps", 0, 65536, 4, 96)

    def test_vertex_requires_both_placement_receipts_on_shared_custom_heap(self):
        f = dict(physical_vs=physical.VERSION, vs_scope="bindings_only", vs_access_proven="false",
                 vs_addressing="indexed", vs_program_blake3=physical.PROGRAM["indexed"],
                 draw="[3, 1, 3, 0]", draw_kind="direct", topology="Some(5)", title_topology="5",
                 expanded="false", vertex_slots="1", inputs="1", vertex_capacity="7", list="8",
                 vs_list="8 part=0 frame=1 refresh=2 indirect=1 descriptors=2 textures=3 live=4 root_generation=1",
                 vs_position="POSITION0 format=16 slot=0 stride=8 size=56 width=65536 offsets=[24, 32, 40] bytes=8",
                 vs_ia_resource="[0, 65536, 4, 4]", vs_cbv_resource="[0, 65536, 4, 4, 256, 48]",
                 vs_b128_space1="cbv param=1 table=1 entry=6 record_size=256 bytes=48 aligned256=true source=CachedAddress",
                 vs_cbv_path="shadow",
                 vs_texture="Texture2D source=Word(2) b0_param=0 table=0 entry=4 slot=737866 path=Staged view_mip=0 xy=0,0 channels=xy",
                 vs_physical_srv="[737866, 8, 2, 0, 3, 64, 16, 1, 1, 16, 1, 0, 0, 0]",
                 vs_physical_view="[16, 4, 5768, 0, 0, 1, 0, 0, 0, 0]")
        for name, n in (("positions", 24), ("b128", 48), ("texel", 8)):
            f[f"vs_file[{name}]"] = f"{n},1," + "a" * 64
        ia, cb = "vs_slab[ia]", "vs_slab[b128]"
        receipt = "[0, 512, 4, 3, 1, 192]"
        f[ia] = f[cb] = receipt
        audit = physical.Audit(None, f)
        audit.vertex()
        self.assertTrue({ia, cb} <= audit.keys)
        for name in [ia, cb]:
            bad = f.copy()
            del bad[name]
            with self.subTest(missing=name), self.assertRaises(ValueError):
                physical.Audit(None, bad).vertex()
        for index, value in [(0, 1), (1, 47), (1, 511), (1, 65537), (2, 1), (3, 2), (4, 2), (5, 0)]:
            proof = json.loads(receipt)
            proof[index] = value
            bad = dict(f, **{ia: json.dumps(proof), cb: json.dumps(proof)})
            with self.subTest(index=index, value=value), self.assertRaises(ValueError):
                physical.Audit(None, bad).vertex()
        with self.assertRaises(ValueError):
            physical.Audit(None, dict(f, vs_cbv_path="upload_block")).vertex()


if __name__ == "__main__":
    unittest.main()
