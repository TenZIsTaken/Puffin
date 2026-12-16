"""Synthetic split-loop tests. Never require a private DXIL file."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
import translation_packed_cursor as pc
from translation_mesh_link_audit import Op, Stage
from translation_record_address import num, RAW


def fixture(new):
    """Hand-assembled positive pair, with a successor phi formerly from H."""
    ops = []
    def add(v,name,traits,*args):
        ops.append(Op(b,name,traits,args,v))
    def binary(v,code,x,y):
        add(v,"binary",(code,),x,y)
    def branch(*succ,condition=None):
        ops.append(Op(b,"term",tuple(succ),() if condition is None else (condition,),None))
    def annotation(v,a,kind,size):
        add(v,"dx.op.annotateHandle",(0,32768,19),num(216),a,(7,7,(num(kind),num(size))))
    def cb(v,n):
        add(v,"dx.op.cbufferLoadLegacy.i32",(0,32768,21),num(59),2,n)
    def lane(v,o,n):
        add(v,"extract",(n,),o)
    def fetch():
        binary(30,10,21,pc.MASK)
        binary(31,0,30,num(24))
        binary(32,0,16,31)
        binary(33,8,7,num(24))
        binary(34,10,33,num(12))
        binary(35,1,num(pc.LIMIT),34)
        add(36,pc.UM,(0,32768,26),num(40),32,35)
        binary(37,0,36,34)
        add(38,RAW,(0,32768,32),num(139),12,37,(3,3,()),(4,2,(2,)),num(4))
        lane(39,38,0)
        add(40,"cast",(3,11),39)

    b = 0
    add(1,"dx.op.createHandleFromBinding",(0,32768,17),num(217),
        (7,8,(num(0),num(0),num(0),(4,2,(4,)))),num(0),pc.FALSE)
    annotation(2,1,13,48)
    cb(3,num(1))
    lane(4,3,0)
    binary(5,0,num(1),4)
    cb(6,5)
    lane(7,6,1)
    binary(8,0,num(2),4)
    cb(9,8)
    lane(10,9,0)
    add(11,"dx.op.createHandleFromHeap",(0,32768,30),num(218),10,pc.FALSE,pc.FALSE)
    annotation(12,11,11,0)
    add(13,"cast",(4,11),10)
    add(14,"cast",(3,11),13)
    binary(15,8,14,num(16))
    binary(16,2,15,num(912))
    branch(1)

    b = 1
    tail = 4 if new else 2
    add(20,"phi",(3,0,tail),num(0),63)
    add(21,"phi",(3,0,tail),num(0),61)
    if new:
        binary(41,10,21,num(3))
        add(51,"compare",(32,),41,num(0))
        branch(2,3,condition=51)
        b = 2
        fetch()
        branch(3)
        b = 3
        add(52,"phi",(3,1,2),20,40)
        binary(46,10,52,num(255))
    else:
        fetch()
        binary(41,10,21,num(3))
        binary(42,7,41,num(3))
        binary(43,11,42,num(0x80000))
        binary(44,10,43,num(31))
        binary(45,8,40,44)
        binary(46,10,45,num(255))
    binary(47,2,46,num(60))
    branch(tail)

    b = tail
    add(60,"phi",(3,b-1),47)
    binary(61,0,21,num(1))
    add(62,"compare",(32,),61,4)
    if new:
        binary(63,8,52,num(8))
    else:
        binary(63,0,20,num(1))
    add(64,"compare",(35,),61 if new else 63,num(256))
    binary(65,11,62,64)
    branch(tail+1,1,condition=65)
    b += 1
    add(None,"store",(),4,60)
    branch()
    return Stage([],ops,{},(),())


def edit(stage,token,**fields):
    if isinstance(token,tuple):
        i = next(i for i,o in enumerate(stage.ops) if o.name=="term" and o.block==token[0])
    else:
        i = next(i for i,o in enumerate(stage.ops) if o.result==token)
    stage.ops[i] = replace(stage.ops[i],**fields)
    return stage


def shared():
    """Six shared words, with leader-only stores and a uniform barrier."""
    ops = [
        Op(0,"dx.op.flattenedThreadIdInGroup.i32",(0,32768,13),(num(96),),1),
        Op(0,"compare",(32,),(1,num(0)),2),
        Op(0,"term",(1,2),(2,),None),
        Op(1,RAW,(0,32768,32),(num(139),1,1,(3,3,()),(4,2,(2,)),num(4)),3),
        Op(1,"extract",(0,),(3,),4),
        Op(1,"cast",(3,11),(4,),5),
    ]
    def ptr(b,i,v):
        return Op(b,"gep",(0,59),(("symbol","lds"),num(0),num(i)),v)
    for i in range(6):
        ops.extend([ptr(1,i,10+i),Op(1,"store",(3,0),(10+i,5),None)])
    ops.extend([Op(1,"term",(2,),(),None),Op(2,"dx.op.barrier",(0,32768,61),(num(80),num(9)),None)])
    for i in range(6):
        ops.extend([ptr(2,i,20+i),Op(2,"load",(3,3,0),(20+i,),30+i)])
    ops.extend([
        Op(2,"cast",(4,11),(34,),40),Op(2,"cast",(3,11),(40,),41),
        Op(2,"binary",(8,),(41,num(16)),42),Op(2,"binary",(2,),(42,num(912)),43),
        Op(2,"term",(3,),(),None),Op(3,"binary",(10,),(1,pc.MASK),44),
        Op(3,"binary",(0,),(44,num(24)),45),Op(3,"binary",(0,),(43,45),46),
        Op(3,"term",(),(),None),
    ])
    types = [(2,())]*60
    types[3],types[59] = (7,(32,)),(11,(6,3))
    abi = ((),(),(),((("lds",59,14,None,0,3,0),),),types)
    return Stage([],ops,{},(),abi)


class SharedSource(unittest.TestCase):
    @patch.object(pc,"SITES",{3:24})
    def test_only_known_shared_writes(self):
        self.assertEqual(pc.memory(shared())["row_word"],4)
        for token,fields in [(2,dict(traits=(33,))), (4,dict(traits=(1,))),
                             (14,dict(args=(("symbol","lds"),num(0),num(5)))),
                             (34,dict(args=(22,))), (40,dict(args=(33,)))]:
            with self.subTest(token=token), self.assertRaises(ValueError):
                pc.memory(edit(shared(),token,**fields))
        stage = shared()
        pos = next(i for i,x in enumerate(stage.ops) if x.name=="dx.op.barrier")
        stage.ops[pos] = replace(stage.ops[pos],args=(num(80),num(8)))
        with self.assertRaises(ValueError):
            pc.memory(stage)
        for effect in ("dx.op.rawBufferStore.i32","dx.op.atomicBinOp.i32","dx.op.barrier"):
            stage = shared()
            stage.ops.insert(-1,Op(3,effect,(),(num(80),),None))
            with self.subTest(effect=effect),self.assertRaises(ValueError):
                pc.memory(stage)


@patch.object(pc,"SITES",{1:24})
class PackedCursor(unittest.TestCase):
    def test_exact_loop(self):
        result = pc.compare(fixture(False),fixture(True))
        self.assertEqual(result["original_ops"],result["candidate_ops"])
        self.assertEqual(result["candidate_blocks"]-result["original_blocks"],2)
        self.assertEqual(result["candidate_values"]-result["original_values"],-2)
        self.assertEqual(result["loops"][0]["byte_cases"],1024)

    def test_counter_is_unobservable_and_bounded(self):
        for token,fields in [(20,dict(args=(num(1),63))), (63,dict(args=(20,num(2)))),
                             (61,dict(args=(20,num(1)))), (64,dict(args=(63,num(257)))),
                             (64,dict(traits=(39,))), (65,dict(traits=(10,))),
                             ((2,),dict(traits=(1,3))), (62,dict(args=(61,20)))]:
            with self.subTest(token=token), self.assertRaises(ValueError):
                pc.predict(edit(fixture(False),token,**fields).ops)

    def test_immutable_read_and_eligibility(self):
        for token,fields in [(30,dict(args=(21,num(3)))), (31,dict(args=(30,num(20)))),
                             (35,dict(args=(num(pc.LIMIT+4),34))), (36,dict(args=(num(39),32,35))),
                             (8,dict(args=(num(2),7))), (7,dict(traits=(3,))),
                             (12,dict(args=(num(216),11,(7,7,(num(12),num(0)))))),
                             (15,dict(args=(14,num(14)))), (16,dict(args=(15,num(916)))),
                             (39,dict(traits=(1,))), (42,dict(args=(41,num(2)))),
                             (45,dict(traits=(9,))), (47,dict(args=(46,num(64))))]:
            with self.subTest(token=token), self.assertRaises(ValueError):
                pc.predict(edit(fixture(False),token,**fields).ops)
        for name in ("dx.op.barrier","dx.op.waveActiveAllEqual","store","dx.op.rawBufferStore.i32"):
            old = fixture(False)
            old.ops.insert(-4,Op(2,name,(),(num(11),),None))
            with self.subTest(effect=name), self.assertRaises(ValueError):
                pc.predict(old.ops)

    def test_header_and_fetch_refusals(self):
        for token,fields in [(41,dict(args=(21,num(7)))), (51,dict(traits=(33,))),
                             ((1,),dict(traits=(3,2))), ((2,),dict(traits=(4,))),
                             (31,dict(args=(30,num(4)))), (37,dict(args=(36,num(4)))),
                             (38,dict(args=(num(139),2,37,(3,3,()),(4,2,(2,)),num(4)))),
                             (38,dict(args=(num(139),12,37,(3,3,()),(4,2,(6,)),num(4))))]:
            with self.subTest(token=token), self.assertRaises(ValueError):
                pc.compare(fixture(False),edit(fixture(True),token,**fields))

    def test_decode_and_old_watchdog_refusals(self):
        for token,fields in [(52,dict(args=(40,20))), (52,dict(traits=(3,2,1))),
                             (63,dict(args=(52,num(16)))), (63,dict(traits=(9,))),
                             (46,dict(args=(52,num(127)))), (60,dict(traits=(3,1))),
                             (64,dict(args=(63,num(256)))), (20,dict(args=(num(0),61))),
                             (62,dict(args=(61,7))), (47,dict(traits=(2,31)))]:
            with self.subTest(token=token), self.assertRaises(ValueError):
                pc.compare(fixture(False),edit(fixture(True),token,**fields))
        new = fixture(True)
        new.ops[-2] = replace(new.ops[-2],args=(4,52))
        with self.assertRaises(ValueError):
            pc.compare(fixture(False),new)
        with self.assertRaises(ValueError):
            pc.compare(fixture(False),replace(fixture(True),abi=("extra",)))

    def test_all_prefixes_null_short_and_hostile_words(self):
        # Explicit concrete examples supplement the opaque-bit proof.
        for view_bytes in (0,1,3,4,5,7,8,9,10,255,256):
            def word(addr):
                if addr+4 > view_bytes:
                    return 0
                return int.from_bytes(bytes(((addr+1)&255,0xf3,0x80,0xff)),"little")
            reads = []
            for i in range(256):
                if not i%4:
                    reads.append(i)
                    carry = word(i)
                wanted = (word(i & ~3) >> (((8*i) | 0x80000) & 31)) & 255
                self.assertEqual(carry & 255,wanted)
                self.assertEqual(len(reads),(i+4)//4)
                self.assertLessEqual(reads[-1],i)
                carry >>= 8


if __name__=="__main__":
    unittest.main()
