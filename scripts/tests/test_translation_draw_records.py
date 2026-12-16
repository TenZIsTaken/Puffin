"""Offline synthetic coverage and cost checks. No title data or device."""
from dataclasses import replace
import importlib.util
from pathlib import Path
import random
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_draw_records as d


def stage(kind, n=4, last=19, tables=0, bundle=0, views=0, shared=()):
    words = tuple((i, 1, 2, 0) for i in range(n-1)) + ((last, 0, d.abi.USER_ZERO, 0),)
    entries = tuple((i * 2, 0, i, 2) for i in range(tables))
    layout = d.abi.Layout(kind, words, views * 2, entries, bundle, 0)
    return d.Stage(layout, views, 0, frozenset(shared), False)


def packed(*words):
    return struct.pack(f"<{len(words)}I", *words)


class Cost(unittest.TestCase):
    def test_creation_stream_rejects_duplicates_and_ambiguous_topology(self):
        prefix = struct.pack("<BBQBQB", 2, 1, 12, 7, 79, 1)
        topology = packed(14, 4, 3)
        self.assertEqual(d.state(prefix + topology), d.State("ms", f"{79:016x}", f"{12:016x}", 3))
        for invalid in (prefix, prefix + topology * 2, prefix + topology[:-1], prefix + packed(14, 0),
                        prefix[:10] + bytes([1]) + prefix[11:] + topology):
            with self.assertRaises(ValueError):
                d.state(invalid)

    @unittest.skipUnless(importlib.util.find_spec("blake3"), "requires blake3")
    def test_verified_view_split_and_entry_rejection(self):
        def record(cbvs):
            body = (b"VSH5" + packed(5, 4) + b"DXBC" + packed(0, 0, 0)
                    + packed(len(cbvs)) + cbvs + packed(5) + bytes((128, 252, 253, 254, 255))
                    + packed(5) + bytes((0, 248, 252, 253, 254))
                    + bytes(7 * 4) + packed(1, 128, 3, 4) + packed(1, 128, 2, 3, 16)
                    + packed(0, 0, 1, 3, 1, 20, 2, 0, 0, 0))
            return body + d.history.b3(bytes(32) + body).digest()
        data = record(bytes((128, 3)))
        decoded = d.decode(data, bytes(32), b"")
        self.assertEqual((decoded.views, decoded.fixed_tables, decoded.shared), (10, 3, {253, 254, 255}))
        self.assertEqual(decoded.srvs, ((128, 2, 3, 16),))
        self.assertEqual(decoded.cbvs, ((128, 3, 4),))
        counts = d.remaining((decoded, decoded))
        self.assertEqual((counts["system_srvs"], counts["other_views"]), (3, 10))
        self.assertEqual((counts["scratch_tables"], counts["sampler_tables"], counts["uav_tables"]),
                         (2, 2, 2))
        for bad in (record(bytes((128, 128))), b"Z" + data[1:], data[:-1]):
            with self.assertRaises(ValueError):
                d.decode(bad, bytes(32), b"")

    def test_costs_include_existing_shared_parameters_only_once(self):
        stages = (stage("ms", views=3, shared=(253, 255)), stage("ps", views=3, shared=(254, 255)))
        costs = d.estimate(stages)
        self.assertEqual((costs["original"]["root_dwords"], costs["original"]["fresh_setters"]), (50, 7))
        direct, cbv = costs["original_combined"], costs["original_cbv"]
        self.assertEqual(direct["fresh_setters"], cbv["fresh_setters"])
        self.assertEqual((direct["root_dwords"], cbv["root_dwords"]), (50, 12))
        self.assertEqual((direct["inline_dwords"], cbv["inline_dwords"]), (40, 0))
        self.assertEqual((cbv["record_stride_bytes"], cbv["record_payload_bytes"]), (256, 160))
        self.assertEqual(costs["adaptive_cbv"]["record_payload_bytes"], 32)

    def test_adaptive_prefix_keeps_entire_sparse_bundle(self):
        # Six users, two singles and fourteen actual members. Gaps between
        # registers do not cost any extra *indices* in the projected ABI.
        m = stage("ms", 6, 18, 16, 14)
        self.assertEqual(d.project(m.layout, "original"), (20, 0, 2, 1))
        self.assertEqual(d.project(m.layout, "adaptive"), (8, 2, 0, 1))
        self.assertEqual(d.project(m.layout, "full"), (24, 16, 0, 0))
        as_one = stage("ms", tables=4, bundle=1)
        self.assertEqual(d.project(as_one.layout, "original"), (20, 0, 4, 0))

    def test_expanded_index_overflows_keep_the_same_population(self):
        p = stage("ps", 4, 19, 41, 41, views=6)
        costs = d.estimate((stage("ms", views=2), p))
        self.assertEqual(costs["full_combined"]["full_budget_fallbacks"], 1)
        self.assertEqual(costs["full_combined"]["tables"], 1)
        self.assertEqual(costs["full_cbv"]["full_budget_fallbacks"], 0)
        self.assertEqual(costs["full_cbv"]["promoted_srv_indices"], 41)
        q = stage("ps", 4, 19, 58, 58)
        wide = d.estimate((stage("ms"), q))
        self.assertEqual(wide["full_cbv"]["full_budget_fallbacks"], 1)
        self.assertEqual(wide["full_cbv"]["b0_dwords"], wide["adaptive_cbv"]["b0_dwords"])

    def test_selector_and_dynamic_zero_assumptions(self):
        layout = stage("ms").layout
        self.assertTrue(d.supported(layout))
        for tag in (d.abi.USER_ZERO - 1, d.abi.PROMOTED_SHIFTS + 1, 999):
            self.assertFalse(d.supported(replace(layout, users=layout.users[:-1] + ((19, 0, tag, 0),))))
        self.assertFalse(d.supported(replace(layout, users=((19, 1, d.abi.USER_ZERO, 0),))))
        shifts = replace(layout, users=layout.users + ((20, 0, d.abi.PROMOTED_SHIFTS, 0),))
        for reg, code in ((16, 11), (1, 139), (15, 11), (0, 63)):
            self.assertFalse(d.supported(replace(shifts, tables=((reg, 3, 4, code),), root_shifts=(0,))))
        self.assertFalse(d.supported(replace(layout, tables=((0, 3, 4, 11),))))
        self.assertTrue(d.supported(replace(shifts, tables=((0, 3, 4, 11),))))

    def test_base_states_are_never_a_draw_count(self):
        row = d.State("ms", "a", "b", 3)
        data = dict(a=stage("ms"), b=stage("ps"))
        result = d.summarize({row: 7, replace(row, pixel=""): 2}, data, set())
        self.assertEqual((result["modeled_states"], result["modeled_pairs"]), (7, 1))
        self.assertEqual(result["excluded_states"], {"single_stage": 2})
        self.assertEqual(result["per_state_sum"]["adaptive_cbv"]["record_stride_bytes"], 7 * 256)
        self.assertEqual(result["per_pair_sum"]["adaptive_cbv"]["record_stride_bytes"], 256)
        self.assertEqual(d.classify(row, data, {"b"}), "possible_replacement")
        for replacement, reason in ((None, "unknown_ordinary_key"),
                                    (replace(data["a"], linked=True), "required_mesh_link"),
                                    (stage("ms", last=63), "original_over_budget")):
            self.assertEqual(d.classify(row, dict(data, a=replacement), set()), reason)
        with self.assertRaises(ValueError):
            d.classify(row, dict(data, b=data["a"]), set())

    def test_raw_view_payload_spacing(self):
        s = replace(stage("ms", views=3), srvs=((128, 0, 0, 16), (129, 1, 0, 20), (130, 2, 0, 24)))
        self.assertEqual(d.srv_pressure((s, stage("ps")), dict(b0_dwords=56)),
                         dict(fits_width=1, views=3, extra_payload_bytes=32))
        self.assertEqual(d.srv_pressure((s, stage("ps")), dict(b0_dwords=60)), dict(over_width=1))

    def test_randomized_parameter_recount(self):
        rng = random.Random(645)
        for _ in range(600):
            def random_stage(kind):
                n = rng.randrange(32)
                return stage(kind, rng.randrange(1, 9), rng.randrange(8, 19), n, rng.randrange(n+1),
                             rng.randrange(5))
            stages = random_stage("ms"), random_stage("ps")
            if d.cost(stages, "original", "separate") is None:
                continue
            for arm, values in d.estimate(stages).items():
                params = [1] * values["tables"] + [2] * values["views"]
                if values["constant_blocks"]:
                    params.append(values["inline_dwords"])
                self.assertLessEqual(sum(params), 64)
                self.assertEqual(sum(params), values["root_dwords"])
                self.assertEqual(values["views"] + values["tables"] + values["constant_blocks"],
                                 values["fresh_setters"])
                self.assertEqual(values["b0_dwords"] % 4, 0)
                self.assertLessEqual(values["record_payload_bytes"], values["record_stride_bytes"])
                self.assertEqual(values["record_stride_bytes"], 256 if arm.endswith("cbv") else 0)


if __name__ == "__main__":
    unittest.main()
