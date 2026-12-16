"""Pure refusal and coverage tests. No SDK, device or private data."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0,str(Path(__file__).resolve().parent))
import prepare
import report


def encode(lines):
    return ("\n".join(lines)+"\n").encode("ascii")


def records():
    # Literal scaffolding cannot enter the CLI, which reproduces the
    # five complete record streams before accepting any log.
    prefix = ["test"+str(i) for i in range(7)]
    lines = prefix + ["adapter=10de:2c05 wave=32 gpu_hz=10000000",
                      f"sdk=620 core={report.CORE} qpc_hz=10000000"]
    fence = 1

    def controls(order):
        nonlocal fence
        for j,name in enumerate(report.NAMES):
            fence += 1
            words = 4194816 if j>=2 else 524800
            lines.append(f"checked={name} order={order} fence={fence} cs_each=131072 exact_words={words} different=0")
    controls("ABCD")
    controls("DCBA")
    lines.append("verified=40 differing_words=0")
    prior = encode(lines)
    for sweep,order in enumerate(report.SCHEDULE):
        names = list(report.NAMES)
        for slot in range(5):
            j = (sweep+slot)%5
            t = 10000*(sweep*5+slot+1)
            fence += 1
            lines.append(f"sweep={sweep} job={names[j]} order={order} fence={fence} "
                         f"pre={t},{t+1},{t+1},{t+2} batch={t+3},{t+8999} "
                         f"post={t+9000},{t+9001},{t+9001},{t+9002} different=0")
            for i,label in enumerate(order):
                p = t-500+100*i
                u = t+100+2000*i
                v = u + {"A":1200,"B":600,"C":500,"D":1190}[label]
                lines.append(f"arm={label} cpu={p},{p+50} gpu={u},{v}")
    controls("DCBA")
    lines.append("timed=160 postflight=20 differing_words=0")
    return prefix,prior,encode(lines)


class Domains(unittest.TestCase):
    def test_paired_truth(self):
        table = [100+k for k in range(32)]
        primary, carry = (0,0xffffffff),(71,19)
        for a in range(32):
            for b in range(32):
                for mask in range(4):
                    payload = report.region(table,0xffffffE0+a,0x80000000+b,mask,primary,carry)
                    for i,k in enumerate((a,b)):
                        enabled = mask & (1<<i)
                        self.assertEqual(payload[2+i],table[k] if enabled else primary[i])
                        aux = carry[i]
                        if enabled and k in (26,27,30,31):
                            aux = 127 if k==27 else 0
                        self.assertEqual(payload[i],aux)

    def test_repeated_native_and_wrong_seal(self):
        files = {name:name.encode() for name in prepare.EXPORTED+prepare.NATIVE}
        with self.assertRaisesRegex(ValueError,"unreviewed"):
            prepare.identify(files)
        files["wave.native.dxil"] = files["scalar.native.dxil"]
        with self.assertRaisesRegex(ValueError,"repeated"):
            prepare.identify(files)

    def test_balance(self):
        for column in zip(*report.SCHEDULE,strict=True):
            self.assertEqual(sorted(column),list("AABBCCDD"))
        pairs = [a+b for order in report.SCHEDULE for a,b in zip(order,order[1:])]
        self.assertEqual(len(set(pairs)),12)
        self.assertTrue(all(pairs.count(pair)==2 for pair in pairs))


class Receipts(unittest.TestCase):
    def setUp(self):
        self.prefix,self.prior,self.raw = records()
        self.pin = prepare.sha(self.prior)

    def test_all_observations(self):
        self.assertEqual(report.audit(encode(self.prefix),self.prefix)["mode"],"cpu")
        self.assertEqual(report.audit(self.prior,self.prefix)["verified"],40)
        proof = report.audit(self.raw,self.prefix,self.prior,self.pin)
        self.assertEqual(len(proof["blocks"]),40)
        for case in proof["summary"].values():
            self.assertEqual(case["gpu"]["ratios"]["A_over_B"]["per_block"],[2.0]*8)
            self.assertEqual(case["gpu"]["ratios"]["B_over_C"]["median"],1.2)

    def test_exclude_without_exact_proof(self):
        for prior,pin in ((None,None),(self.prior,"f"*64),(self.prior+b" ",prepare.sha(self.prior+b" "))):
            with self.assertRaises(ValueError):
                report.audit(self.raw,self.prefix,prior,pin)

    def test_changed_bytes_rows_and_clocks(self):
        for old,new in ((b"test1",b"other"),(b"wave=32",b"wave=64"),(b"fence=2 ",b"fence=3 "),
                        (b"4194816",b"4194815"),(b"cs_each=131072",b"cs_each=131071"),
                        (b"order=ABDC",b"order=ABCD"),(b"arm=B",b"arm=D"),(b"cpu=9500,9550",b"cpu=9551,9550"),
                        (b"gpu=10100,11300",b"gpu=10100,10115"),(b"gpu=10100,11300",b"gpu=10100,12200"),
                        (b"pre=10000,10001,10001",b"pre=10000,10001,9999"),
                        (b"post=19000,19001",b"post=19000,99001"),(b"different=0",b"different=1"),
                        (b"postflight=20",b"postflight=19")):
            with self.subTest(old=old):
                self.assertIn(old,self.raw)
                with self.assertRaises(ValueError):
                    report.audit(self.raw.replace(old,new,1),self.prefix,self.prior,self.pin)
        for altered in (self.raw[:-1],self.raw[:-100],self.raw+b"extra\n",self.raw.replace(b"\n",b"\r\n")):
            with self.assertRaises(ValueError):
                report.audit(altered,self.prefix,self.prior,self.pin)

    def test_coarse_cpu_does_not_create_ratio(self):
        raw = self.raw.replace(b"cpu=9500,9550",b"cpu=9500,9501",1)
        case = report.audit(raw,self.prefix,self.prior,self.pin)["summary"]["scalar_uniform"]
        self.assertFalse(case["cpu"]["usable"])
        self.assertNotIn("ratios",case["cpu"])
        self.assertTrue(case["gpu"]["usable"])


if __name__=="__main__":
    unittest.main()
