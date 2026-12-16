"""Synthetic PFTW01 controls. No game, driver, D3D12 device or files required."""
from hashlib import sha256
from pathlib import Path
import struct
import sys
import unittest
from unittest.mock import patch

from blake3 import blake3

sys.path.insert(0,str(Path(__file__).resolve().parent))
import verify as v


def tag(k,n):
    return (k<<28)|n


reset,close,draw,other = tag(1,2),tag(2,1),tag(3,5),tag(15,182)
table,setter = tag(10,4),tag(11,2)


def source(weighted):
    # 2 + 40 * 5 + 182 = 384. External arrives at an empty front under
    # ordinary cuts. Under weighted cuts it must force a 192-word tail.
    pub = [(0,[reset]+[draw]*40+[other])]
    if weighted:
        pub = [(0,[reset]+[draw]*38),(1,[draw,draw,other])]
    rows = [[1,0,1,1,1,0,[]]]
    for index,(flags,items) in enumerate(pub,1):
        rows += [[index*10,0,1,index,2,flags,[]],[index*10+1,4,1,index,3,0x100,items]]
    n = len(pub)
    rows += [
        [30,0,1,n,5,0,[]], [31,0,1,n,5,0,[]],
        [40,0,1,n+1,2,6,[]], [43,0,1,n+1,4,2,[]],
        [44,7,1,n+1,3,3,[draw,close]], [60,0,1,n+1,4,3,[]],
    ]
    return rows


def encode(rows,weighted=False):
    count = sum(len(r[-1]) for r in rows)
    b = bytearray(struct.pack("<8s5Q6I",b"PFTW01\0\0",1000,77,1077,1081,1089,int(weighted),
                              384,192,32,len(rows),count))
    for ns,t,r,j,k,f,tags in rows:
        b.extend(struct.pack("<2Q5I",ns,t,r,j,k,f,len(tags)))
        for x in tags:
            b.extend(struct.pack("<I",x))
    return bytes(b + blake3(b).digest())


def check(rows,weighted=False):
    return v.audit(encode(rows,weighted), "weighted" if weighted else "words", 1000,77)


def submitted(chunks,external=()):
    """Explicit observed publication reasons, independent of the reader."""
    rows = [[1,0,1,1,1,0,[]]]
    for n,(reason,part) in enumerate(chunks,1):
        rows += [[n*10,0,1,n,2,reason,[]],[n*10+1,1,1,n,3,int(reason==2),part]]
        if n in external:
            rows.append([n*10+3,0,1,n,5,0,[]])
    rows.append([len(chunks)*10+4,0,1,len(chunks),4,1,[]])
    return rows


class Tests(unittest.TestCase):
    def test_rust_wire_format(self):
        # Paired with work_trace::tests::wire_format_matches_independent_python_reader.
        rows = submitted([(2,[reset,table,setter,draw,close])])
        for weighted,digest in [
                (False,"4644e9ad00e0ad5e17027798c85bd6e784d9d2a10acdc9eaa5f6f293fe6e84b2"),
                (True,"fc723a502216825a3db982bac968a4d459de1ce7f37a5fefab5a3e3a88e512ea")]:
            payload = encode(rows,weighted)
            self.assertEqual(len(payload),268)
            self.assertEqual(blake3(payload).hexdigest(),digest)
            self.assertEqual(check(rows,weighted)["setter_terminal_same_trace"],
                             dict(both=1,words_only=0,weighted_only=0))

    def test_direct_terminal_opcode_widths_immediate_only(self):
        widths = [5,6,4,5,4,5]
        cmds = [reset]
        for k,width in enumerate(widths,3):
            cmds += [setter,table if k%2 else setter,tag(k,width)]
        cmds += [setter,tag(9,7),draw,table,tag(12,2),draw,close]
        actual = check(submitted([(2,cmds)]))
        self.assertEqual(actual["setter_terminal_same_trace"],
                         dict(both=6,words_only=0,weighted_only=0))
        for policy in actual["policies"].values():
            result = policy["setter_terminal"]
            self.assertEqual(result["direct_forms"],8)
            self.assertEqual(result["opportunity_upper_bound"],6)
            self.assertEqual(result["non_mesh_upper_bound"],4)
            self.assertEqual(result["after_table"],3)
            self.assertEqual(result["after_other_setter"],3)
            self.assertEqual(result["excluded"]["no_immediate_setter"],2)
            self.assertEqual(result["by_opcode_upper_bound"],{
                name:1 for name in ("draw","draw_indexed","dispatch","dispatch_x",
                                    "dispatch_mesh","dispatch_mesh_x")})
        for k,width in enumerate(widths,3):
            with self.subTest(op=k), self.assertRaisesRegex(ValueError,"command width"):
                check(submitted([(2,[reset,table,tag(k,width-1),close])]))

    def test_terminal_at_poll_blocked_and_setter_at_poll_allowed(self):
        for ordinal in (63,64,65,127,128,129):
            with self.subTest(ordinal=ordinal):
                cmds = [reset]+[setter]*(ordinal-2)+[draw,close]
                out = check(submitted([(2,cmds)]))
                for policy in out["policies"].values():
                    result = policy["setter_terminal"]
                    self.assertEqual(result["opportunity_upper_bound"],int(ordinal%64!=0))
                    self.assertEqual(result["excluded"]["abandonment_poll"],int(ordinal%64==0))

    def test_terminal_stops_at_threshold_and_external_even_when_empty(self):
        full = [reset,tag(15,378),table]
        for flags,prefix,marks,key in ((0,full,(),"chunk_boundary"),
                                       (0,full,(1,),"external_boundary"),
                                       (1,[reset,table],(1,),"external_boundary")):
            with self.subTest(key=key,flags=flags):
                out = check(submitted([(flags,prefix),(2,[draw,close])],marks))
                for policy in out["policies"].values():
                    result = policy["setter_terminal"]
                    self.assertEqual(result["opportunity_upper_bound"],0)
                    self.assertEqual(result["excluded"][key],1)

    def test_same_trace_repartition_restarts_poll_clock(self):
        # Weighted first chunk ends at 192 words, after 39 calls. The same
        # direct site is then call 25 versus 64, or call 64 versus 103.
        prefix = [reset]+[draw]*38
        for n in (24,63):
            suffix = [setter]*n+[draw,close]
            a = check(submitted([(2,prefix+suffix)]))
            b = check(submitted([(0,prefix),(2,suffix)]),True)
            self.assertEqual(a["policies"],b["policies"])
            self.assertEqual(a["setter_terminal_same_trace"],b["setter_terminal_same_trace"])
            self.assertEqual(a["setter_terminal_same_trace"],
                             dict(both=0,words_only=int(n==63),weighted_only=int(n==24)))
            for policy,eligible in (("words",n==63),("weighted",n==24)):
                result = a["policies"][policy]["setter_terminal"]
                self.assertEqual(result["opportunity_upper_bound"],int(eligible))
                self.assertEqual(result["excluded"]["abandonment_poll"],int(not eligible))

    def test_terminal_count_once_per_submitted_translation(self):
        rows = submitted([(2,[reset,table,draw,close])])
        rows += [[25,0,1,1,4,1,[]],[30,0,6,1,1,0,[]],
                 [31,0,6,1,2,2,[]],[32,1,6,1,3,1,[reset,table,draw,close]]]
        out = check(rows)
        self.assertEqual(out["submission_markers"],2)
        self.assertEqual(out["excluded_recordings"],{"closed_without_submit":1})
        self.assertEqual(out["setter_terminal_same_trace"]["both"],1)

    def test_independent_policy_cuts_and_empty_external_flush(self):
        a,b = (check(source(w),w) for w in (False,True))
        self.assertEqual(a["policies"],b["policies"])
        self.assertEqual(a["submitted_multiset_sha256"],b["submitted_multiset_sha256"])
        self.assertEqual(a["observed"]["translate_elapsed_ns"]["total"],11)
        self.assertEqual(b["observed"]["translate_elapsed_ns"]["total"],15)
        self.assertEqual(a["external_after_automatic_or_close"],2)
        self.assertEqual(b["external_after_automatic_or_close"],0)
        self.assertEqual(a["submission_markers"],2)
        self.assertEqual(a["policies"]["words"]["chunks"],2)
        self.assertEqual(a["policies"]["weighted"]["reasons"],dict(early=1,external=1,close=1))
        self.assertEqual(a["policies"]["weighted"]["words"]["total"],390)
        self.assertEqual(a["policies"]["weighted"]["costly_sites"]["total"],41)
        self.assertEqual(a["recordings_with_changed_cuts"],1)
        self.assertEqual(a["command_classes"]["draw"],41)
        self.assertFalse(a["score"])

    def test_pending_without_submit_is_explicit(self):
        rows = source(False)
        key = len(rows)+1
        rows += [[70,0,key,3,1,0,[]],[71,0,key,1,2,2,[]],[72,8,key,1,3,13,[reset,close]]]
        rows += [[81,0,key+3,3,1,0,[]]]
        a = check(rows)
        self.assertEqual(a["submitted_recordings"],1)
        self.assertEqual(a["excluded_recordings"],dict(abandoned=1,open_without_submit=1))
        self.assertEqual(a["commands"]["total"],44)

    def test_resealed_structural_mutations(self):
        for index,col,bad in (
            (0,2,2),(0,3,5),(1,3,2),(1,5,1),(2,0,8),(2,5,0x2100),(2,5,4),
            (2,6,[draw]*40+[other]),(2,6,[reset]+[draw]*40+[tag(15,181)]),
            (2,6,[reset,tag(3,6)]+[draw]*39+[other]),(2,6,[reset,tag(0,5)]+[draw]*39+[other]),
            (3,3,2),(5,5,7),(6,5,1),(6,5,4),(7,5,2),(7,5,15),(7,6,[draw]),
            (7,6,[close,draw]),(7,6,[reset,close]),(7,3,1),(8,0,48),
        ):
            with self.subTest(index=index,col=col):
                rows=source(False)
                rows[index][col]=bad
                with self.assertRaises(ValueError):
                    check(rows)
        with self.assertRaises(ValueError):
            check(source(True),False)
        rows = source(True)
        del rows[5:7]
        with self.assertRaises(ValueError):
            check(rows,True)
        rows = source(False)
        del rows[7]
        with self.assertRaises(ValueError):
            check(rows)

    def test_widths_and_order_are_not_assumed_from_trace_digest(self):
        raw=encode(source(False))
        for blob,mode,p,d in [(raw[:-1],"words",1000,77),(raw+b"x","words",1000,77),
                              (raw,"weighted",1000,77),(raw,"words",1001,77),(raw,"words",1000,78)]:
            with self.assertRaises(ValueError):
                v.audit(blob,mode,p,d)
        for index,value in ((0,1),(40,2),(56,3),(64,5),(68,1)):
            blob=bytearray(raw[:-32])
            blob[index]=value
            with self.assertRaises(ValueError):
                v.audit(bytes(blob)+blake3(blob).digest(),"words",1000,77)

    def test_anchored_logger_contract(self):
        blob = encode(source(True),True)
        log = (f" INFO capture window anchored to scripted pan metered=996 queue=1000\n"
               f" INFO thin work trace complete first=1077 weighted=true events=11 bytes={len(blob)}\n").encode()
        for modified in (log,log+log,log.replace(b"true",b"false"),log.replace(b"queue=1000",b"queue=1002")):
            def read(flag):
                return v.report(None,sha256(blob).hexdigest(),None,sha256(modified).hexdigest(),flag,77)
            with patch.object(v,"read_pinned",side_effect=[blob,modified]):
                if modified==log:
                    self.assertEqual(read("weighted")["trace"]["pan_queue"],1000)
                else:
                    with self.assertRaises(ValueError):
                        read("weighted")


if __name__=="__main__":
    unittest.main()
