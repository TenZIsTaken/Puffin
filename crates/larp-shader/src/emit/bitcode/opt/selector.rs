//! Prove a single-exit scalar decision ladder is a total function of one
//! masked integer. Evaluate its exact IR for the entire key space and emit
//! a private immutable table. No guessing from observed inputs, external
//! memory, vote removal or cross-lane assumptions.
use super::{Bin, Module, Op, Term, V, for_each_operand, pred, successors};
use std::sync::OnceLock;

#[cfg(all(test, feature = "host"))]
#[path = "selector/fixture_tests.rs"]
mod fixture;
mod routes;
#[cfg(test)]
mod tests;
mod wave;

const SIZE: usize = 32;
const NAME: &str = "puffin.select.0";

pub(in crate::emit) fn run(m: &mut Module) {
    #[cfg(all(test, feature = "host"))]
    fixture::capture(m, crate::emit::by_hash::current_hash());
    static ACTIVE: OnceLock<(bool, bool, bool)> = OnceLock::new();
    let &(scalar, voted, routes) = ACTIVE.get_or_init(|| {
        let setting = std::env::var("LARP_SCALAR_SELECTOR");
        let routes = setting.as_deref() == Ok("routes");
        (
            routes || setting.as_deref() == Ok("1"),
            std::env::var("LARP_WAVE_SELECTOR").as_deref() == Ok("1"),
            routes,
        )
    });
    if !(scalar || voted)
        || !cfg!(windows)
        || larp_core::host::on_wine()
        || !crate::emit::lower::host_nvidia()
        || crate::emit::lower::host_max_wave() != 32
    {
        return;
    }
    let hash = crate::emit::by_hash::current_hash();
    // Lane pairs lower a logical wave64 before packing it onto a physical
    // wave32. host_uses_wave32() deliberately reports false in that scope.
    if voted && hash == 0xbe6ce5d849d51127 && crate::emit::lower::in_lane_pairs() {
        return wave::run(m);
    }
    if !scalar
        || !crate::emit::lower::host_uses_wave32()
        || !matches!(hash, 0x5cf00dc39042edaf | 0x940c2635dc1312f4)
    {
        return;
    }
    if let Some(plan) = plan(m) {
        #[cfg(test)]
        eprintln!(
            "scalar selector {hash:016x} branches={} keys={SIZE}",
            plan.cases
        );
        plan.apply(m, routes);
    }
}

struct Plan {
    head: usize,
    join: usize,
    phi: u32,
    key: V,
    cases: usize,
    table: [u32; SIZE],
}

fn literal(m: &Module, v: V) -> Option<u32> {
    let (32, u) = m.int_k(v)? else { return None };
    Some(u as u32)
}

fn masked(m: &Module, v: V) -> bool {
    matches!(m.op_of(v),Some(&Op::Bin(Bin::And,a,b))
        if (literal(m,a)==Some(31) || literal(m,b)==Some(31))
            && m.int_bits(m.type_of(v))==Some(32))
}

// A pure selector is i32 constants and selects, with conditions made
// only from tests on key and boolean and. Operands must be earlier
// instructions in this block or the original dominating key.
fn tail(m: &Module, block: usize, key: V, n: u32, output: V) -> Option<u32> {
    let mut values = Vec::<(V, u32)>::new();
    for &id in &m.blocks[block].body {
        let inst = &m.insts[id as usize];
        let value = |v: V, bits| {
            if v == key && bits == 32 {
                return Some(n);
            }
            if m.int_bits(m.type_of(v))? != bits {
                return None;
            }
            m.int_k(v)
                .map(|(_, k)| k as u32)
                .or_else(|| values.iter().find(|e| e.0 == v).map(|e| e.1))
        };
        let (bits, result) = match inst.op {
            Op::Cmp(test @ (pred::EQ | pred::NE), a, b) => (
                1,
                u32::from((value(a, 32)? == value(b, 32)?) == (test == pred::EQ)),
            ),
            Op::Bin(Bin::And, a, b) => (1, value(a, 1)? & value(b, 1)?),
            Op::Select(cond, a, b) => {
                let (a, b) = (value(a, 32)?, value(b, 32)?);
                (32, if value(cond, 1)? != 0 { a } else { b })
            }
            _ => return None,
        };
        if m.int_bits(inst.ty)? != bits {
            return None;
        }
        values.push((V::Inst(id), result));
    }
    values.last().filter(|v| v.0 == output).map(|v| v.1)
}

fn plan(m: &Module) -> Option<Plan> {
    if m.globals.iter().any(|g| g.name == NAME) {
        return None;
    }
    let live = m.reached();
    let mut incoming = vec![0u32; live.len()];
    for (i, block) in m.blocks.iter().enumerate() {
        if live[i] {
            for &to in successors(block.term).iter() {
                incoming[to] += 1;
            }
        }
    }
    // At most one region per application. Never enumerate arbitrary
    // control-flow paths or clone a module.
    for (i, b) in m.blocks.iter().enumerate() {
        if !live[i] {
            continue;
        }
        let Some(Term::CondBr(c, _, _)) = b.term else {
            continue;
        };
        let Some(&Op::Cmp(pred::NE, a, key)) = m.op_of(c) else {
            continue;
        };
        if literal(m, a) == Some(0)
            && masked(m, key)
            && let Some(p) = region(m, i, key, &live, &incoming)
        {
            return Some(p);
        }
    }
    None
}

fn region(m: &Module, head: usize, key: V, live: &[bool], incoming: &[u32]) -> Option<Plan> {
    let mut b = head;
    let mut arms = Vec::new();
    let mut labels = 0u32;
    let mut join = None;
    let mut internal = vec![false; m.blocks.len()];
    let mut removed = vec![false; m.insts.len()];
    while let Some(Term::CondBr(V::Inst(id), next, leaf)) = m.blocks[b].term {
        let block = &m.blocks[b];
        if block.body.last() != Some(&id)
            || (b != head && (block.body.len() != 1 || !block.phis.is_empty()))
        {
            return None;
        }
        let Op::Cmp(pred::NE, a, k) = m.insts[id as usize].op else {
            return None;
        };
        let label = literal(m, a)?;
        let bit = 1u32.checked_shl(label)?;
        if k != key || labels & bit != 0 {
            return None;
        }
        labels |= bit;
        removed[id as usize] = true;
        for to in [next, leaf] {
            if to == head
                || to == 0
                || incoming[to] != 1
                || std::mem::replace(&mut internal[to], true)
            {
                return None;
            }
        }
        let hit = &m.blocks[leaf];
        let Some(Term::Br(to)) = hit.term else {
            return None;
        };
        if !hit.body.is_empty() || !hit.phis.is_empty() || join.is_some_and(|j| j != to) {
            return None;
        }
        join = Some(to);
        arms.push((label, leaf));
        b = next;
    }
    let join = join?;
    let last = &m.blocks[b];
    if arms.len() < 16
        || arms.len() >= SIZE
        || join == head
        || join == 0
        || internal[join]
        || !matches!(last.term,Some(Term::Br(to)) if to==join)
        || !last.phis.is_empty()
        || !(1..=32).contains(&last.body.len())
        || incoming[join] as usize != arms.len() + 1
    {
        return None;
    }
    for &id in &last.body {
        removed[id as usize] = true;
    }
    let &[phi] = m.blocks[join].phis.as_slice() else {
        return None;
    };
    let inst = &m.insts[phi as usize];
    let Op::Phi(edges) = &inst.op else {
        return None;
    };
    if edges.len() != arms.len() + 1 || m.int_bits(inst.ty) != Some(32) {
        return None;
    }
    let edge = |from| edges.iter().find(|p| p.1 == from).map(|p| p.0);
    let output = edge(b)?;
    let mut table = [0; SIZE];
    for (n, value) in table.iter_mut().enumerate() {
        *value = tail(m, b, key, n as u32, output)?;
    }
    for &(n, from) in &arms {
        table[n as usize] = literal(m, edge(from)?)?;
    }

    // Reject even an incidental second use of the first condition.
    // Keep every predecessor of the head and successor of the join.
    let uses_removed = |v: V| matches!(v,V::Inst(i) if removed[i as usize]);
    for (i, block) in m.blocks.iter().enumerate() {
        if !live[i] || internal[i] {
            continue;
        }
        if i != head && matches!(block.term,Some(Term::CondBr(v,_,_)) if uses_removed(v)) {
            return None;
        }
        for &id in block.phis.iter().chain(&block.body) {
            if id == phi || removed[id as usize] {
                continue;
            }
            let mut escaped = false;
            for_each_operand(&m.insts[id as usize].op, |v| escaped |= uses_removed(v));
            if escaped {
                return None;
            }
        }
    }
    Some(Plan {
        head,
        join,
        phi,
        key,
        cases: arms.len(),
        table,
    })
}

impl Plan {
    fn apply(self, m: &mut Module, classify: bool) {
        debug_assert!((16..SIZE).contains(&self.cases));
        let route = classify.then(|| routes::plan(m, &self)).flatten();
        let init: Vec<_> = self.table.into_iter().map(|n| m.i32(n)).collect();
        let ty = m.array(SIZE as u32, m.type_of(self.key));
        let aggregate = m.aggregate(ty, &init);
        let global = m.constant_global(NAME, aggregate);
        m.blocks[self.head].body.pop();
        let ptr = m.element(self.head, global, self.key);
        let value = m.load(self.head, ptr);
        m.blocks[self.head].term = Some(Term::Br(self.join));
        let mut extra = Vec::new();
        if let Some(route) = route {
            route.apply(m, self.key, value, &mut extra);
        }
        let mut replacements = vec![None; m.insts.len()];
        replacements[self.phi as usize] = Some(value);
        for (id, value) in extra {
            replacements[id as usize] = Some(value);
        }
        m.rewrite_values(&replacements);
        m.drop_dead();
    }
}
