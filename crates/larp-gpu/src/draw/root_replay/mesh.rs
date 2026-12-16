//! A complete attempted graphics bind, for a non-mutating census only.
//! Record every attempt, including redundant setters. Check the live cache
//! separately at finish. Never retain a CPU pointer or dereference a GPU
//! address. Equality here says nothing about the contents behind a view.
use super::packets::Attempts;
use crate::draw::{Arg, HostList, HostPipeline, RootArgs, State};

const LIMIT: usize = 64;
const WORDS: u8 = 0x80;
// Two MS records of at least eight DWORDs leave at most 48 other
// DWORDs. A view occupies two but needs just one u64 for comparison.
const OTHER: usize = LIMIT - 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::draw) struct Roots {
    pub(in crate::draw) generation: u32,
    pub(in crate::draw) param: u32,
    pub(in crate::draw) parameters: u32,
    pub(in crate::draw) width: u32,
    pub(in crate::draw) capacity: u32,
    pub(in crate::draw) attempts: u16,
    pub(in crate::draw) setters: u16,
    pub(in crate::draw) ms: [u32; 32],
    // In parameter order. WORDS | length for constants, Arg otherwise.
    shape: [u8; LIMIT],
    // Every non-MS-b0 value in parameter order. Store all constant words,
    // independent of the order in which the cache allocated their ranges.
    other: [u64; OTHER],
}

impl Roots {
    pub(in crate::draw) fn ms_words(&self) -> &[u32] {
        &self.ms[..self.width as usize]
    }

    pub(in crate::draw) fn same_except_ms(&self, other: &Self) -> bool {
        self.non_ms_difference(other).is_none()
    }

    /// For multiple simultaneous differences prefer shape/generation (4),
    /// then views (1), constants (2), tables (3). Costs are observations,
    /// not part of root identity.
    pub(in crate::draw) fn non_ms_difference(&self, other: &Self) -> Option<u8> {
        if self.generation != other.generation
            || self.param != other.param
            || self.parameters != other.parameters
            || self.width != other.width
            || self.capacity != other.capacity
            || self.shape != other.shape
        {
            return Some(4);
        }
        if self.other == other.other {
            return None;
        }
        let mut start = 0;
        let mut diff = 4;
        for (i, &tag) in self.shape[..self.parameters as usize].iter().enumerate() {
            if i == self.param as usize {
                continue;
            }
            let constants = tag & WORDS != 0;
            let end = start + if constants { usize::from(tag & !WORDS) } else { 1 };
            if self.other[start..end] != other.other[start..end] {
                if constants {
                    diff = 2;
                } else if tag == Arg::Table as u8 {
                    diff = diff.min(3);
                } else {
                    return Some(1);
                }
            }
            start = end;
        }
        Some(diff)
    }
}

#[derive(Clone, Copy)]
struct Shape {
    parameters: u32,
    param: u32,
    width: u32,
    capacity: u32,
    // The compiler's dense MS image has a single USER_ZERO bootstrap.
    used: usize,
    zero: usize,
    tags: [u8; LIMIT],
}

impl Shape {
    fn valid(&self) -> bool {
        if !(1..=64).contains(&self.parameters)
            || self.param >= self.parameters
            || !(2..=4).contains(&self.capacity)
            || !(8..=32).contains(&self.width)
            || self.width % 4 != 0
            || self.used > self.width as usize
            || self.used.next_multiple_of(4) != self.width as usize
            || self.zero >= self.used
            || self.tags[self.param as usize] != (WORDS | self.width as u8)
        {
            return false;
        }
        let mut cost = self.width * (self.capacity - 1);
        for &tag in &self.tags[..self.parameters as usize] {
            cost += if tag & WORDS != 0 && (1..=64).contains(&(tag & !WORDS)) {
                u32::from(tag & !WORDS)
            } else if tag == Arg::Table as u8 {
                1
            } else if tag == Arg::Cbv as u8 || tag == Arg::Srv as u8 {
                2
            } else {
                return false;
            };
        }
        cost <= 64 && (self.capacity == 4 || cost + self.width > 64)
    }

    #[cfg(all(windows, not(feature = "diagnostics")))]
    fn of(p: &HostPipeline) -> Option<Self> {
        use crate::pipeline::host::SrvTarget;
        use larp_shader::{RootType, emit};

        let batch = p.batch.as_deref()?;
        let [m, px] = p.stages.as_slice() else { return None };
        if !p.mesh || p.compute || p.quad_stage || p.record.is_some() || p.grade.is_some()
            || p.table_sibling.is_some() || m.shader.stage != "mesh" || px.shader.stage != "pixel"
            || m.user_data != Some((batch.param, batch.width))
            || batch.parameters > LIMIT as u32
        {
            return None;
        }
        let users = &m.translated().host.user_data;
        let mut zero = None;
        for (i, u) in users.iter().enumerate() {
            if u.index as usize != i {
                return None;
            }
            if u.root == RootType::Other(emit::USER_ZERO)
                && (u.slot != 0 || u.dword != 0 || zero.replace(i).is_some())
            {
                return None;
            }
        }
        let mut tags = [0; LIMIT];
        let mut add = |param: u32, tag: u8| {
            let dst = tags.get_mut(param as usize)?;
            (param < batch.parameters && std::mem::replace(dst, tag) == 0).then_some(())
        };
        for s in &p.stages {
            let t = s.translated();
            if s.quad || s.fallback || s.lean || t.replaced || t.stores || t.stores_images
                || t.stores_by_address || !s.root_uavs.is_empty()
                || !s.promoted_table_uavs.is_empty() || s.promoted_uav_bundle.is_some()
                || s.user_data.map_or(0, |(_, n)| n) != t.host.user_data_dwords()
            {
                return None;
            }
            if let Some((param, n)) = s.user_data {
                if n == 0 || n > 64 || n % 4 != 0 {
                    return None;
                }
                add(param, WORDS | n as u8)?;
            }
            for &(_, param) in &s.root_cbvs {
                add(param, Arg::Cbv as u8)?;
            }
            for &(_, _, param) in &s.promoted_cbvs {
                add(param, Arg::Cbv as u8)?;
            }
            for &(slot, param) in &s.root_srvs {
                // A shared system SRV is one parameter. Attempts below
                // still rejects any duplicate setter for that parameter.
                if std::ptr::eq(s, px) && m.root_srvs.contains(&(slot, param))
                    && matches!(slot, emit::SLOT_SHIFTS | emit::SLOT_STRIDES | emit::SLOT_MEMORY)
                {
                    continue;
                }
                let kind = if slot == emit::SLOT_TABLES { Arg::Table } else { Arg::Srv };
                add(param, kind as u8)?;
            }
            for &(_, _, _, _, param) in &s.promoted_srvs {
                add(param, Arg::Srv as u8)?;
            }
            for &(_, _, _, _, target) in &s.promoted_table_srvs {
                match target {
                    SrvTarget::Table(param) => add(param, Arg::Table as u8)?,
                    SrvTarget::Word(index) if u32::from(index) < s.user_data?.1 => {}
                    _ => return None,
                }
            }
            if let Some(b) = &s.promoted_bundle {
                add(b.param, Arg::Table as u8)?;
            }
            for &(_, _, _, param) in &s.promoted_samplers {
                add(param, Arg::Table as u8)?;
            }
        }
        Some(Self {
            parameters: batch.parameters,
            param: batch.param,
            width: batch.width,
            capacity: batch.capacity,
            used: users.len(),
            zero: zero?,
            tags,
        })
    }
}

pub(super) struct Attempt {
    calls: Attempts,
    // Retain the actual words seen at Sent::constants, including no-op
    // attempts and the unchanged prefix/suffix of a partial update.
    words: [u32; LIMIT],
    first: [u8; LIMIT],
    used: usize,
}

impl Attempt {
    pub(super) fn new(list: u64) -> Self {
        Self {
            calls: Attempts::new(list),
            words: [0; LIMIT],
            first: [u8::MAX; LIMIT],
            used: 0,
        }
    }

    pub(super) fn view(&mut self, param: u32, kind: Arg, value: u64, changed: bool) {
        self.calls.note(param, kind, value, changed);
    }

    pub(super) fn words(&mut self, param: u32, words: &[u32], changed: bool) {
        self.calls.note(param, Arg::Constants, words.len() as u64, changed);
        if param < LIMIT as u32 && words.len() <= LIMIT - self.used {
            self.first[param as usize] = self.used as u8;
            self.words[self.used..self.used + words.len()].copy_from_slice(words);
            self.used += words.len();
        }
    }

    fn snapshot(&self, id: u64, args: &RootArgs, shape: Shape) -> Option<Roots> {
        let count = shape.parameters as usize;
        let (slots, attempts, setters) = self.calls.complete(id, count)?;
        if !shape.valid() || args.words.len() != self.used
            || args.params.get(count..)?.iter().any(|h| h.kind != 0 && h.generation == args.generation)
        {
            return None;
        }
        let mut result = Roots {
            generation: args.generation,
            param: shape.param,
            parameters: shape.parameters,
            width: shape.width,
            capacity: shape.capacity,
            attempts,
            setters,
            ms: [0; 32],
            shape: shape.tags,
            other: [0; OTHER],
        };
        let mut at = 0;
        let mut assigned = 0u64;
        for (i, slot) in slots.iter().enumerate() {
            let (kind, value) = (*slot)?;
            let had = &args.params[i];
            if had.generation != args.generation || had.kind != kind as u8 {
                return None;
            }
            if kind == Arg::Constants {
                let n = usize::from(had.len);
                let start = usize::from(had.first);
                let first = usize::from(self.first[i]);
                if value != n as u64 || !(1..64).contains(&n) || shape.tags[i] != (WORDS | had.len) {
                    return None;
                }
                let live = args.words.get(start..start + n)?;
                let seen = self.words.get(first..first + n)?;
                let mask = ((1u64 << n) - 1) << start;
                if live != seen || assigned & mask != 0 {
                    return None;
                }
                assigned |= mask;
                if i == shape.param as usize {
                    if live[shape.zero] != 0 || live[shape.used..].iter().any(|w| *w != 0) {
                        return None;
                    }
                    result.ms[..n].copy_from_slice(live);
                } else {
                    for &word in live {
                        *result.other.get_mut(at)? = u64::from(word);
                        at += 1;
                    }
                }
            } else {
                if shape.tags[i] != kind as u8 || had.value != value || value == 0
                    || (kind == Arg::Srv && value % 4 != 0)
                    || (kind == Arg::Cbv && value % 256 != 0)
                {
                    return None;
                }
                *result.other.get_mut(at)? = value;
                at += 1;
            }
        }
        (assigned.count_ones() as usize == self.used).then_some(result)
    }

    #[cfg(all(windows, not(feature = "diagnostics")))]
    pub(super) fn finish(&self, state: &State, list: &HostList, p: &HostPipeline) -> Option<Roots> {
        use windows::core::Interface;
        let id = list.id();
        if p.batch.is_none() || state.kept_list != id
            || state.host_pipeline != p.pso.as_raw() as usize
            || state.host_roots[0] != p.root.as_raw() as usize
            || !state.kept_ptrs.contains(&state.host_pipeline)
            || !state.kept_ptrs.contains(&state.host_roots[0])
            || !state.noted_pipelines.contains(&state.host_pipeline)
            || p.pso_unk.is_none() || p.root_unk.is_none()
            || state.host_heaps != state.heaps || state.pending_replay
        {
            return None;
        }
        self.snapshot(id, &state.sent.args[0], Shape::of(p)?)
    }

    #[cfg(any(not(windows), feature = "diagnostics"))]
    pub(super) fn finish(&self, _: &State, _: &HostList, _: &HostPipeline) -> Option<Roots> {
        None
    }
}

#[cfg(test)]
pub(in crate::draw) use tests::test_roots;

/// Offscreen driver preflight only. Use actual PSO plans to construct
/// synthetic setter tokens in bind order, independently of Shape's map.
/// No token is ever bound, resolved into a resource or passed to D3D12.
#[cfg(all(test, windows, not(feature = "diagnostics")))]
pub(crate) fn check_batch_census(pso: &HostPipeline) {
    use crate::pipeline::host::SrvTarget;
    use larp_shader::{RootType, emit};

    const ID: u64 = 1001;
    #[derive(Clone)]
    enum Token {
        View(Arg, u64),
        Words(Vec<u32>),
    }
    impl Token {
        fn view(kind: Arg, param: u32) -> Self {
            Self::View(kind, 0x1_0000_0000 + (u64::from(param) + 1) * 4096)
        }
        fn issue(&self, param: u32, args: &mut RootArgs, attempt: &mut Attempt) {
            match self {
                Self::View(kind, value) => {
                    let changed = args.change(param, *kind, *value);
                    attempt.view(param, *kind, *value, changed);
                }
                Self::Words(values) => {
                    let changed = args.changed_words(param, values).is_some();
                    attempt.words(param, values, changed);
                }
            }
        }
    }
    let shape = Shape::of(pso).expect("batch PSO has no ordinary census shape");
    assert!(shape.valid());
    let mut inputs = Vec::new();
    for stage in &pso.stages {
        for &(_, _, _, _, param) in &stage.promoted_srvs {
            inputs.push((param, Token::view(Arg::Srv, param)));
        }
        for &(_, _, _, _, target) in &stage.promoted_table_srvs {
            if let SrvTarget::Table(param) = target {
                inputs.push((param, Token::view(Arg::Table, param)));
            }
        }
        if let Some(b) = &stage.promoted_bundle {
            inputs.push((b.param, Token::view(Arg::Table, b.param)));
        }
        for &(_, _, _, param) in &stage.promoted_samplers {
            inputs.push((param, Token::view(Arg::Table, param)));
        }
        if let Some((param, width)) = stage.user_data {
            let mut words = vec![0; width as usize];
            for word in &stage.translated().host.user_data {
                let token = word.index + 17 + 64 * param;
                words[word.index as usize] = match word.root {
                    RootType::Other(emit::USER_ZERO) => 0,
                    RootType::Other(emit::USER_INDEXED_SRV) => token,
                    RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS) => 0x0804_0c00,
                    RootType::Table => token << 5,
                    _ => 0x4100_0000 | token,
                };
            }
            inputs.push((param, Token::Words(words)));
        }
        for &(_, param) in &stage.root_cbvs {
            inputs.push((param, Token::view(Arg::Cbv, param)));
        }
        for &(slot, param) in &stage.root_srvs {
            let kind = if slot == emit::SLOT_TABLES { Arg::Table } else { Arg::Srv };
            inputs.push((param, Token::view(kind, param)));
        }
        for &(_, _, param) in &stage.promoted_cbvs {
            inputs.push((param, Token::view(Arg::Cbv, param)));
        }
    }
    // Repeated shared system bindings are deliberately outside this census.
    // Do not mask a mismatch by deduplicating the synthetic binder trace.
    assert_eq!(inputs.len(), shape.parameters as usize, "duplicate or missing stage setter");
    let mut args = RootArgs::default();
    args.begin();
    let mut cold = Attempt::new(ID);
    for (param, token) in &inputs {
        token.issue(*param, &mut args, &mut cold);
    }
    let base = cold.snapshot(ID, &args, shape).expect("complete cold bind");
    assert_eq!(u32::from(base.attempts), shape.parameters);
    assert_eq!(base.setters, base.attempts);
    let mut repeat = Attempt::new(ID);
    for (param, token) in inputs.iter().rev() {
        token.issue(*param, &mut args, &mut repeat);
    }
    let same = repeat.snapshot(ID, &args, shape).expect("same root, no setters");
    assert_eq!(same.setters, 0);
    assert_eq!(same.attempts, base.attempts);
    assert!(same.same_except_ms(&base) && same.ms_words() == base.ms_words());
    assert!(repeat.snapshot(ID + 1, &args, shape).is_none());

    let mut variations = 0;
    for (param, token) in &inputs {
        let mut missing = Attempt::new(ID);
        for (i, input) in &inputs {
            if i != param {
                input.issue(*i, &mut args, &mut missing);
            }
        }
        assert!(missing.snapshot(ID, &args, shape).is_none());
        let index = *param as usize;
        args.params[index].generation = args.generation.wrapping_sub(1);
        assert!(repeat.snapshot(ID, &args, shape).is_none());
        args.params[index].generation = args.generation;

        let count = match token {
            Token::Words(v) => v.len(),
            Token::View(_, _) => 1,
        };
        for j in 0..count {
            let mut edit = token.clone();
            let reason = match &mut edit {
                Token::View(kind, value) => {
                    *value ^= 1u64 << 40;
                    if *kind == Arg::Table { 3 } else { 1 }
                }
                Token::Words(v) => {
                    v[j] ^= 0x20;
                    2
                }
            };
            let mut changed = Attempt::new(ID);
            for (i, input) in &inputs {
                let value = if i == param { &edit } else { input };
                value.issue(*i, &mut args, &mut changed);
            }
            // Old attempts cannot justify updated values, even for the
            // original parameter, list, generation, kind and slice length.
            assert!(repeat.snapshot(ID, &args, shape).is_none());
            let row = changed.snapshot(ID, &args, shape);
            if *param == shape.param && (j == shape.zero || j >= shape.used) {
                assert!(row.is_none(), "nonzero MS bootstrap or padding");
            } else {
                let row = row.expect("single-token variation");
                assert_eq!(row.setters, 1);
                if *param == shape.param {
                    let Token::Words(expected) = &edit else { unreachable!() };
                    assert!(row.same_except_ms(&base));
                    assert_eq!(row.ms_words(), expected.as_slice());
                    assert_ne!(row.ms_words(), base.ms_words());
                } else {
                    assert_eq!(row.ms_words(), base.ms_words());
                    assert_eq!(row.non_ms_difference(&base), Some(reason));
                }
            }
            let mut restored = Attempt::new(ID);
            for (i, input) in &inputs {
                input.issue(*i, &mut args, &mut restored);
            }
            assert!(changed.snapshot(ID, &args, shape).is_none());
            let back = restored.snapshot(ID, &args, shape).expect("fresh restoration");
            assert_eq!(back.setters, 1);
            assert!(back.same_except_ms(&base) && back.ms_words() == base.ms_words());
            variations += 1;
        }
    }
    eprintln!(
        "batch census synthetic parameters={} attempts={} repeat_setters={} variations={variations}",
        shape.parameters, base.attempts, same.setters
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: [u32; 8] = [11, 12, 13, 14, 0, 16, 17, 0];
    const PS: [u32; 4] = [71, 72, 73, 74];
    const LIST: u64 = 773;

    fn shape() -> Shape {
        let mut tags = [0; LIMIT];
        tags[..5].copy_from_slice(&[
            Arg::Srv as u8,
            WORDS | 8,
            Arg::Table as u8,
            WORDS | 4,
            Arg::Cbv as u8,
        ]);
        Shape {
            parameters: 5,
            param: 1,
            width: 8,
            capacity: 4,
            used: 7,
            zero: 4,
            tags,
        }
    }

    fn ordinary() -> RootArgs {
        let mut args = RootArgs::default();
        args.begin();
        // Allocate in the reverse order to the attempts below.
        let _ = args.changed_words(3, &PS);
        let _ = args.changed_words(1, &MS);
        args.change(0, Arg::Srv, 0x1004);
        args.change(2, Arg::Table, 0x2800);
        args.change(4, Arg::Cbv, 0x4000);
        args
    }

    fn calls(ms: &[u32]) -> Attempt {
        let mut a = Attempt::new(LIST);
        a.words(1, ms, true);
        a.view(0, Arg::Srv, 0x1004, true);
        a.words(3, &PS, false);
        a.view(2, Arg::Table, 0x2800, false);
        a.view(4, Arg::Cbv, 0x4000, false);
        a
    }

    pub(in crate::draw) fn test_roots() -> Roots {
        calls(&MS).snapshot(LIST, &ordinary(), shape()).unwrap()
    }

    #[test]
    fn canonical_order_costs_and_exact_non_mesh_differences() {
        let mut args = ordinary();
        let first = calls(&MS).snapshot(LIST, &args, shape()).unwrap();
        assert_eq!((first.attempts, first.setters), (5, 2));
        assert_eq!(first.ms_words(), &MS);
        let mut next = MS;
        next[5] ^= 1 << 31;
        assert_eq!(args.changed_words(1, &next), Some(5..6));
        let mut second = calls(&next).snapshot(LIST, &args, shape()).unwrap();
        second.setters = 1;
        assert!(first.same_except_ms(&second));
        assert_ne!(first.ms_words(), second.ms_words());
        for (slot, reason) in [(0, 1), (1, 3), (2, 2), (5, 2), (6, 1)] {
            let mut changed = second;
            changed.other[slot] ^= 1;
            assert_eq!(first.non_ms_difference(&changed), Some(reason));
        }
        second.generation += 1;
        assert_eq!(first.non_ms_difference(&second), Some(4));
    }

    #[test]
    fn missing_duplicate_stale_or_foreign_attempt_is_not_a_bind() {
        let mut args = ordinary();
        let mut short = Attempt::new(LIST);
        short.words(1, &MS, true);
        short.words(3, &PS, true);
        assert!(short.snapshot(LIST, &args, shape()).is_none());
        for i in [2, 5, 64] {
            let mut a = calls(&MS);
            a.view(i, Arg::Table, 0x2800, false);
            assert!(a.snapshot(LIST, &args, shape()).is_none());
        }
        let a = calls(&MS);
        assert!(a.snapshot(LIST + 1, &args, shape()).is_none());
        args.change(5, Arg::Srv, 0x1000);
        assert!(a.snapshot(LIST, &args, shape()).is_none());
        args.params[5].generation = 0;
        assert!(a.snapshot(LIST, &args, shape()).is_some());
        args.params[3].generation = 0;
        assert!(a.snapshot(LIST, &args, shape()).is_none());
        args.params[3].generation = args.generation;
        args.params[0].kind = 0;
        assert!(a.snapshot(LIST, &args, shape()).is_none());
    }

    #[test]
    fn compare_attempted_literals_full_spans_and_frozen_width() {
        let a = calls(&MS);
        for i in 0..MS.len() {
            let mut changed = MS;
            changed[i] = 42;
            assert!(calls(&changed).snapshot(LIST, &ordinary(), shape()).is_none());
            let mut args = ordinary();
            let _ = args.changed_words(1, &changed);
            assert!(a.snapshot(LIST, &args, shape()).is_none());
            let ok = calls(&changed).snapshot(LIST, &args, shape()).is_some();
            assert_eq!(ok, i != shape().zero && i < shape().used);
        }
        let args = ordinary();
        for n in [0, 1, 7, 9, 63, 64, 65] {
            assert!(calls(&vec![0; n]).snapshot(LIST, &args, shape()).is_none());
        }
        for s in [
            Shape { param: 3, ..shape() },
            Shape { width: 12, ..shape() },
            Shape { capacity: 1, ..shape() },
            Shape { parameters: 4, ..shape() },
            Shape { parameters: 65, ..shape() },
        ] {
            assert!(a.snapshot(LIST, &args, s).is_none());
        }
        let mut args = ordinary();
        args.params[3].first = args.params[1].first;
        assert!(a.snapshot(LIST, &args, shape()).is_none());
        args.params[3].first = 255;
        assert!(a.snapshot(LIST, &args, shape()).is_none());
    }

    #[test]
    fn actual_and_expected_view_roles_and_values_must_match() {
        for (slot, kind, value) in [
            (2, Arg::Table, 0x2900),
            (2, Arg::Srv, 0x2800),
            (4, Arg::Cbv, 0),
            (0, Arg::Uav, 0x1004),
        ] {
            let mut args = ordinary();
            args.change(slot, kind, value);
            assert!(calls(&MS).snapshot(LIST, &args, shape()).is_none());
        }
        let mut s = shape();
        s.tags[0] = Arg::Table as u8;
        assert!(calls(&MS).snapshot(LIST, &ordinary(), s).is_none());
    }
}
