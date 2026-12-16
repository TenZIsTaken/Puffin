"""Pure CPU refusal tests. No DLLs, device, private material or subprocess required."""
import copy
from pathlib import Path
import struct
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import proof
import review


def fixture_stream(mode):
    # Isolate only the byte encoder. There is no receipt for this test data.
    with patch.object(proof.fixture,"archive",return_value={"vs_addressing":"indexed"}):
        return proof.fixture.stream(None, mode)[0]


class Projection(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.packet = fixture_stream("filmic")
        cls.plan, cls.usage = proof.wire(cls.packet, True)

    def test_digest_scopes(self):
        self.assertEqual(proof.digest(self.packet),
                         "fb14d6a9fb03f0ab9f180355999074d3a08440af092786a66093fe000cf8cf5e")
        legacy = fixture_stream("legacy")
        plan, usage = proof.wire(legacy, True)
        self.assertEqual(proof.digest(legacy),
                         "27397d25da31ef5d03ecdb93b90798f6d3f6a9ac22fa17b83a6fe46f6546d36b")
        self.assertTrue(self.plan["filmic"] and self.plan["tone"])
        self.assertFalse(plan["filmic"] or plan["tone"])
        self.assertEqual(plan["bias"],0x080c04)
        self.assertEqual([v[0] for v in plan["logical_raw"]],[4,1524,56])
        self.assertEqual(usage,self.usage)
        self.assertEqual(usage[2][1] - usage[1][1],24)
        self.assertEqual([a[2:] for a in usage],[[26,26],[24,2],[24,2]])

    def test_bad_wire(self):
        for b in (self.packet[:-1], self.packet+b"x"):
            with self.assertRaises(ValueError):
                proof.wire(b,True)
        with self.assertRaises(ValueError):
            proof.wire(self.packet,False)
        # VS selector, non-aligned base, aliased table index, unvalidated
        # FED upper bits, descriptor identity, null slot, shift and IA size.
        header = 8+9*4
        for offset, value in [(16,0),(20,7),(header+4,2),(header+20*4,1),
                              (header+24*4,105),(header+50*4,0x90000001),
                              (header+53*4,700004),(header+55*4,999999),
                              (header+76*4,16),(header+78*4,0),
                              (header+79*4+2*(4+198404),16)]:
            with self.subTest(field=offset):
                mutated = self.packet[:]
                struct.pack_into("<I",mutated,offset,value)
                with self.assertRaises(ValueError):
                    proof.wire(mutated,True)

    def test_receipt_does_not_admit_wrong_or_incomplete_proof(self):
        # A structural exercise of physical join rules only. The real
        # gate always rebuilds proof and stream from check.stream first.
        p = self.plan.copy()
        p["fixture"] = False
        ev = dict(draw=dict(args=[3,1,3,0], topology=5, kind="direct", vertex_capacity=6),
                  pipeline=dict(vs_addressing="indexed"), original_input_check=True,
                  physical=dict(verified=True), twin=dict(exact=True), recording=dict(submissions=1),
                  missing=["original_output_replay"], target_changed=True, size=[257,193], format=24,
                  dynamic=dict(target_flags=5), image_sha256=dict(before=p["seed_sha256"], after=p["oracle_sha256"]))
        r = dict(scope="one original draw replayed twice from the same seed", output_exact=True, score=False,
                 executable_sha256=proof.ORIGINAL, input_sha256="a"*64, evidence=ev,
                 result=dict(vendor=4318,adapter=11269,indexed=True,fixture=False,draws=2,bytes=198404,
                             different=[0,0]))
        proof.validate_original(r,ev,None,"a"*64,p)
        for key,val in (("score",True), ("input_sha256","b"*64), ("executable_sha256","c"*64),
                        ("output_exact",1), ("result",dict(r["result"],different=[False,False]))):
            with self.assertRaises(ValueError):
                proof.validate_original(dict(r,**{key:val}),ev,None,"a"*64,p)
        for section,key,val in (("draw","args",[3,1,0,0]), ("draw","topology",4), ("twin","exact",False),
                                ("recording","submissions",2), ("pipeline","vs_addressing","table"),
                                ("dynamic","target_flags",1), ("image_sha256","after","0"*64)):
            altered = copy.deepcopy(ev)
            altered[section][key] = val
            with self.assertRaises(ValueError):
                proof.validate_original(dict(r,evidence=altered),altered,None,"a"*64,p)

    def test_control_receipts(self):
        meta = dict(plan=self.plan, expected_usage=self.usage, fixture="filmic")
        result = dict(self.plan,cpu=True,measure=False)
        self.assertIsNone(review.validate(meta,"cpu",result))
        with self.assertRaises(ValueError):
            review.validate(meta,"measure",result)
        for key,val in (("logical_raw",result["logical_raw"][:2]),("strip",[3,1,0,0]),("bias",0),
                        ("width",256),("seed_sha256","0"*64)):
            with self.assertRaises(ValueError):
                review.validate(meta,"cpu",dict(result,**{key:val}))
        with self.assertRaises(ValueError):
            proof.parse('{"score":false,"score":true}')

    def test_negative_controls_and_descriptor_coverage(self):
        meta = dict(plan=self.plan, expected_usage=self.usage, fixture="filmic")
        arms = [dict(objects=n,input_bytes=b,descriptor_copies=c,copy_calls=s,default_inputs=16<<20,
                     publish_qpc=10) for n,b,c,s in self.usage]
        m = dict(default_input_union=32<<20, retired_staging=16<<20, one_target=256<<10,
                 one_seed_or_readback=256<<10, visible_views=1000000, shadow_views=29,
                 view_stride=32, sampler_stride=16,rtv_stride=32,setup_qpc=10000,arms=arms)
        result = dict(self.plan, cpu=False,measure=False,vendor=4318,adapter=11269,control_targets=1,
                      timing_targets=0,seed_different=0,corrupt_different=1,original_different=[0,0],
                      wrong_offset_seed_different=[0,0,0],preflight=[[l,0] for l in "ABCD"],
                      postflight=[[l,0] for l in "DCBA"],qpc_hz=10000000,memory=m,
                      output_sha256=review.FIXTURE_IMAGES["filmic"],changed_bytes=197782)
        self.assertIsNone(review.validate(meta,"verify",result))
        for key,val in (("wrong_offset_seed_different",[0,0,1]),("preflight",result["postflight"]),
                        ("changed_bytes",197064),("corrupt_different",0),("original_different",[0,1]),
                        ("output_sha256", review.FIXTURE_IMAGES["legacy"])):
            with self.assertRaises(ValueError):
                review.validate(meta,"verify",dict(result,**{key:val}))
        for key in arms[1]:
            altered = copy.deepcopy(result)
            altered["memory"]["arms"][1][key] = 0 if key != "publish_qpc" else 10001
            with self.assertRaises(ValueError):
                review.validate(meta,"verify",altered)


class ClockChecks(unittest.TestCase):
    def setUp(self):
        rows = []
        for i,order in enumerate(review.SCHEDULE):
            n = (i+1)*10000
            draws = []
            for j,arm in enumerate(order):
                start = n+1000+2000*j
                draws.append([arm,n-500+j*25,n-490+j*25,start,start+1000,0])
            rows.append(dict(order=order,fence=i+1,pre=[n-1,n,n,n+1],submit=[n+2,n+8998],
                             post=[n+8999,n+9000,n+9000,n+9001],observations=draws))
        self.raw = dict(gpu_hz=10**7,qpc_hz=10**7,query_readback=65536,blocks=rows)

    def test_latin_balance_and_ratio(self):
        result = review.times(self.raw)
        self.assertEqual(result["gpu"]["ratios"]["A_over_B"]["median"],1)
        for col in zip(*review.SCHEDULE):
            self.assertEqual(sorted(col),list("AABBCCDD"))
        neighbors = [a+b for row in review.SCHEDULE for a,b in zip(row,row[1:])]
        self.assertEqual(len(set(neighbors)),12)
        self.assertTrue(all(neighbors.count(pair) == 2 for pair in neighbors))

    def test_timing_mutations(self):
        for field,value in (("fence",17),("order","ABCD"),("submit",[3,3]),("pre",[1,2,0,3]),
                            ("post",[18999,90000,19000,19001])):
            report = copy.deepcopy(self.raw)
            report["blocks"][0][field] = value
            with self.assertRaises(ValueError):
                review.times(report)
        for index,value in enumerate(("D",9500+20,9500,10000,11003,1)):
            report = copy.deepcopy(self.raw)
            report["blocks"][0]["observations"][0][index] = value
            with self.assertRaises(ValueError):
                review.times(report)
        with self.assertRaises(ValueError):
            review.times(dict(self.raw,blocks=self.raw["blocks"][:-1]))


if __name__ == "__main__":
    unittest.main()
