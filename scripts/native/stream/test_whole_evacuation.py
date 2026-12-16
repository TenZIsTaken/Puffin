"""Run python -IB scripts/native/stream/test_whole_evacuation.py."""
from dataclasses import replace
from pathlib import Path
import random
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import whole_evacuation as ev
from whole_evacuation import Span, Page, Inventory
from test_retire_banks import alloc, checkpoint, encode, free, load, mixed_classes


def scenario():
    # Move 5 and 3 units into disjoint holes on an existing dense page.
    source = Page(1, 64, (Span(0, 3, 1), Span(40, 5, 2)))
    dense = Page(2, 32, (Span(0, 9, 3), Span(14, 6, 4), Span(23, 9, 5)))
    return Inventory(8, (source, dense, Page(3, 24, ())))


def owner(span, alias_count):
    key = span.key
    aliases = tuple(ev.Alias(key*100+i, 27, key+50, True, 0) for i in range(alias_count))
    desc = ev.Texture(256, 128, 5, 71, span.width, key+70, True, True)
    return ev.Owner(1, span, key+50, key+50, alias_count, key, desc, aliases, True, True, 0, 0)


def example():
    original = scenario()
    plan = ev.select(original)
    groups = {s.key: owner(s, s.key) for s in original.pages[0].spans}
    admitted = ev.admit(original, plan, groups)
    src, dst, spare = original.pages
    added = (Span(9, 5, 6), Span(20, 3, 7))
    destinations = tuple(ev.Destination(g.span.key, s.key, g.hosted+10, g.texture,
                                        tuple((j, j) for j in range(5)))
                         for g, s in zip(admitted, added, strict=True))
    ready = replace(dst, spans=tuple(sorted((*dst.spans, *added))))
    current = Inventory(10, (src, ready, spare))
    exchanges = tuple((a.handle, g.hosted, d.hosted) for g, d in zip(admitted, destinations, strict=True)
                      for a in g.aliases)
    return dict(original=original, plan=plan, admitted=admitted, current=current, groups=groups,
                destinations=destinations, quarantine=(8, 1, 3), submission=36, completed=36,
                exchanges=exchanges, final_releases=(1, 2), disposed=(1,), retired=Inventory(12, (ready, spare)))


class GeometryTests(unittest.TestCase):
    def test_whole_fit_and_total_bytes_are_insufficient_without_runs(self):
        source, dense, spare = scenario().pages
        plan = ev.select(scenario())
        self.assertEqual([(m.original.key, m.receiver, m.start) for m in plan.moves],
                         [(2, 2, 9), (1, 2, 20)])
        self.assertEqual(ev.verify(scenario(), plan), (64*ev.UNIT, 8*ev.UNIT))
        split = replace(dense, spans=(Span(0, 9, 3), Span(13, 6, 4), Span(23, 9, 5)))
        self.assertEqual(split.used, dense.used)
        self.assertIsNone(ev.select(Inventory(1, (source, split, spare))))
        self.assertIsNone(ev.select(Inventory(1, (source, dense))))

    def test_strict_occupancy_density_and_spare(self):
        # A 20 MiB source must not be split among eight 5/8 MiB targets.
        source = Page(1, 1024, tuple(Span(32*i, 32, i+1) for i in range(10)))
        targets = tuple(Page(2+i, 128, (Span(0, 80, 100+i),)) for i in range(8))
        self.assertIsNone(ev.select(Inventory(1, (source, *targets, Page(10, 8, ())))))
        src, _, spare = scenario().pages
        equal = Page(2, 32, (Span(0, 16, 3),))
        self.assertIsNone(ev.select(Inventory(1, (src, equal, spare))))
        # 49 tiny pieces exceed the whole-bank budget.
        too_many = Page(1, 128, tuple(Span(i, 1, i+1) for i in range(49)))
        room = Page(2, 256, (Span(0, 160, 51),))
        self.assertIsNone(ev.select(Inventory(1, (too_many, room, spare))))

    def test_priority_falls_through_blocked_first_page(self):
        first, dense, spare = scenario().pages
        second = Page(4, 24, (Span(0, 3, 99),))
        inv = Inventory(1, (first, dense, spare, second))
        self.assertEqual(ev.select(inv).source, 1)
        only_second = replace(owner(second.spans[0], 1), page=4)
        self.assertEqual(ev.select(inv, {99: only_second}).source, 4)
        self.assertIsNone(ev.select(inv, {}))

    def test_independent_verifier_rejects_partial_overlapping_and_reordered_batch(self):
        x = scenario()
        plan = ev.select(x)
        a, b = plan.moves
        for moves in [(a,), (b, a), (a, a), (replace(a, start=10), b),
                      (a, replace(b, receiver=3)), (a, replace(b, start=11))]:
            with self.subTest(moves=moves), self.assertRaises(ValueError):
                ev.verify(x, replace(plan, moves=moves))
        src, dst, spare = x.pages
        bad = [replace(src, spans=(Span(0, 4, 1), Span(3, 4, 2))),
               replace(src, spans=(Span(63, 2, 1),)), replace(src, spans=(Span(1, 1, 3),)),
               replace(src, serial=2), replace(src, spans=())]
        for invalid in bad:
            with self.assertRaises(ValueError):
                ev.select(Inventory(3, (invalid, dst, spare)))

    def test_randomized_interval_reconstruction_and_no_source_mutation(self):
        rng = random.Random(251112)
        hits = 0
        for rep in range(200):
            pages = []
            for i in range(1, 12):
                offset, spans = 0, []
                while offset+10 <= 64:
                    width = rng.randint(1, 9)
                    if rng.randrange(100) < (30 if i <= 3 else 80):
                        spans.append(Span(offset, width, 100*i+offset))
                    offset += width
                if spans:
                    pages.append(Page(i, 64, tuple(spans)))
            inv = Inventory(rep+1, tuple(pages)+(Page(12, 8, ()),))
            before = hash(inv)
            plan = ev.select(inv)
            if plan:
                hits += 1
                ev.verify(inv, plan)
            self.assertEqual(hash(inv), before)
        self.assertGreater(hits, 100)

    def test_no_authority_or_incomplete_tail_in_real_format(self):
        c, _, rows = load(mixed_classes())
        result = ev.analyze(c, rows)
        self.assertEqual((result["admitted"], result["credited_bytes"]), (0, 0))
        payload = encode(checkpoint(1)+alloc(2, 1, 0, 65536, 1)
                         + checkpoint(3, {0: (64*ev.MIB, 65536)})+free(4, 1))
        c, _, rows = load(payload)
        with self.assertRaises(ValueError):
            ev.analyze(c, rows)


class LifetimeTests(unittest.TestCase):
    def test_full_lease_before_and_after_reservation(self):
        cases = example()
        self.assertEqual(ev.credit(**cases), 64*ev.UNIT)
        self.assertEqual(ev.select(cases["original"], cases["groups"]), cases["plan"])

    def test_unproven_owner_or_alias_never_admitted(self):
        x = example()
        g = x["groups"][1]
        a = g.aliases[0]
        changes = [dict(hosted=92), dict(page=2), dict(span=replace(g.span, start=1)),
                   dict(store_owner=3), dict(store_users=0), dict(store_users=2), dict(name=2),
                   dict(ordinary_mip=False), dict(settled=False), dict(external_objects=1),
                   dict(pending_writes=1), dict(aliases=(replace(a, shown=7),)),
                   dict(aliases=(replace(a, displayed_whole=False),)),
                   dict(aliases=(replace(a, open_changes=1),)),
                   dict(aliases=(replace(a, handle=200),)), dict(aliases=(a, a), store_users=2)]
        changes.extend(dict(texture=replace(g.texture, **d))
                       for d in (dict(single_plane_2d=False), dict(shader_read_only=False), dict(units=7)))
        for delta in changes:
            groups = x["groups"] | {1: replace(g, **delta)}
            with self.subTest(delta=delta), self.assertRaises(ev.Ineligible):
                ev.admit(x["original"], x["plan"], groups)
        for missing in [None, {}, {1: g}]:
            with self.assertRaises(ev.Ineligible):
                ev.admit(x["original"], x["plan"], missing)

    def test_storage_races_and_driver_rejection_abort_entire_batch(self):
        x = example()
        a, b = x["destinations"]
        current = x["current"]
        src, dst, spare = current.pages
        g = x["groups"][1]
        reopened = replace(g, aliases=(replace(g.aliases[0], next_change=28),))
        for mutation in [dict(groups=x["groups"] | {1: reopened}), dict(quarantine=None),
                         dict(destinations=(a,)), dict(destinations=(a, replace(b, hosted=a.hosted))),
                         dict(destinations=(a, replace(b, subresources=b.subresources[:-1]))),
                         dict(destinations=(replace(a, texture=replace(a.texture, format=12)), b)),
                         dict(current=replace(current, revision=12)),
                         dict(current=replace(current, pages=(src, dst))),
                         dict(current=replace(current, pages=(dst, spare)))]:
            with self.assertRaises(ValueError):
                ev.credit(**(x | mutation))

    def test_no_credit_before_actual_final_retirement(self):
        x = example()
        for change in [dict(exchanges=x["exchanges"][:-1]), dict(final_releases=(1,)),
                       dict(final_releases=(1, 1)), dict(disposed=()), dict(disposed=(3,)),
                       dict(completed=ev.LOST), dict(completed=35), dict(submission=0),
                       dict(retired=x["current"]), dict(retired=replace(x["retired"], revision=19))]:
            with self.assertRaises(ValueError):
                ev.credit(**(x | change))


if __name__ == "__main__":
    unittest.main()
