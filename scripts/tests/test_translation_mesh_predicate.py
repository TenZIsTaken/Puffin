"""Synthetic gate, dominance, hoist and residual-program refusals."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
import translation_mesh_predicate as mp
from translation_mesh_predicate import AND, OR, XOR, FALSE, TRUE, ZERO, Op
from translation_record_address import RAW, num


def fixture(before, strict=True):
    # Single small region with a second bypass reaching the multi-block
    # loop but never the self-loop. Hand-build the two separate graphs.
    stream = []
    def op(i,kind,traits,*args):
        stream.append(Op(b,kind,traits,args,i))
    def branch(targets,*args):
        op(None,"term",targets,*args)
    def cmp(i,p,a,c):
        op(i,"compare",(p,),a,c)
    def choose(i,y,n,flag):
        op(i,"select",(),y,n,flag)
    def logic(i,code,a,c):
        op(i,"binary",code,a,c)
    def vector():
        for lane in range(3):
            i = 100+lane*10
            logic(i,(2,) if strict else (2,31),35,31+lane)
            if strict:
                cmp(i+1,1,31+lane,ZERO)
                choose(i+2,ZERO,i,i+1)
            choose(i+3,i+2 if strict else i,ZERO,44 if before else 34)
    def arm(first,two=False):
        cmp(first,4,ZERO,2)
        if before:
            logic(first+1,XOR,5,TRUE)
            logic(first+2,OR,6,first+1)
            logic(first+3,AND,first,first+2)
        if two:
            cmp(first+4,2,ZERO,2)
            if before:
                logic(first+5,AND,first+4,first+2)
            choose(first+6,2,ZERO,first+5 if before else first+4)
        choose(first+7,2,ZERO,first+3 if before else first)

    b = 0
    op(1,RAW,(0,32768,32),num(139),num(1),num(0),(3,3,()),(4,2,(2,)),num(4))
    op(2,"extract",(0,),1)
    cmp(3,2,2,ZERO)
    cmp(4,4,2,ZERO)
    logic(5,OR,3,4)
    op(12,"cast",(3,11),2)
    cmp(6,32,12,num(0))
    cmp(7,32,12,num(1))
    choose(8,FALSE,5,6)
    logic(9,OR,7,5)
    branch((19,1),9)
    b = 1
    cmp(10,1,ZERO,2)
    choose(11,8,TRUE,10)
    branch((19,2),11)
    b = 2
    cmp(20,2,ZERO,2)
    choose(21,FALSE,7,20)
    branch((10,3),21)
    b = 3
    branch((6,4),7)
    b = 4
    op(30,"dx.op.sampleLevel.f32",(0,32768,45),num(62),num(4),num(0),2,2)
    for lane in range(3):
        op(31+lane,"extract",(lane,),30)
    cmp(34,4,ZERO,33)
    op(35,"dx.op.unary.f32",(0,32768,41),num(25),33)
    if not before:
        vector()
    branch((5,))
    b = 5
    op(36,"phi",(4,4,5),31,103)
    if before:
        logic(40,XOR,5,TRUE)
        logic(41,OR,6,40)
        choose(42,FALSE,41,7)
        choose(43,41,42,20)
        logic(44,AND,34,43)
        vector()
    logic(45,(2,),36,123)
    branch((6,5),3)
    for b in range(6,13):
        branch((b+1,))
    b = 13
    branch((15,14),3)
    b = 14
    arm(200)
    branch((18,))
    b = 15
    branch((17,16),7)
    b = 16
    arm(210)
    branch((18,))
    b = 17
    branch((18,))
    b = 18
    arm(220,True)
    branch((19,13),10)
    b = 19
    branch(())
    return mp.dx.Stage([],stream,{},(),())


def mutate(stage, ident, **fields):
    if isinstance(ident,tuple):
        i = next(i for i,o in enumerate(stage.ops) if o.block == ident[0] and o.name == "term")
    else:
        i = next(i for i,o in enumerate(stage.ops) if o.result == ident)
    stage.ops[i] = replace(stage.ops[i],**fields)
    return stage


@patch.object(mp,"SITES",{5:12})
class Predicates(unittest.TestCase):
    def test_defined_and_masked_poison(self):
        report = mp.compare(fixture(True),fixture(False))
        self.assertEqual((report["removed"],report["moved"],report["rewired_selects"]),(15,12,7))
        self.assertEqual(report["heads"][5]["feasible_defined"],42)
        self.assertEqual(report["heads"][5]["feasible_with_poison"],72)

    def test_fast_math_is_bit_exact(self):
        with patch.object(mp,"SITES",{5:6}):
            self.assertEqual(mp.compare(fixture(True,False),fixture(False,False))["moved"],6)
            with self.assertRaises(ValueError):
                mp.compare(fixture(True,False),mutate(fixture(False,False),120,traits=(2,)))

    def test_no_poison_or_bypass(self):
        for ident,fields in [((0,),dict(args=(6,))),((1,),dict(traits=(2,19))),
                             ((2,),dict(traits=(4,3))),((1,),dict(traits=(12,2))),
                             (2,dict(traits=(1,))),(5,dict(traits=AND)),(9,dict(traits=XOR)),
                             (8,dict(args=(FALSE,(3,1,()),6))),(11,dict(args=(8,FALSE,10))),
                             (21,dict(args=(7,FALSE,20))),(6,dict(args=(12,(3,3,()))))]:
            with self.subTest(op=ident,fields=fields), self.assertRaises(ValueError):
                mp.predict(mutate(fixture(True),ident,**fields).ops)

    def test_independent_truth_rejects_inversion(self):
        changed = mutate(fixture(True),40,args=(5,FALSE))
        g = mp.Graph(changed.ops)
        with self.assertRaisesRegex(ValueError,"gate differs"):
            mp.truth(g,(11,21),44,34,(5,6,10,7,20,34))

    def test_invariant_inputs_and_consumers(self):
        for ident,fields in [(100,dict(args=(35,36))),(101,dict(traits=(2,))),
                             (102,dict(args=(100,ZERO,101))),(103,dict(args=(102,ZERO,34))),
                             (45,dict(args=(41,123))),(35,dict(args=(num(24),33))),
                             (31,dict(traits=(3,))),(42,dict(args=(FALSE,41,6))),
                             (225,dict(args=(224,222),traits=OR))]:
            with self.subTest(op=ident,fields=fields), self.assertRaises(ValueError):
                mp.predict(mutate(fixture(True),ident,**fields).ops)

    def test_residual_phis_selection_and_metadata(self):
        for ident,fields in [(36,dict(args=(31,113))),(36,dict(traits=(4,5,4))),
                             (45,dict(args=(36,113))),(103,dict(args=(102,ZERO,20))),
                             (226,dict(args=(2,ZERO,220))),(227,dict(args=(2,ZERO,224))),
                             (100,dict(block=5)),(101,dict(traits=(2,))),
                             (1,dict(args=(num(139),num(1),num(4),(3,3,()),(4,2,(2,)),num(4))))]:
            with self.subTest(op=ident,fields=fields), self.assertRaises(ValueError):
                mp.compare(fixture(True),mutate(fixture(False),ident,**fields))
        with self.assertRaises(ValueError):
            mp.compare(fixture(True),replace(fixture(False),deps=(1,)))

    def test_no_added_effect_or_unmodified_pass(self):
        with self.assertRaises(ValueError):
            mp.compare(fixture(True),fixture(True))
        after = fixture(False)
        after.ops.insert(-1,Op(19,"store",(),(2,2),None))
        with self.assertRaises(ValueError):
            mp.compare(fixture(True),after)


if __name__=="__main__":
    unittest.main()
