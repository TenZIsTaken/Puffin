use super::*;
use std::cell::RefCell;
use std::collections::BTreeMap;

type Single = (u8, u8, u32, u8, SrvTarget);

fn layout() -> ([Single; 3], BundlePlan) {
    (
        [
            (15, 2, 1, 11, SrvTarget::Word(63)),
            (0xff, 0, 0, 2, SrvTarget::Table(4)),
            (14, 2, 0, 11, SrvTarget::Table(5)),
        ],
        BundlePlan {
            param: 9,
            count: 7,
            // Non-monotone registers, a repeated source and two holes.
            entries: vec![
                (3, 0xff, 0, 0, 2),
                (4, 13, 2, 1, 11),
                (6, 0xff, 0, 1, 2),
                (0, 0xff, 0, 2, 2),
                (1, 0xff, 0, 3, 2),
            ],
        },
    )
}

fn roots() -> [Root; 3] {
    [Root::Table(0), Root::None, Root::Table(128)]
}

#[test]
fn preflight_is_complete_or_declines_before_reading() {
    let (mut singles, mut b) = layout();
    let p = Program::compile(&singles, Some(&b)).unwrap();
    let mut roots = roots();
    let bases = p
        .bases(&roots, |base| if base == 128 { Some(2) } else { Some(4) })
        .unwrap();
    assert_eq!(&bases[..2], &[128, 0]);
    assert!(p.bases(&roots, |_| None).is_none());
    assert!(p.bases(&roots, |_| Some(3)).is_none());
    assert!(p.bases(&roots[..2], |_| Some(8)).is_none());
    roots[0] = Root::View(0, 32);
    assert!(p.bases(&roots, |_| Some(8)).is_none());
    assert!(Program::compile(&singles, None).is_none());
    assert!(Program::compile(&[singles[1]; LIMIT + 1], None).is_none());
    let many: Vec<_> = (0..=TABLES)
        .map(|i| (0xff, i as u8, 1, 2, SrvTarget::Table(1)))
        .collect();
    assert!(Program::compile(&many, None).is_none());
    singles[0].0 = 16;
    assert!(Program::compile(&singles, Some(&b)).is_none());
    singles[0].0 = 15;
    singles[0].4 = SrvTarget::Word(64);
    assert!(Program::compile(&singles, Some(&b)).is_none());
    singles[0].4 = SrvTarget::Table(64);
    assert!(Program::compile(&singles, Some(&b)).is_none());
    b.entries[0].0 = 4;
    assert!(Program::compile(&[], Some(&b)).is_none());
    b.entries[0].0 = b.count;
    assert!(Program::compile(&[], Some(&b)).is_none());
    b.entries[0].0 = 3;
    b.count = 65;
    assert!(Program::compile(&[], Some(&b)).is_none());
}

#[test]
fn staged_proof_requires_live_named_readiness_and_the_current_epoch() {
    // Exhaustively vary the four readiness classes, the named bit and
    // both invalidations. Model clear-on-refresh before looking at bits.
    for n in [0, 63, 64, 197] {
        for mask in 0u8..=255 {
            let mut seen = Seen {
                refresh: 4,
                textures: 7,
                ..Seen::default()
            };
            for (i, bits) in [
                &mut seen.named,
                &mut seen.read,
                &mut seen.owned_read,
                &mut seen.object_read,
                &mut seen.texture,
                &mut seen.write,
                &mut seen.owned_write,
            ]
            .into_iter()
            .enumerate()
            {
                if mask & (1 << i) != 0 {
                    bits.set(n);
                }
            }
            for w in [7, 8] {
                for r in [4, 5] {
                    let current = mask & if w != 7 { !16 } else { u8::MAX };
                    let current = current & if r != 4 { !2 } else { u8::MAX };
                    for texture in [true, false] {
                        let expected =
                            current & 1 != 0 && current & if texture { 16 } else { 14 } != 0;
                        assert_eq!(still_ready(&seen, n, texture, || w, || r), expected);
                        assert!(!still_ready(&seen, n + 1, texture, || w, || r));
                    }
                }
            }
        }
    }
}

fn scope(p: &Program) -> Scope {
    Scope {
        program: p.serial,
        part: 1,
        list: 2,
        live: 3,
        heap: 4,
        object: 5,
        compute: false,
        staged_here: true,
    }
}

#[test]
fn every_identity_boundary_forgets_dynamic_information_including_publication() {
    let (s, b) = layout();
    let p = Program::compile(&s, Some(&b)).unwrap();
    let q = Program::compile(&s, Some(&b)).unwrap();
    assert_ne!(p.serial, q.serial);
    let at = scope(&p);
    for other in [
        Scope {
            program: at.program + WAYS as u64,
            ..at
        },
        Scope { part: 0, ..at },
        Scope { list: 3, ..at },
        Scope { live: 4, ..at },
        Scope { heap: 5, ..at },
        Scope { object: 6, ..at },
        Scope {
            compute: true,
            ..at
        },
        Scope {
            staged_here: false,
            ..at
        },
    ] {
        let mut cache = Cache::default();
        let line = cache.line(&p, at);
        line.rows[0].source = Source::Fed;
        line.slots[0] = 19;
        line.first = Some(52);
        let line = cache.line(&p, other);
        assert!(line.rows.iter().all(|r| r.source == Source::Retry));
        assert!(line.slots.iter().all(|slot| *slot == u32::MAX));
        assert_eq!(line.first, None);
        line.first = Some(92);
        cache.clear();
        assert_eq!(cache.line(&p, other).first, None);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    Read(u64),
    Counter(usize),
    Hold([u64; 4]),
    MakeReadable(u32),
    Retry(u32),
    Table(u32, u32),
    Copy(Vec<u32>),
    BundleHit,
    Fail,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Model {
    records: [[u64; 4]; 6],
    moved: u32,
    ready: [bool; 8],
    held: BTreeMap<[u64; 4], u32>,
    bundles: BTreeMap<Vec<u32>, u32>,
    effects: RefCell<Vec<Event>>,
    volatile: u32,
    fail_publish: bool,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            records: [
                [2, 0, 0, 0],
                [2, 1, 0, 0],
                [3, 2, 0, 0],
                [2, 3, 0, 0],
                [1, 4, 0, 1],
                [1, 5, 0, 2],
            ],
            moved: 0,
            ready: [false; 8],
            held: BTreeMap::new(),
            bundles: BTreeMap::new(),
            effects: RefCell::default(),
            volatile: 0,
            fail_publish: false,
        }
    }
}

impl Model {
    fn event(&self, event: Event) {
        self.effects.borrow_mut().push(event);
    }

    fn staged_slot(&self, index: u64) -> u32 {
        index as u32 + 200 + self.moved
    }
}

impl Binder for Model {
    fn words(&self, handle: u64) -> [u64; 4] {
        self.event(Event::Read(handle));
        self.records[handle as usize / 32]
    }

    fn ready(&self, words: [u64; 4], slot: u32) -> bool {
        assert_eq!(words[0], 2);
        self.staged_slot(words[1]) == slot && self.ready[words[1] as usize]
    }

    fn hit(&mut self, counter: usize) {
        self.event(Event::Counter(counter));
    }

    fn resolve(&mut self, words: [u64; 4], shape: u8, source: &mut Source) -> Option<(u32, u32)> {
        let [kind, i, flags, bias] = words;
        let slot = match kind {
            1 => {
                *source = Source::Fed;
                if let Some(&slot) = self.held.get(&words) {
                    self.hit(0);
                    slot
                } else {
                    let slot = 100 + self.held.len() as u32;
                    self.held.insert(words, slot);
                    self.event(Event::Hold(words));
                    self.hit(1);
                    slot
                }
            }
            2 => {
                let slot = self.staged_slot(i);
                *source = Source::Staged;
                if self.ready(words, slot) {
                    self.hit(if shape == 11 { 2 } else { 4 });
                } else {
                    self.event(Event::MakeReadable(slot));
                    self.ready[i as usize] = flags & 1 == 0;
                    self.hit(if shape == 11 { 2 } else { 5 });
                }
                slot
            }
            3 => {
                // An unsteady read can change subsequent readiness in
                // this very bind, even when its own returned slot repeats.
                self.event(Event::Retry(i as u32));
                self.ready[3] = false;
                300 + i as u32
            }
            _ => {
                self.event(Event::Fail);
                return None;
            }
        };
        Some((slot, (bias as u32 & 3) * 4))
    }

    fn table(&mut self, param: u32, slot: u32) {
        self.event(Event::Table(param, slot));
    }

    fn publish(&mut self, slots: &mut Vec<u32>) -> Option<(u32, bool)> {
        if self.fail_publish {
            self.event(Event::Fail);
            return None;
        }
        for slot in slots.iter_mut() {
            if *slot == u32::MAX {
                *slot = 77;
            }
        }
        slots.extend([0xfeed, 0]);
        if self.volatile != 0 {
            self.volatile += 1;
            self.bundle_hit();
            return Some((self.volatile, false));
        }
        if let Some(&first) = self.bundles.get(slots.as_slice()) {
            self.bundle_hit();
            Some((first, true))
        } else {
            let first = 1000 + self.bundles.len() as u32 * 10;
            self.event(Event::Copy(slots.clone()));
            self.bundles.insert(slots.clone(), first);
            Some((first, true))
        }
    }

    fn bundle_hit(&mut self) {
        self.event(Event::BundleHit);
    }
}

/// Independent scalar interpreter. Walk both original metadata lists and
/// always run the full modeled resolver and publication, with no program,
/// serial, row history, prepared bases or assumed readiness.
fn scalar(
    m: &mut Model,
    singles: &[Single],
    bundle: Option<&BundlePlan>,
    values: &mut [u32; LIMIT],
    shifts: &mut u32,
) -> Result<(), Failure> {
    let roots = roots();
    let mut read = |m: &mut Model, root: u8, entry: u32, shift: u8, shape: u8| {
        let Root::Table(base) = roots[root as usize] else {
            panic!()
        };
        let words = m.words(base + u64::from(entry) * 32);
        let (slot, bias) = m.resolve(words, shape, &mut Source::Retry)?;
        if shift != 255 {
            *shifts |= (bias / 4 % 4) << (shift * 2);
        }
        Some(slot)
    };
    for &(shift, root, entry, shape, target) in singles {
        let slot = read(m, root, entry, shift, shape).ok_or(Failure::Single)?;
        match target {
            SrvTarget::Table(p) => m.table(p, slot),
            SrvTarget::Word(i) => values[i as usize] = slot,
        }
    }
    if let Some(b) = bundle {
        let mut slots = vec![u32::MAX; b.count as usize];
        for &(at, shift, root, entry, shape) in &b.entries {
            slots[at as usize] = read(m, root, entry, shift, shape).ok_or(Failure::Bundle)?;
        }
        let first = m.publish(&mut slots).ok_or(Failure::Bundle)?.0;
        m.table(b.param, first);
    }
    Ok(())
}

fn compare(
    p: &Program,
    cache: &mut Cache,
    m: &mut Model,
    singles: &[Single],
    bundle: Option<&BundlePlan>,
) -> Counts {
    m.effects.get_mut().clear();
    let mut prior = m.clone();
    let mut old = [0x7777_7777; LIMIT];
    let mut new = old;
    let mut a = 0x0555;
    let mut b = a;
    let expected = scalar(&mut prior, singles, bundle, &mut old, &mut a);
    let mut counts = Counts::default();
    let line = cache.line(p, scope(p));
    let bases = p
        .bases(&roots(), |base| Some(6 - (base / 32) as u32))
        .unwrap();
    let actual = p.execute(line, bases, m, &mut new, &mut b, &mut counts);
    assert_eq!(actual, expected);
    assert_eq!(old, new);
    assert_eq!(a, b);
    assert_eq!(&*m, &prior);
    if actual.is_err() {
        assert!(line.first.is_none());
    }
    counts
}

#[test]
fn ordered_projection_matches_scalar_under_partial_repair_and_invalidations() {
    let (singles, bundle) = layout();
    let p = Program::compile(&singles, Some(&bundle)).unwrap();
    let mut cache = Cache::default();
    let mut m = Model::default();
    let mut counts = [0; 8];
    for i in 0..384 {
        if i % 11 == 1 {
            m.ready.fill(false);
        }
        if i % 13 == 2 {
            m.moved += 8;
        }
        // Mutate individual words, move a single source, change raw bias
        // and force intermittent failures after a prefix of root writes.
        m.records[1][2] = i % 7;
        m.records[4][3] = i / 5;
        m.records[5][2] = i / 9;
        m.records[3][1] = 3 + (i / 3) % 4;
        m.records[2][0] = if i % 19 == 1 { 4 } else { 3 };
        m.records[4][0] = if i % 17 == 2 { 4 } else { 1 };
        let r = compare(&p, &mut cache, &mut m, &singles, Some(&bundle));
        for (value, add) in counts.iter_mut().zip(r.0) {
            *value += add;
        }
    }
    assert!(counts[4] > 0 && counts[5] > 0 && counts[7] > 0);
}

#[test]
fn subranges_can_move_and_a_failed_publish_cannot_poison_retry() {
    let (singles, b) = layout();
    let p = Program::compile(&singles, Some(&b)).unwrap();
    let mut cache = Cache::default();
    let mut m = Model {
        volatile: 100,
        ..Model::default()
    };
    for i in 0..10 {
        m.fail_publish = i == 4;
        let c = compare(&p, &mut cache, &mut m, &singles, Some(&b));
        assert_eq!(c.0[7], 0);
    }
    m.volatile = 0;
    compare(&p, &mut cache, &mut m, &singles, Some(&b));
    m.records[5][3] += 1;
    m.fail_publish = true;
    compare(&p, &mut cache, &mut m, &singles, Some(&b));
    m.fail_publish = false;
    let c = compare(&p, &mut cache, &mut m, &singles, Some(&b));
    assert_eq!(c.0[7], 0);
    let c = compare(&p, &mut cache, &mut m, &singles, Some(&b));
    assert_eq!(c.0[7], 1);
}

#[test]
fn index_only_stage_updates_each_destination_including_zero_shift() {
    let singles = [
        (0, 2, 0, 11, SrvTarget::Word(0)),
        (1, 2, 1, 11, SrvTarget::Word(1)),
        (255, 0, 2, 2, SrvTarget::Word(2)),
        (255, 0, 1, 2, SrvTarget::Word(31)),
    ];
    let p = Program::compile(&singles, None).unwrap();
    let mut m = Model::default();
    let mut cache = Cache::default();
    compare(&p, &mut cache, &mut m, &singles, None);
    let c = compare(&p, &mut cache, &mut m, &singles, None);
    assert_eq!(&c.0[3..], &[4, 2, 1, 0, 0]);
}
