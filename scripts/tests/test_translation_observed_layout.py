from hashlib import sha256
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_observed_layout as obs


def metadata():
    return obs.decode(dict(stage="Ms", form="base", root="9", width="8", indexed="1",
                           bundle="2", rows="0,0,Table,0|1,0,Other(266),0|2,0,Other(267),0|"
                           "3,1,Table,0|4,0,Other(268),256",
                           table="[(0, 0, 33, 11), (1, 0, 12, 130), (2, 1, 2, 1)]",
                           views="[]", cbvs="[]", root_srvs="[]", root_uavs="[]", packed="false"))


# Structural snippets for the independent SDK text reader. They are never
# assembled or executed and use arbitrary, synthetic view numbers.
LISTING = """define void @main() {
  %1 = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 0, i32 0, i32 0, i8 2 }, i32 0, i1 false)
  %2 = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %1, %dx.types.ResourceProperties { i32 13, i32 32 })
  %3 = call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %2, i32 0)
  %4 = extractvalue %dx.types.CBufRet.i32 %3, 1
  %5 = add i32 1, %4
  %6 = call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %2, i32 %5)
  %7 = extractvalue %dx.types.CBufRet.i32 %6, 0
  %8 = call %dx.types.Handle @dx.op.createHandleFromHeap(i32 218, i32 %7, i1 false, i1 false)
  %9 = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %8, %dx.types.ResourceProperties { i32 11, i32 0 })
  %10 = call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, %dx.types.Handle %9, i32 72, i32 undef, i8 1, i32 4)
  br label %11
; <label>:11
  %12 = call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, %dx.types.Handle %9, i32 76, i32 undef, i8 1, i32 4)
  br i1 false, label %11, label %13
; <label>:13
  ret void
}
"""


def analyze(listing, m=None):
    m = metadata() if m is None else m
    return obs.inspect_calls(m, obs.layout(m), obs.graph_of(listing))


class LayoutTests(unittest.TestCase):
    def test_budget_keeps_unmoved_suffix_bundle(self):
        p = obs.layout(metadata())
        self.assertEqual(p["retained"], 2)
        self.assertEqual(p["projections"], dict(singles=6, restore=6, coalesced=5))
        m = metadata()
        m.update(root=8, indexed=3, bundle=3)
        m["rows"][4:] = [(slot, "Other(268)", i) for i, slot in enumerate((0, 0, 1))]
        self.assertEqual(obs.layout(m)["projections"], dict(singles=7, restore=5, coalesced=5))

    def test_metadata_rejects_gaps_shapes_and_undercharging(self):
        for mutate in (lambda m: m.update(width=4), lambda m: m.update(root=8),
                       lambda m: m["table"].__setitem__(1, (3, 1, 0, 2)),
                       lambda m: m["table"].__setitem__(1, (1, 0, 33, 2)),
                       lambda m: m["table"].__setitem__(0, (0, 0, 33, 139)),
                       lambda m: m["rows"].__setitem__(-1, (0, "Other(268)", 0)),
                       lambda m: m["rows"].__setitem__(-1, (1, "Other(268)", 256)),
                       lambda m: m["rows"].__setitem__(0, (0, "Other(268)", 0)),
                       lambda m: m.update(views=[(128, 0, 2, 80)])):
            m = metadata()
            mutate(m)
            with self.assertRaises(ValueError):
                obs.layout(m)

    def test_dynamic_zero_and_static_compute(self):
        calls = analyze(LISTING)
        self.assertEqual((calls["sites"], calls["loop_sites"], calls["raw_sites"]), (2, 1, 2))
        self.assertEqual(calls["residual_heap_handles"], 0)
        m = metadata()
        m["stage"] = "Cs"
        m["rows"][1] = (0, "Constants", 1)
        static = LISTING.replace("%2, i32 %5)", "%2, i32 1)")
        self.assertEqual(analyze(static, m), calls)
        with self.assertRaises(ValueError):
            analyze(static)

    def test_refuses_different_projection_or_user(self):
        for before, after in (("%6, 0", "%6, 1"), ("%3, 1", "%3, 3"),
                              ("add i32 1", "add i32 0"),
                              ("i1 false, i1 false)", "i1 true, i1 false)"),
                              ("i1 false, i1 false)", "i1 false, i1 true)"),
                              ("i32 11, i32 0", "i32 2, i32 1033"),
                              ("rawBufferLoad", "rawBufferStore"),
                              ("br label %11", "%88 = add i32 %7, 1\n  br label %11")):
            with self.subTest(after=after), self.assertRaises(ValueError):
                analyze(LISTING.replace(before, after))

    def test_require_both_forms_and_exclude_replacements(self):
        base = dict(obs.layout(metadata()), sites=8, loop_sites=6, stage="Ps")
        programs = {"source": {"base": base, "quad": dict(base, projections=dict(
            singles=37, restore=8, coalesced=7))}}
        event = dict(ids=["source"], stages=["pixel"], known_replacement=False,
                     matched=True, balanced_ms_per_frame=0.02)
        results = obs.candidates(event, programs)
        self.assertFalse(results["plans"]["singles"]["fits"])
        self.assertTrue(results["plans"]["restore"]["no_stage_growth"])
        self.assertEqual(results["costs"]["quad"]["sites"], 8)
        event["known_replacement"] = True
        self.assertFalse(obs.candidates(event, programs)["plans"]["restore"]["fits"])

    def test_sha_rejects_mutation(self):
        with TemporaryDirectory() as temp:
            path = Path(temp) / "fixture"
            path.write_bytes(b"fake")
            self.assertEqual(obs.checked(path, sha256(b"fake").hexdigest()), b"fake")
            with self.assertRaises(ValueError):
                obs.checked(path, sha256(b"fail").hexdigest())

    def test_raw_only_keeps_mixed_suffix_and_requires_both_forms(self):
        base = dict(obs.layout(metadata()), **analyze(LISTING), stage="Ps")
        quad = dict(base, indexed_views=[dict(shape=2)])
        forms = dict(base=base, quad=quad)
        event = dict(ids=["p"], matched=True, known_replacement=False, costs=forms)
        report = dict(events=[event], programs={"p": forms})
        self.assertEqual(obs.raw_only(report)["matched_events"], {})
        forms["quad"] = base
        self.assertEqual(obs.raw_only(report), dict(
            base_modules=1, base_sites=2, base_loop_sites=1,
            matched_events=dict(any_stage=1, all_indexed_stages=1, any_loop=1)))


if __name__ == "__main__":
    unittest.main()
