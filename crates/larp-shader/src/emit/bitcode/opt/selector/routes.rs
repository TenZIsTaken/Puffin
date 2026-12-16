//! Collapse multiple flag tests after a finite selector into one exact
//! key-membership test. Check the output of every surviving phi, including
//! the false-path carrier of a value from outside the region. No access,
//! call, arithmetic, vote or other work may hide on a bypassed path.
use super::super::Tree;
use super::{Bin, Module, Op, Plan, Term, V, for_each_operand, literal, pred};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expr {
    Value(V),
    Integer(u32),
    Mask(u32),
}

struct Arm {
    test: usize,
    mask: u32,
    cond: V,
    hit: usize,
    miss: usize,
    // Some input programs retain two empty pads and a separate phi join.
    diamond: Option<(usize, usize, usize)>,
}

struct Chain {
    arms: Vec<Arm>,
    blocks: Vec<usize>,
    join: usize,
}

pub(super) struct Route {
    head: usize,
    join: usize,
    miss: usize,
    hits: Vec<usize>,
    include: u32,
    output: Vec<(u32, Expr)>,
    fallback: Vec<(u32, Expr)>,
}

fn pad(m: &Module, tree: &Tree, b: usize, from: usize) -> Option<usize> {
    let block = &m.blocks[b];
    let Some(Term::Br(next)) = block.term else {
        return None;
    };
    (b != 0 && tree.preds[b] == [from] && block.phis.is_empty() && block.body.is_empty())
        .then_some(next)
}

fn arm(m: &Module, tree: &Tree, test: usize, word: V) -> Option<(Arm, usize)> {
    let block = &m.blocks[test];
    let Some(Term::CondBr(cond, yes, no)) = block.term else {
        return None;
    };
    let [bits, c, rest @ ..] = block.body.as_slice() else {
        return None;
    };
    if test == 0 || !block.phis.is_empty() || cond != V::Inst(*c) || yes == no {
        return None;
    }
    let Op::Bin(Bin::And, k, x) = m.insts[*bits as usize].op else {
        return None;
    };
    let mask = literal(m, k)?;
    if x != word
        || mask == 0
        || !matches!(m.insts[*c as usize].op,Op::Cmp(pred::EQ,a,v) if a==k && v==V::Inst(*bits))
        || rest.len() > 8
        || rest.iter().any(|&id| {
            !matches!(m.insts[id as usize].op,
            Op::Select(cc,_,_) if cc==cond)
        })
    {
        return None;
    }
    // Diamond arms are used only for passthrough values. There is no
    // reconvergence-dependent operation inside either shape.
    let (hit, miss, from, diamond) =
        if let (Some(a), Some(b)) = (pad(m, tree, yes, test), pad(m, tree, no, test)) {
            if a != b
                || a == 0
                || tree.preds[a].len() != 2
                || !m.blocks[a].body.is_empty()
                || m.blocks[a].phis.len() > 8
            {
                return None;
            }
            let Some(Term::CondBr(v, t, f)) = m.blocks[a].term else {
                return None;
            };
            if v != cond || t == f {
                return None;
            }
            (t, f, a, Some((yes, no, a)))
        } else {
            (yes, no, test, None)
        };
    let join = pad(m, tree, hit, from)?;
    if miss == 0 || tree.preds[miss] != [from] || !m.blocks[miss].phis.is_empty() {
        return None;
    }
    Some((
        Arm {
            test,
            mask,
            cond,
            hit,
            miss,
            diamond,
        },
        join,
    ))
}

fn chain(m: &Module, tree: &Tree, head: usize, word: V) -> Option<Chain> {
    let mut arms = vec![];
    let mut blocks = vec![];
    let mut test = head;
    let mut join = None;
    while let Some((a, to)) = arm(m, tree, test, word) {
        if join.is_some_and(|j| j != to) {
            break;
        }
        if arms.len() == 8 {
            return None;
        }
        join = Some(to);
        blocks.extend([test, a.hit]);
        if let Some((yes, no, b)) = a.diamond {
            blocks.extend([yes, no, b]);
        }
        test = a.miss;
        arms.push(a);
    }
    let join = join?;
    if arms.len() < 3
        || join == 0
        || join == test
        || blocks.contains(&join)
        || blocks.contains(&test)
        || !(1..=16).contains(&m.blocks[join].phis.len())
    {
        return None;
    }
    blocks.sort_unstable();
    if blocks.windows(2).any(|w| w[0] == w[1]) {
        return None;
    }
    Some(Chain { arms, blocks, join })
}

fn edge(m: &Module, id: u32, from: usize) -> Option<V> {
    let Op::Phi(edges) = &m.insts[id as usize].op else {
        return None;
    };
    let mut values = edges.iter().filter(|e| e.1 == from);
    let v = values.next()?.0;
    values.next().is_none().then_some(v)
}

fn internal(ids: &[u32], v: V) -> Option<u32> {
    if let V::Inst(i) = v
        && ids.contains(&i)
    {
        return Some(i);
    }
    None
}

type Row = Vec<(u32, Expr)>;

// Interpret only closed scalar operations, retaining each unknown input
// by exact SSA identity. This never consults a descriptor or constant buffer.
fn eval(m: &Module, chain: &Chain, ids: &[u32], word: V, n: u32) -> Option<(bool, Row)> {
    let mut state = Vec::<(u32, Expr)>::new();
    let read = |state: &Row, v: V| {
        if let Some(id) = internal(ids, v) {
            state.iter().find(|e| e.0 == id).map(|e| e.1)
        } else if v == word {
            Some(Expr::Integer(n))
        } else if let Some(k) = literal(m, v) {
            Some(Expr::Integer(k))
        } else {
            Some(Expr::Value(v))
        }
    };
    for a in &chain.arms {
        let hit = n & a.mask == a.mask;
        let body = &m.blocks[a.test].body;
        state.push((body[0], Expr::Integer(n & a.mask)));
        // Keep i1 separate. No use of the test other than a validated
        // control edge or select condition may escape.
        for &id in &body[2..] {
            let Op::Select(c, t, f) = m.insts[id as usize].op else {
                return None;
            };
            if c != a.cond {
                return None;
            }
            state.push((id, read(&state, if hit { t } else { f })?));
        }
        if let Some((yes, no, b)) = a.diamond {
            for &id in &m.blocks[b].phis {
                let v = edge(m, id, if hit { yes } else { no })?;
                state.push((id, read(&state, v)?));
            }
        }
        if hit {
            let outputs = m.blocks[chain.join]
                .phis
                .iter()
                .map(|&id| Some((id, read(&state, edge(m, id, a.hit)?)?)))
                .collect::<Option<Row>>()?;
            return Some((true, outputs));
        }
    }
    Some((false, state))
}

fn expression(rows: &[(u32, Row)], id: u32) -> Option<Expr> {
    let at = |row: &Row| row.iter().find(|p| p.0 == id).map(|p| p.1);
    let first = at(&rows.first()?.1)?;
    if rows.iter().all(|(_, row)| at(row) == Some(first)) {
        return Some(first);
    }
    // A single mask of the original word may represent the entire
    // column. Confirm every bit on every input at this exit.
    let mut bits = 0;
    for (_, row) in rows {
        let Expr::Integer(n) = at(row)? else {
            return None;
        };
        bits |= n;
    }
    if rows
        .iter()
        .all(|(n, row)| at(row) == Some(Expr::Integer(*n)))
    {
        return Some(Expr::Mask(u32::MAX));
    }
    rows.iter()
        .all(|(n, row)| at(row) == Some(Expr::Integer(n & bits)))
        .then_some(Expr::Mask(bits))
}

fn prove(m: &Module, tree: &Tree, p: &Plan, chain: Chain) -> Option<Route> {
    let word = V::Inst(p.phi);
    let head = chain.arms[0].test;
    if !Module::dominates(&tree.idom, p.join, head) {
        return None;
    }
    let miss = chain.arms.last()?.miss;
    let hits: Vec<_> = chain.arms.iter().map(|a| a.hit).collect();
    let ids: Vec<_> = chain
        .blocks
        .iter()
        .flat_map(|&b| {
            let b = &m.blocks[b];
            b.phis.iter().chain(&b.body).copied()
        })
        .collect();
    let mut escapes = Vec::new();
    for &b in &tree.order {
        if chain.blocks.contains(&b) {
            continue;
        }
        let block = &m.blocks[b];
        let mut valid = true;
        let mut check = |site: usize, v| {
            if let Some(id) = internal(&ids, v) {
                valid &= Module::dominates(&tree.idom, miss, site);
                if !escapes.contains(&id) {
                    escapes.push(id);
                }
            }
        };
        for &id in &block.phis {
            let Op::Phi(edges) = &m.insts[id as usize].op else {
                return None;
            };
            for &(v, from) in edges {
                if b != chain.join || !hits.contains(&from) {
                    check(from, v);
                }
            }
        }
        for &id in &block.body {
            for_each_operand(&m.insts[id as usize].op, |v| check(b, v));
        }
        if let Some(Term::CondBr(c, _, _)) = block.term {
            check(b, c);
        }
        if !valid {
            return None;
        }
    }
    let mut include = 0;
    let mut matched = Vec::new();
    let mut continued = Vec::new();
    for (index, &value) in p.table.iter().enumerate() {
        let (hit, row) = eval(m, &chain, &ids, word, value)?;
        if hit {
            include |= 1u32 << index;
            matched.push((value, row));
        } else {
            continued.push((value, row));
        }
    }
    if include == 0 || include == u32::MAX {
        return None;
    }
    let project = |rows: &[(u32, Row)], ids: &[u32]| {
        ids.iter()
            .map(|&id| Some((id, expression(rows, id)?)))
            .collect::<Option<Row>>()
    };
    Some(Route {
        head,
        join: chain.join,
        miss,
        hits,
        include,
        output: project(&matched, &m.blocks[chain.join].phis)?,
        fallback: project(&continued, &escapes)?,
    })
}

pub(super) fn plan(m: &Module, p: &Plan) -> Option<Route> {
    let tree = m.dominator_tree();
    for &b in &tree.order {
        if let Some(c) = chain(m, &tree, b, V::Inst(p.phi)) {
            // A rejected full ladder must not silently turn into a
            // trial on a different suffix of the same control flow.
            return prove(m, &tree, p, c);
        }
    }
    None
}

impl Route {
    pub(super) fn apply(self, m: &mut Module, key: V, word: V, replace: &mut Vec<(u32, V)>) {
        let b = self.head;
        #[cfg(test)]
        eprintln!(
            "selector route tests={} keys={} outputs={} carried={}",
            self.hits.len(),
            self.include.count_ones(),
            self.output.len(),
            self.fallback.len()
        );
        m.blocks[b].body.clear();
        let set = m.i32(self.include);
        let bits = m.bin(b, Bin::LShr, set, key);
        let one = m.i32(1);
        let flag = m.bin(b, Bin::And, bits, one);
        let zero = m.i32(0);
        let cond = m.cmp(b, pred::NE, zero, flag);
        m.blocks[b].term = Some(Term::CondBr(cond, self.join, self.miss));
        let materialize = |e: Expr, m: &mut Module| match e {
            Expr::Value(v) => v,
            Expr::Integer(n) => m.i32(n),
            Expr::Mask(u32::MAX) => word,
            Expr::Mask(mask) => {
                let mask = m.i32(mask);
                m.bin(b, Bin::And, mask, word)
            }
        };
        for (id, e) in self.output {
            let v = materialize(e, m);
            let Op::Phi(edges) = &mut m.insts[id as usize].op else {
                unreachable!()
            };
            edges.retain(|&(_, from)| !self.hits.contains(&from));
            edges.push((v, b));
        }
        for (id, e) in self.fallback {
            replace.push((id, materialize(e, m)));
        }
    }
}
