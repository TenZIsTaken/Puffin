from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_wave_work as work


def graph(body):
    return work.parse("define void @main() {\n" + body + "\n}\n")


class WaveWorkTests(unittest.TestCase):
    def test_phi_edges_and_branch_inputs(self):
        g = graph("""
          %1 = add i32 10, 11
          %2 = icmp eq i32 %1, 0
          %3 = sub i32 %1, 2
          br i1 %2, label %4, label %5
; <label>:4
          br label %6
; <label>:5
          br label %6
; <label>:6
          %7 = phi i32 [ %3, %4 ], [ 3, %5 ]
          call void @out(i32 %7)
          ret void""")
        live, _ = g.liveness()
        self.assertEqual(live[4], {3})
        self.assertFalse(live[5])
        trial, moved = work.schedule(g, True)
        self.assertEqual(moved, {"sub": 1})
        self.assertEqual([r[0] for r in trial.code[0]], [1, 2, None])
        self.assertEqual(trial.code[4][0][0], 3)
        self.assertEqual(trial.code[6], g.code[6])
        self.assertFalse(trial.liveness()[0][0])

    def test_no_new_loop_work(self):
        g = graph("""
          %1 = add i32 10, 12
          br label %2
; <label>:2
          %3 = icmp eq i32 %1, 20
          br i1 %3, label %2, label %4
; <label>:4
          ret void""")
        self.assertEqual(work.measure(g)["tail_live"], [1])
        self.assertFalse(work.schedule(g, False)[1])

    def test_avoids_many_new_inputs(self):
        g = graph("""
          %1 = call i32 @dx.op.waveReadLaneFirst.i32(i32 118, i32 7)
          %2 = call i32 @dx.op.rawBufferLoad.i32(i32 139, i32 0)
          %3 = add i32 %1, %2
          br label %4
; <label>:4
          call void @out(i32 %3)
          ret void""")
        trial, moves = work.schedule(g, False)
        self.assertEqual(moves, {"add": 1})
        self.assertEqual(trial.code[0][:2], g.code[0][:2])
        self.assertEqual(work.schedule(g, True)[0], g)

    def test_projects_multi_result_reads_and_omits_handles(self):
        g = graph("""
          %1 = call %dx.types.Handle @dx.op.createHandleFromHeap(i32 218)
          %2 = call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, %dx.types.Handle %1)
          %3 = extractvalue %dx.types.ResRet.i32 %2, 0
          %4 = extractvalue %dx.types.ResRet.i32 %2, 1
          call void @out(i32 %3, i32 %4, %dx.types.Handle %1)
          ret void""")
        self.assertEqual(work.measure(g)["peak"], 2)

    def test_incomplete_control_flow_fails_closed(self):
        with self.assertRaises(ValueError):
            graph("br label %3")
        with self.assertRaises(ValueError):
            graph("%1 = add i32 %2, 0\nret void").liveness()


if __name__ == "__main__":
    unittest.main()
