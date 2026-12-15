from dataclasses import replace
from pathlib import Path
import random
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_root_packets import MAX_U32, MAX_U64, Packet, Root, compile_packets, example, verify


class PacketTest(unittest.TestCase):
    def test_tight_record_and_exact_restores(self):
        draws = example(False)
        p, = compile_packets(draws)
        verify(draws, [p])
        self.assertEqual((p.count, p.stride, len(p.data)), (32, 48, 1536))
        self.assertEqual((p.host_calls, p.direct_call_floor), (6, 125))
        self.assertEqual(p.restore, tuple((i, draws[-1].values[i]) for i in (0, 1, 3)))
        # The first 64-bit VA begins at byte 12. No C struct padding.
        d = draws[17]
        self.assertEqual(struct.unpack_from("<3IQQIIIiI", p.data, 17 * p.stride),
                         d.values[0] + (d.values[1], d.values[3]) + d.args)

    def test_dynamic_tables_require_a_different_shader_interface(self):
        draws = example(True)
        self.assertEqual(compile_packets(draws), draws)
        p, = compile_packets(draws, indexed=True)
        verify(draws, [p])
        self.assertEqual((p.stride, len(p.data)), (52, 1664))
        self.assertEqual((p.host_calls, p.direct_call_floor), (11, 156))
        self.assertEqual(struct.unpack_from("<I", p.data, 7 * p.stride + 12), (7,))
        self.assertEqual(len(p.restore), len(draws[0].shape))
        for spec in (Root("single_srv", stage="ps"), Root("fixed_table")):
            unconvertible = [replace(d, shape=d.shape[:2] + (spec,) + d.shape[3:]) for d in draws]
            self.assertEqual(compile_packets(unconvertible, indexed=True), unconvertible)

    def test_boundary_cuts_and_budget(self):
        draws = example(False)
        d = draws[16]
        c = d.context
        changes = dict(recording=21, signature=22, pipeline=23, views=replace(c.views, generation=9),
                       samplers=24, input_assembler=(10,), raster=(11,), targets=(12,))
        cut = [replace(d, context=replace(c, **{key: v})) for key, v in changes.items()]
        cut.extend([replace(d, proven=False), replace(d, args=(1, 2, 3, 4)), "barrier", "external", "query"])
        for middle in cut:
            stream = draws[:16] + [middle] + draws[17:]
            plan = compile_packets(stream)
            self.assertEqual(len(plan), 3)
            self.assertIs(plan[1], middle)
            verify(stream, plan)
        self.assertEqual(compile_packets(draws, budget=1535), draws)
        both = draws + ["end"] + draws
        plan = compile_packets(both, budget=1536)
        self.assertEqual(sum(isinstance(p, Packet) for p in plan), 1)
        verify(both, plan)

    def test_reject_invalid_or_unsupported_candidates(self):
        d = example(False)[0]
        c = d.context
        for index, bad in [(0, (0, 1, MAX_U32 + 1)), (0, (1,)), (1, 1), (1, 0), (3, 6),
                           (3, MAX_U64 + 1), (2, c.views.base - 32), (2, c.views.base + 5),
                           (4, c.views.base + c.views.count * c.views.increment)]:
            invalid = replace(d, values=d.values[:index] + (bad,) + d.values[index + 1:])
            self.assertEqual(compile_packets([invalid] * 16, indexed=True), [invalid] * 16)
        for invalid in [
            replace(d, args=(1, 2, 3, -2**31 - 1, 5)),
            replace(d, args=(1, 2, 3, 2**31, 5)),
            replace(d, context=replace(c, views=replace(c.views, increment=0))),
            replace(d, shape=d.shape[:-1] + (Root("uav"),)),
            replace(d, shape=(Root("constants", 59),) + d.shape[1:], values=((0,) * 59,) + d.values[1:]),
        ]:
            self.assertEqual(compile_packets([invalid] * 16, indexed=True), [invalid] * 16)
        limit = replace(d, shape=(Root("constants", 58),) + d.shape[1:], values=((0,) * 58,) + d.values[1:])
        p, = compile_packets([limit] * 16, indexed=True)
        verify([limit] * 16, [p])

    def test_corruption_rejected_at_every_checkpoint(self):
        for indexed in (False, True):
            stream = example(indexed)
            p, = compile_packets(stream, indexed=indexed)
            for row in range(p.count):
                bad = bytearray(p.data)
                bad[p.stride * row + 4] ^= 1
                with self.assertRaises(ValueError):
                    verify(stream, [replace(p, data=bytes(bad))])
            for broken in [replace(p, data=p.data[:-1]), replace(p, stride=p.stride + 4),
                           replace(p, restore=()), replace(p, restore=tuple(reversed(p.restore))),
                           replace(p, mapping=tuple(reversed(p.mapping))),
                           replace(p, restore=tuple((i, stream[0].values[i]) for i, _ in p.restore))]:
                with self.assertRaises(ValueError):
                    verify(stream, [broken])

    def test_randomized_event_streams(self):
        rng = random.Random(0x4D425032)
        exercised = [0, 0]
        for _ in range(256):
            stream = []
            for phase in range(3):
                stage = rng.choice(("vs", "ps"))
                count = rng.randrange(6, 26)
                width = rng.randrange(1, 15)
                baseline = example(False)[0]
                shape = (Root("single_srv", stage=stage), Root("constants", width, stage),
                         Root("raw_srv"), Root("cbv"), Root("single_srv", stage=stage))
                ctx = replace(baseline.context, pipeline=phase)
                indexed_draw, changed = rng.choice((True, False)), rng.choice((True, False))
                for i in range(count):
                    args = (rng.getrandbits(32), 3, i, rng.choice((-2**31, -i, 2**31 - 1)), 9)
                    values = (ctx.views.base + (i if changed else 2) * 32,
                              tuple(rng.getrandbits(32) for _ in range(width)),
                              rng.randrange(1, 2**30) * 4, 0x200000400, ctx.views.base + 416)
                    stream.append(replace(baseline, context=ctx, shape=shape, values=values,
                                          args=args if indexed_draw else args[:3] + (9,),
                                          proven=rng.randrange(20) != 0))
                stream.append(rng.choice(("heap cut", "clear", "close", "draw lost")))
            for indexed in (False, True):
                budget = rng.randrange(512, 8192)
                plan = compile_packets(stream, indexed=indexed, budget=budget)
                verify(stream, plan)
                packets = [p for p in plan if isinstance(p, Packet)]
                self.assertLessEqual(sum(len(p.data) for p in packets), budget)
                self.assertTrue(all(p.direct_call_floor > p.host_calls for p in packets))
                exercised[indexed] += len(packets)
        self.assertGreater(min(exercised), 150)


if __name__ == "__main__":
    unittest.main()
