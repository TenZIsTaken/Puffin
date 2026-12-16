"""Synthetic paired wave ladders. No title programs, constants or devices."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_wave_selector as check
from translation_wave_selector import Op, num


def table():
    return tuple(0 if n in (0, 30, 31) else 7*n+9 for n in range(32))


def program(trial=False):
    serial = iter(range(1, 4096))
    ops = []

    def emit(name, traits, *args):
        v = next(serial)
        ops.append(Op(b, name, traits, args, v))
        return v

    def edge(*targets, test=None):
        ops.append(Op(b, "term", targets, () if test is None else (test,), None))

    def select(cond, yes, no):
        return emit("select", (), yes, no, cond)

    def mask(x, y):
        return emit("binary", (10,), x, y)

    def cmp(x, y, pred=33):
        return emit("compare", (pred,), x, y)

    data = table()
    order = [0, 29, 28, *range(23, 0, -1)]
    b = 0
    for carried in (False, True):
        head = b
        join = b + (1 if trial else 53)
        en, keys, primary, aux = [], [], [], []
        for i in (0, 1):
            raw = emit("dx.op.groupId.i32", (0, 32768, 9), num(94), num(i))
            on = cmp(raw, num(170))
            other = emit("binary", (0,), raw, num(3)) if carried else num(0)
            key = select(on, mask(num(31), raw), other)
            en.append(on)
            keys.append(key)
            primary.append(select(on, num(0), raw) if carried else num(0))
            aux.append(emit("binary", (0,), raw, num(11)) if carried else num(0))

        def interleaved():
            # A retained head operation interleaved with original gate work.
            emit("binary", (11,), keys[1], num(256))

        if trial:
            interleaved()
            for i in (0, 1):
                index = select(en[i], keys[i], num(0)) if carried else keys[i]
                ptr = emit("gep", (0, 71), ("symbol", check.NAME), num(0), index)
                x = emit("load", (3, 3, 0), ptr)
                y = select(cmp(index, num(27), 32), num(data[27]), num(0))
                if carried:
                    x = select(en[i], x, primary[i])
                    test = cmp(mask(index, num(26)), num(26), 32)
                    y = select(test, y, aux[i])
                primary[i], aux[i] = x, y
            edge(join)
            b = join
            output = aux+primary
        else:
            pending, outgoing = en.copy(), []
            for n, k in enumerate(order):
                b = head+n
                if n:
                    primary = [select(pending[i], num(data[k]), primary[i]) for i in (0, 1)]
                outgoing.append(aux+primary)
                done = []
                for i in (0, 1):
                    pending[i] = mask(cmp(num(k), keys[i]), pending[i])
                    if not n and not i:
                        interleaved()
                    done.append(emit("binary", (12,), pending[i], check.TRUE))
                vote = emit(check.VOTE, check.CALL, num(114), mask(*done))
                edge(join-1-n, b+1, test=vote)
            b = head+26
            for i in (0, 1):
                for k in (24, 25):
                    primary[i] = select(pending[i], num(data[k]), primary[i])
                    pending[i] = mask(cmp(num(k), keys[i]), pending[i])
                x = select(cmp(num(27), keys[i], 32), num(data[27]), num(0))
                y = select(cmp(num(26), keys[i]), x, num(data[26]))
                primary[i] = select(pending[i], y, primary[i])
                aux[i] = select(pending[i], x, aux[i])
            outgoing.append(aux+primary)
            pads = tuple(range(join-1, b-1, -1))
            for b in reversed(pads):
                edge(join)
            b = join
            output = [emit("phi", (3, *pads), *row) for row in zip(*outgoing)]
        for v in output:
            ops.append(Op(b, "store", (3, 0), (("symbol", "scratch"), v), None))
        edge(b+1)
        b += 1
    # Surviving forward/back references exercise remapped PHI labels.
    phi = emit("phi", (3, b-1, b), output[-1], 0)
    prev = emit("binary", (0,), phi, num(1))
    ops[-2] = replace(ops[-2], args=(output[-1], prev))
    edge(b, b+1, test=cmp(prev, num(100)))
    b += 1
    edge()
    return ops


def mutate(ops, i, **fields):
    copy = list(ops)
    copy[i] = replace(copy[i], **fields)
    return copy


class WaveSelector(unittest.TestCase):
    def setUp(self):
        self.old = program()
        self.trial = program(True)

    def check(self, before=None, after=None, values=None):
        return check.compare_ops(before or self.old, after or self.trial, 71, values or table())

    def test_all_active_and_bypassed_key_pair_classes(self):
        proof = self.check()
        self.assertEqual(proof["votes_removed"], 52)
        self.assertEqual(proof["surviving_phi_edges"], 2)
        self.assertEqual(proof["original_blocks"]-proof["trial_blocks"], 104)
        for i, region in enumerate(proof["regions"]):
            skipped = 33 if i else 1
            self.assertEqual(region["logical_pairs"], 33**2)
            self.assertEqual(region["state_pairs"], (32+skipped)**2)
            self.assertEqual(region["forced_continuations"], (32+skipped)**2)
            self.assertEqual(region["admissible_local_exits"],
                             sum((n+skipped)**2 for n in range(1, 27)))

    def test_all_table_entries_and_unreachable_solo_exits(self):
        for i in range(32):
            changed = list(table())
            changed[i] ^= 1
            with self.assertRaisesRegex(ValueError, "vote exit"):
                self.check(values=changed)
        # Label zero can exit immediately only when *both* tests pass.
        # Only an invocation held back by other participants can expose
        # a wrong later continuation for an already resolved zero.
        i = next(i for i, o in enumerate(self.old) if o.block == 1 and o.name == "select")
        v, _, c = self.old[i].args
        with self.assertRaisesRegex(ValueError, "vote exit"):
            self.check(mutate(self.old, i, args=(v, num(1234), c)))

    def test_disabled_opaque_seed_survives_early_and_full_paths(self):
        joins = [i for i, o in enumerate(self.old) if o.name == "phi" and len(o.args) == 27]
        for i in joins[-4:]:
            for column in (4, -1):
                values = list(self.old[i].args)
                values[column] = num(0)
                with self.assertRaisesRegex(ValueError, "vote exit"):
                    self.check(mutate(self.old, i, args=tuple(values)))

    def test_entry_predicate_control_flow_and_mask(self):
        a = self.old
        wave = next(i for i, o in enumerate(a) if o.name == check.VOTE)
        phi = next(i for i, o in enumerate(a) if o.name == "phi")
        gate = next(i for i, o in enumerate(a) if o.name == "compare" and o.block == 1)
        for bad in (
            mutate(a, 2, args=(num(63), a[2].args[1])),
            mutate(a, 3, args=(*a[3].args[:2], a[0].result)),
            mutate(a, wave, name="dx.op.waveAnyTrue"), mutate(a, wave, traits=(0, 0, 26)),
            mutate(a, wave, args=(num(113), a[wave].args[1])),
            mutate(a, wave-1, traits=(11,)), mutate(a, wave+1, traits=(1, 52)),
            mutate(a, gate, args=(num(0), a[gate].args[1])),
            mutate(a, gate+1, args=(a[gate].result, a[1].result)),
            mutate(a, phi, traits=(3, *reversed(a[phi].traits[1:]))),
            mutate(a, phi+5, args=(("symbol", "scratch"), a[wave].result)),
            mutate(a, -2, traits=(1, a[-2].traits[1])),
            a[:gate]+[Op(1, "store", (3, 0), (("symbol", "scratch"), num(0)), None)]+a[gate:],
        ):
            with self.assertRaises(ValueError):
                self.check(bad)

    def test_no_alias_or_retiming_and_exact_fallback(self):
        t = self.trial
        gep = [i for i, o in enumerate(t) if o.name == "gep"]
        i = gep[2]
        direct = t[i-1].args[0]
        aux = i+7
        for bad in (
            mutate(t, i-1, args=(direct, num(32), t[i-1].args[2])),
            mutate(t, i, args=(*t[i].args[:2], direct)), mutate(t, i, traits=(1, 71)),
            mutate(t, i, args=(("symbol", "scratch"), *t[i].args[1:])),
            mutate(t, i+1, traits=(3, 3, 1)), mutate(t, i+1, traits=(3, 4, 0)),
            mutate(t, i+2, args=(t[i-1].result, num(26))),
            mutate(t, i+4, args=(t[i+1].result, num(0), t[i+4].args[2])),
            mutate(t, i+5, args=(t[i-1].result, num(27))),
            mutate(t, aux, args=(t[aux].args[0], num(0), t[aux].args[2])),
            mutate(t, -5, traits=(3, 4, 3)), mutate(t, -5, args=(t[-5].args[0], t[0].result)),
            mutate(t, -2, traits=(5, 4)),
            t[:i]+[Op(t[i].block, "load", (3, 3, 0), (t[gep[0]].result,), 9000)]+t[i:],
            t[:i]+[t[i+1], t[i]]+t[i+2:],
        ):
            with self.assertRaises(ValueError):
                self.check(after=bad)

    def test_carried_address_must_mask_disabled_index_before_load(self):
        region = check.regions(self.old)[1]
        body = check.inserted(region, 71, table())
        ptr = body[1]
        bad = mutate(body, 1, args=(*ptr.args[:2], region.lanes[0].key))
        with self.assertRaisesRegex(ValueError, "unsafe table index"):
            check.prove(region, bad, table())

    def test_no_unknown_tail_math_and_untrusted_control(self):
        first = next(i for i, op in enumerate(self.old) if op.block == 26)
        for name in ("load", "dx.op.waveReadLaneFirst.i32", "cast", "atomic"):
            with self.assertRaises(ValueError):
                self.check(mutate(self.old, first, name=name))
        with self.assertRaisesRegex(ValueError, "adaptive control"):
            check.compare(b"untrusted", b"trial")


if __name__ == "__main__":
    unittest.main()
