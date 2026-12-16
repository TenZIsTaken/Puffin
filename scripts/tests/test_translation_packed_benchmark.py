"""Receipt mutations and an independent historical workload check. CPU only."""
from hashlib import sha256
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_packed_benchmark as pc


ORDERS = ("ABC","CBA","BCA","ACB","CAB","BAC")
START = 2**59 + 13


def encode(lines):
    return ("\r\n".join(lines)+"\r\n").encode("ascii")


def samples(skew=False):
    result = []
    t = START
    for b in range(12):
        for d in ((1,0) if b%2 else (0,1)):
            first_null = (b>=6) != (d==1)
            order = ORDERS[(b+3*d)%6]
            for null in (first_null,not first_null):
                stamps = []
                for pos,arm in enumerate(order):
                    if null:
                        duration = (100,110,140 if skew else 120)[pos]
                    else:
                        duration = {"A":100,"B":75,"C":90}[arm]
                        if b==11 and arm=="B" and d==1:
                            duration = 550
                    stamps.extend((t,t+duration*400))
                    t = stamps[-1]+97
                result.append(f"domain={d} block={b} null={int(null)} order={order} "
                              f"arms={'AAA' if null else order} fence={85+len(result)} "
                              f"verified_words=295008 ticks={','.join(map(str,stamps))}")
    return encode(result + ["timed_words=14160384 blocks=48 draws=576 complete=1"])


class PackedBenchmark(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # B and C identities are synthetic, A and the workload are historical.
        cls.pins = {name:pc.FIXED.get(name,sha256(name.encode()).hexdigest()) for name in pc.NAMES}
        cls.cpu = encode([pc.TAG]+[f"shader={n} sha256={v}" for n,v in cls.pins.items()]+pc.oracle_rows())
        cls.sha = pc.digest(cls.cpu)
        pre = ["adapter=10de:2c05 wave=32 gpu_hz=1000000000","qpc_hz=10000000 controls=matched"]
        for n,words in enumerate((520,)*64+(2621448,)*11+(24584,)*8):
            groups = 1 if n<75 else 48
            expected = cls.cpu.splitlines()[10+n][-64:].decode()
            pre.append(f"checked={n} order={ORDERS[n%6]} fence={n+2} invocations={128*groups} "
                       f"primitives={groups} verified_words={words*3} sha256={expected}")
        cls.verify = cls.cpu+encode(pre+["preflight_words=87197640 complete=1"])
        cls.measure = cls.verify+samples()

    def check(self,raw,mode="measure",**kw):
        options = dict(cpu_sha256=self.sha,shaders=self.pins)
        options.update(kw)
        return pc.audit(raw,mode=mode,**options)

    def test_prior_receipt_and_cpu(self):
        # Reconstruct the archived mesh-bind-03 CPU receipt with its original
        # indexed program hashes. The exact pinned SHA covers every oracle
        # digest and buffer, including the 11 independent trace mutations.
        old = ["shader=ms00 sha256="+self.pins["ms00"],
               "shader=ms01 sha256=8b903c31945e171faab5211a9492551e127efd9511ebaf0962421a05fa3197c6",
               "shader=ms10 sha256="+self.pins["ms10"],
               "shader=ms11 sha256=5205c424b2592c8e2071655e935b2d755a032f9a39dbad941b562fcd2edd2d3e"]
        self.assertEqual(pc.digest(encode(old+pc.oracle_rows())),
                         "27af36b1986fcbb90c91171401cfb29d33258db19a65d4591e2f04fda04bc069")
        report = self.check(self.cpu,"cpu")
        self.assertFalse(report["score"])
        cases = report["cases"]
        self.assertEqual([c["changed_loop_mask"] for c in cases[65:75]],[15,12,3,15,15,15,12,3,15,15])
        self.assertEqual(len({c["sha256"] for c in cases}),82)
        self.assertEqual(cases[73]["sha256"],cases[74]["sha256"])
        self.assertGreater(cases[70]["trace_oob_record_dwords"],0)
        self.assertEqual(cases[79]["skipped_lanes"],768)
        self.assertEqual(cases[75]["trips"],196608)
        self.assertEqual(cases[75]["packed_words"],49152)

    def test_counterbalanced_observations_and_outlier(self):
        result = self.check(self.verify,"verify")
        self.assertNotIn("samples",result)
        self.assertEqual((result["preflight_words"],result["last_fence"]),(87197640,84))
        result = self.check(self.measure)
        self.assertEqual((result["timed_words"],result["timed_dispatches"],result["last_fence"]),
                         (14160384,576,132))
        self.assertEqual(result["samples"][0]["ticks"][0],str(START))
        self.assertEqual(result["samples"][0]["us_per_dispatch"],{"A":10,"B":7.5,"C":9})
        self.assertEqual(len(result["samples"]),48)
        for d,x in result["domains"].items():
            self.assertEqual(x["control_first"].count(True),6)
            self.assertEqual(x["all_A_positions"]["position_medians_us"],[10,11,12])
            pair = x["trial"]["paired"]["BA"]
            self.assertEqual(pair["lower"],11 if d=="divergent" else 12)
            self.assertEqual(pair["median_percent"],-25)
            self.assertTrue(all(len(v)==2 for v in pair["by_order"].values()))
            self.assertEqual(x["trial"]["paired"]["BC"]["distribution"]["median"],75/90)
            self.assertEqual(x["trial"]["paired"]["AC"]["distribution"]["median"],100/90)
            if d=="divergent":
                self.assertGreater(pair["ratio_of_totals"],1)
                self.assertEqual(pair["distribution"]["maximum"],5.5)

    def test_reject_substituted_inputs_even_with_recomputed_cpu_pin(self):
        for old,new in ((b"cursor=B",b"cursor=C"),(b"input=2 ",b"input=0 "),
                        (b"9092eb87",b"0092eb87"),(b"oracle=73 ",b"oracle=74 "),
                        (b"3d25a7e1",b"4d25a7e1"),(b"words=520",b"words=519"),
                        (b"words=2621448",b"words=2621440"),(b"shifts=64",b"shifts=63"),
                        (b"shader=ms10",b"shader=ms12"),(b"traces=11",b"traces=10")):
            self.assertIn(old,self.cpu)
            with self.subTest(key=old),self.assertRaises(ValueError):
                self.check(self.measure.replace(old,new),cpu_sha256=pc.digest(self.cpu.replace(old,new)))
        for name,other in (("ms00","1"*64),("ms02",self.pins["ms01"])):
            mutated = self.cpu.replace(self.pins[name].encode(),other.encode())
            with self.subTest(name=name),self.assertRaises(ValueError):
                self.check(mutated,"cpu",cpu_sha256=pc.digest(mutated),shaders={**self.pins,name:other})
        for key,bad in (("ms01","2"*64),("ms12","3"*64)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.check(self.measure,shaders={**self.pins,key:bad})

    def test_reject_missing_or_mixed_receipts(self):
        for mode,raw in (("measure",self.verify),("verify",self.cpu),("cpu",self.verify),
                         ("verify",self.measure),("measure",self.measure[:-1]),
                         ("measure",self.measure+b"more\n"),("measure",self.measure*8),
                         ("measure",self.measure.replace(b"\r\n",b"\n",1)),
                         ("measure",self.measure.replace(b"\r\n",b"\n"))):
            with self.subTest(mode=mode,size=len(raw)), self.assertRaises(ValueError):
                self.check(raw,mode)
        with self.assertRaises(ValueError):
            self.check(self.measure,cpu_sha256="0"*64)

    def test_reject_mismatched_device_check_and_timing_order(self):
        cpu_end = len(self.cpu)
        for old,new in (("10de:2c05","10de:2c03"),("wave=32","wave=64"),
                        ("controls=matched","controls=none"),("10000000","10000001"),
                        ("checked=79 ","checked=78 "),("primitives=48","primitives=1"),
                        ("invocations=6144","invocations=6143"),("295e71d6","195e71d6"),
                        ("fence=84 ","fence=83 "),("preflight_words=87197640","preflight_words=87197639"),
                        ("domain=0 block=0","domain=1 block=0"),("block=11 ","block=10 "),
                        ("null=1","null=0"),("order=ABC arms=ABC","order=BCA arms=BCA"),
                        ("arms=AAA","arms=BAC"),("fence=132 ","fence=131 "),
                        ("verified_words=295008","verified_words=295007"),
                        ("timed_words=14160384","timed_words=0"),("draws=576","draws=577"),
                        ("ticks=","ticks=11,"),(str(START),"0"+str(START)),(str(START),str(2**64)),
                        (str(START+40000),str(START)),(str(START+40097),str(START+40000))):
            tail = self.measure[cpu_end:]
            self.assertIn(old.encode(),tail)
            with self.subTest(field=old),self.assertRaises(ValueError):
                self.check(self.cpu+tail.replace(old.encode(),new.encode(),1))
        with self.assertRaisesRegex(ValueError,"skew"):
            self.check(self.verify+samples(skew=True))


if __name__=="__main__":
    unittest.main()
