//! Lower a pair of closed, voted integer selectors. Each physical invocation
//! carries two independent logical lanes. The only interaction inside a
//! selector must be the wave-wide decision to stop checking more keys.
use super::super::{
    Attr, Bin, MdDef, Module, Op, Term, TypeDef, V, for_each_operand, pred, successors,
};

#[cfg(test)]
mod tests;

const NAME: &str = "puffin.wave.select.0";
const GATES: usize = 26;
type Table = [u32; 32];

pub(super) fn run(m: &mut Module) {
    if let Some(plans) = plans(m) {
        let init: Vec<_> = plans[0].table.iter().map(|&n| m.i32(n)).collect();
        let ty = m.array(32, m.type_of(init[0]));
        let array = m.aggregate(ty, &init);
        let table = m.constant_global(NAME, array);
        let mut outputs = Vec::new();
        for plan in plans {
            plan.emit(m, table, &mut outputs);
        }
        let mut replacements = vec![None; m.insts.len()];
        for (id, value) in outputs {
            replacements[id as usize] = Some(value);
        }
        m.rewrite_values(&replacements);
    }
}

#[derive(Clone, Copy)]
struct Lane {
    enable: V,
    key: V,
    primary: V,
    aux: V,
}

struct Plan {
    head: usize,
    join: usize,
    lanes: [Lane; 2],
    carried: bool,
    table: Table,
    phi: [u32; 4],
    head_ops: Vec<u32>,
    interior: Vec<usize>,
}

impl Plan {
    fn emit(self, m: &mut Module, table: V, outputs: &mut Vec<(u32, V)>) {
        // Keep interleaved unrelated work, including operations scheduled
        // between the first vote and its terminator. No general cleanup.
        let b = self.head;
        m.blocks[b].body.retain(|id| !self.head_ops.contains(id));
        for block in self.interior {
            m.blocks[block] = Default::default();
        }
        for (i, lane) in self.lanes.iter().enumerate() {
            let zero = m.i32(0);
            // Enabled keys already feed the first vote and are masked to
            // five bits in the original IR. Keep that SSA value, including
            // the original select which guards the producer. The carried
            // key can be an arbitrary word when disabled. Never address
            // with that word, even for a dead load result.
            let index = if self.carried {
                m.select(b, lane.enable, lane.key, zero)
            } else {
                lane.key
            };
            let ptr = m.element(b, table, index);
            let mut primary = m.load(b, ptr);
            let k27 = m.i32(27);
            let hit = m.cmp(b, pred::EQ, index, k27);
            let fallback = m.i32(self.table[27]);
            let mut aux = m.select(b, hit, fallback, zero);
            if self.carried {
                primary = m.select(b, lane.enable, primary, lane.primary);
                // Residual keys after 24 and 25, as proved in region().
                let mask = m.i32(26);
                let bits = m.bin(b, Bin::And, index, mask);
                let residual = m.cmp(b, pred::EQ, bits, mask);
                aux = m.select(b, residual, aux, lane.aux);
            }
            outputs.push((self.phi[i], aux));
            outputs.push((self.phi[i + 2], primary));
        }
        m.blocks[b].term = Some(Term::Br(self.join));
    }
}

fn word(m: &Module, v: V) -> Option<u32> {
    let (32, n) = m.int_k(v)? else { return None };
    Some(n as u32)
}

fn vote(m: &Module, v: V) -> Option<V> {
    let &Op::Call(f, ref args) = m.op_of(v)? else {
        return None;
    };
    let &[op, c] = args.as_slice() else {
        return None;
    };
    let f = &m.funcs[f as usize];
    let TypeDef::Func(ret, params) = &m.types[f.ty.0 as usize] else {
        return None;
    };
    (f.name == "dx.op.waveAllTrue"
        && f.attr == Some(Attr::NoUnwind)
        && !f.body
        && word(m, op) == Some(114)
        && m.int_bits(*ret) == Some(1)
        && m.type_of(v) == *ret
        && m.type_of(c) == *ret
        && params.as_slice() == [m.type_of(op), *ret])
    .then_some(c)
}

// Match individual operations by SSA edge, never by an instruction
// number from a particular compilation. Every consumed operation must
// belong to the claimed block and be claimed exactly once.
struct Slice<'a> {
    m: &'a Module,
    body: &'a [u32],
    claimed: Vec<u32>,
}

#[derive(Clone, Copy)]
struct Test {
    key: V,
    label: u32,
    prior: V,
    pending: V,
}

impl<'a> Slice<'a> {
    fn new(m: &'a Module, block: usize) -> Self {
        Self {
            m,
            body: &m.blocks[block].body,
            claimed: Vec::new(),
        }
    }

    fn op(&mut self, v: V, bits: u32) -> Option<&'a Op> {
        let V::Inst(i) = v else { return None };
        if !self.body.contains(&i)
            || self.claimed.contains(&i)
            || self.m.int_bits(self.m.type_of(v))? != bits
        {
            return None;
        }
        self.claimed.push(i);
        self.m.op_of(v)
    }

    fn select(&mut self, v: V) -> Option<(V, V, V)> {
        let &Op::Select(c, a, b) = self.op(v, 32)? else {
            return None;
        };
        (self.m.int_bits(self.m.type_of(c))? == 1
            && self.m.int_bits(self.m.type_of(a))? == 32
            && self.m.int_bits(self.m.type_of(b))? == 32)
            .then_some((c, a, b))
    }

    fn test(&mut self, pending: V) -> Option<Test> {
        let &Op::Bin(Bin::And, cmp, prior) = self.op(pending, 1)? else {
            return None;
        };
        let &Op::Cmp(pred::NE, n, key) = self.op(cmp, 1)? else {
            return None;
        };
        let label = word(self.m, n)?;
        (self.m.int_bits(self.m.type_of(prior))? == 1
            && self.m.int_bits(self.m.type_of(key))? == 32)
            .then_some(Test {
                key,
                label,
                prior,
                pending,
            })
    }

    fn negated(&mut self, v: V) -> Option<V> {
        let &Op::Bin(Bin::Xor, x, one) = self.op(v, 1)? else {
            return None;
        };
        (self.m.int_k(one)? == (1, 1)).then_some(x)
    }

    fn gate(&mut self, v: V) -> Option<[Test; 2]> {
        self.op(v, 1)?;
        let both = vote(self.m, v)?;
        let &Op::Bin(Bin::And, a, b) = self.op(both, 1)? else {
            return None;
        };
        let a = self.negated(a)?;
        let b = self.negated(b)?;
        Some([self.test(a)?, self.test(b)?])
    }

    // The two select chains use exactly the same pending bits as the
    // final auxiliary update. Other surviving keys have primary zero.
    fn tail(
        &mut self,
        lane: Lane,
        pending: V,
        last: V,
        primary: V,
        aux: V,
        table: &mut Table,
    ) -> Option<()> {
        let (p25, n26, s25) = self.select(primary)?;
        let (p24, n25, s24) = self.select(s25)?;
        let (p23, n24, prior) = self.select(s24)?;
        let next = self.test(p24)?;
        let end = self.test(p25)?;
        if p23 != pending
            || prior != last
            || (next.key, next.prior, next.label) != (lane.key, p23, 24)
            || (end.key, end.prior, end.label) != (lane.key, p24, 25)
        {
            return None;
        }
        let (ne26, s27, c26) = self.select(n26)?;
        let (eq27, c27, zero) = self.select(s27)?;
        let &Op::Cmp(pred::NE, k26, x) = self.op(ne26, 1)? else {
            return None;
        };
        let &Op::Cmp(pred::EQ, k27, y) = self.op(eq27, 1)? else {
            return None;
        };
        if word(self.m, k26)? != 26
            || word(self.m, k27)? != 27
            || x != lane.key
            || y != lane.key
            || word(self.m, zero)? != 0
            || self.select(aux)? != (p25, s27, lane.aux)
        {
            return None;
        }
        table[24] = word(self.m, n24)?;
        table[25] = word(self.m, n25)?;
        table[26] = word(self.m, c26)?;
        table[27] = word(self.m, c27)?;
        Some(())
    }
}

fn lane(m: &Module, head: usize, first: Test, aux: V, primary: V) -> Option<(Lane, bool)> {
    let local = |v| matches!(v,V::Inst(id) if m.blocks[head].body.contains(&id));
    let &Op::Select(enable, masked, other) = m.op_of(first.key)? else {
        return None;
    };
    let &Op::Bin(Bin::And, a, b) = m.op_of(masked)? else {
        return None;
    };
    let input = if word(m, a) == Some(31) {
        b
    } else if word(m, b) == Some(31) {
        a
    } else {
        return None;
    };
    if enable != first.prior
        || !matches!(enable, V::Inst(_))
        || !local(first.key)
        || !local(masked)
        || !matches!(input, V::Inst(_))
        || [input, masked, other, aux, primary]
            .iter()
            .any(|&v| m.int_bits(m.type_of(v)) != Some(32))
    {
        return None;
    }
    let carried = matches!(other, V::Inst(_));
    if carried {
        let &Op::Select(c, zero, old) = m.op_of(primary)? else {
            return None;
        };
        if !local(aux)
            || !local(primary)
            || enable != c
            || word(m, zero)? != 0
            || !matches!(old, V::Inst(_))
            || m.int_bits(m.type_of(old))? != 32
        {
            return None;
        }
    } else if [other, aux, primary].iter().any(|&v| word(m, v) != Some(0)) {
        return None;
    }
    Some((
        Lane {
            enable,
            key: first.key,
            aux,
            primary,
        },
        carried,
    ))
}

fn edges(m: &Module, phi: [u32; 4], from: usize) -> Option<[V; 4]> {
    let edge = |id: u32| {
        let inst = &m.insts[id as usize];
        let Op::Phi(incoming) = &inst.op else {
            return None;
        };
        if incoming.len() != GATES + 1 || m.int_bits(inst.ty)? != 32 {
            return None;
        }
        incoming.iter().find(|(_, b)| *b == from).map(|&(v, _)| v)
    };
    Some([edge(phi[0])?, edge(phi[1])?, edge(phi[2])?, edge(phi[3])?])
}

fn region(m: &Module, incoming: &[usize], head: usize) -> Option<Plan> {
    let mut b = head;
    let mut interior = Vec::new();
    let mut head_ops = Vec::new();
    let mut gates = Vec::new();
    let mut exit = None;
    for turn in 0..GATES {
        let Some(Term::CondBr(c, leaf, next)) = m.blocks[b].term else {
            return None;
        };
        for to in [leaf, next] {
            if to == head
                || to == 0
                || incoming[to] != 1
                || interior.contains(&to)
                || !m.blocks[to].phis.is_empty()
            {
                return None;
            }
            interior.push(to);
        }
        let pad = &m.blocks[leaf];
        let Some(Term::Br(to)) = pad.term else {
            return None;
        };
        if !pad.body.is_empty() || exit.is_some_and(|j| j != to) {
            return None;
        }
        exit = Some(to);
        let mut body = Slice::new(m, b);
        let gate = body.gate(c)?;
        if turn == 0 {
            head_ops = body.claimed;
        }
        gates.push((b, leaf, gate));
        b = next;
    }
    let join = exit?;
    if join == head
        || join == 0
        || interior.contains(&join)
        || incoming[join] != GATES + 1
        || !matches!(m.blocks[b].term,Some(Term::Br(j)) if j==join)
    {
        return None;
    }
    let phi = <[u32; 4]>::try_from(m.blocks[join].phis.as_slice()).ok()?;
    let initial = edges(m, phi, gates[0].1)?;
    let first = gates[0].2;
    let (left, carried) = lane(m, head, first[0], initial[0], initial[2])?;
    let (right, second) = lane(m, head, first[1], initial[1], initial[3])?;
    if carried != second || left.enable == right.enable || left.key == right.key {
        return None;
    }
    let lanes = [left, right];
    let mut pending = [left.enable, right.enable];
    let mut last = [left.primary, right.primary];
    let mut tables = [[0; 32]; 2];
    let mut seen = 0u32;

    // Induction, separately for each logical lane. pending starts at
    // enable. Each step selects the current label's literal only while
    // pending, then clears pending on a match. Label zero uses the
    // initial primary (zero if enabled). A resolved value cannot change
    // again, even if another lane forces every subsequent step to run.
    // Every early edge must supply precisely that accumulator and the
    // unchanged auxiliary. A WaveAllTrue can take such an edge only if
    // BOTH local pending bits are clear on EVERY participating thread.
    // No full-wave, shared-key, or fixed active-set assumption is needed.
    for (turn, &(block, leaf, gate)) in gates.iter().enumerate() {
        let label = gate[0].label;
        let bit = 1u32.checked_shl(label)?;
        if (turn == 0 && label != 0) || gate[1].label != label || seen & bit != 0 {
            return None;
        }
        seen |= bit;
        let out = edges(m, phi, leaf)?;
        let mut body = Slice::new(m, block);
        for i in 0..2 {
            if gate[i].key != lanes[i].key || gate[i].prior != pending[i] || out[i] != lanes[i].aux
            {
                return None;
            }
            if turn != 0 {
                let (p, n, prior) = body.select(out[i + 2])?;
                if p != pending[i] || prior != last[i] {
                    return None;
                }
                tables[i][label as usize] = word(m, n)?;
                last[i] = out[i + 2];
            }
            pending[i] = gate[i].pending;
        }
        // Eight distinct i1 gate operations plus the two i32 selects.
        // No other calls, reads, writes, PHIs or barriers on continuation.
        if turn != 0 && body.body.len() != 10 {
            return None;
        }
    }
    // All values except 24..27 and 30..31 have a voted arm.
    if seen != !(0b1100_1111u32 << 24) {
        return None;
    }
    let out = edges(m, phi, b)?;
    let mut tail = Slice::new(m, b);
    for i in 0..2 {
        tail.tail(
            lanes[i],
            pending[i],
            last[i],
            out[i + 2],
            out[i],
            &mut tables[i],
        )?;
    }
    if tail.claimed.len() != tail.body.len() || tables[0] != tables[1] {
        return None;
    }
    Some(Plan {
        head,
        join,
        lanes,
        carried,
        table: tables[0],
        phi,
        head_ops,
        interior,
    })
}

#[cfg(all(test, feature = "host"))]
pub(super) fn fixture_regions(
    m: &Module,
) -> Option<Vec<(usize, usize, Vec<u32>, Vec<usize>, [[V; 4]; 2])>> {
    let mut pair = plans(m)?;
    pair.sort_by_key(|p| p.carried);
    Some(
        pair.into_iter()
            .map(|p| {
                (
                    p.head,
                    p.join,
                    p.head_ops,
                    p.interior,
                    p.lanes.map(|l| [l.enable, l.key, l.primary, l.aux]),
                )
            })
            .collect(),
    )
}

fn plans(m: &Module) -> Option<[Plan; 2]> {
    if m.pixel_stage
        || m.globals.iter().any(|g| g.name == NAME)
        || m.funcs.iter().any(|f| f.name == NAME)
    {
        return None;
    }
    let live = m.reached();
    let mut incoming = vec![0usize; live.len()];
    for (i, b) in m.blocks.iter().enumerate() {
        if live[i] {
            for &to in successors(b.term).iter() {
                incoming[to] += 1;
            }
        }
    }
    let mut found = Vec::new();
    for (head, block) in m.blocks.iter().enumerate() {
        if !live[head] {
            continue;
        }
        let Some(Term::CondBr(c, _, _)) = block.term else {
            continue;
        };
        if vote(m, c).is_some()
            && let Some(plan) = region(m, &incoming, head)
        {
            if found.len() == 2 {
                return None;
            }
            found.push(plan);
        }
    }
    let pair: [Plan; 2] = found.try_into().ok()?;
    if pair[0].carried == pair[1].carried || pair[0].table != pair[1].table {
        return None;
    }
    let mut used = vec![false; live.len()];
    let mut removed = vec![false; m.insts.len()];
    let mut phis = vec![false; m.insts.len()];
    for p in &pair {
        for &b in p.interior.iter().chain([&p.head, &p.join]) {
            if std::mem::replace(&mut used[b], true) {
                return None;
            }
        }
        for &id in &p.head_ops {
            removed[id as usize] = true;
        }
        for &b in &p.interior {
            for &id in &m.blocks[b].body {
                removed[id as usize] = true;
            }
        }
        for id in p.phi {
            phis[id as usize] = true;
        }
    }
    let gone = |v| matches!(v,V::Inst(i) if removed[i as usize]);
    for p in &pair {
        for lane in p.lanes {
            if [lane.key, lane.enable, lane.primary, lane.aux]
                .into_iter()
                .any(gone)
            {
                return None;
            }
        }
    }
    for (i, block) in m.blocks.iter().enumerate() {
        if !live[i] {
            continue;
        }
        if !pair.iter().any(|p| p.head == i || p.interior.contains(&i))
            && matches!(block.term,Some(Term::CondBr(v,_,_)) if gone(v))
        {
            return None;
        }
        for &id in block.phis.iter().chain(&block.body) {
            if phis[id as usize] || removed[id as usize] {
                continue;
            }
            let mut escaped = false;
            for_each_operand(&m.insts[id as usize].op, |v| escaped |= gone(v));
            if escaped {
                return None;
            }
        }
    }
    if m.mds.iter().any(|md| {
        matches!(md,MdDef::Value(_,V::Inst(i))
        if removed[*i as usize] || phis[*i as usize])
    }) {
        return None;
    }
    Some(pair)
}
