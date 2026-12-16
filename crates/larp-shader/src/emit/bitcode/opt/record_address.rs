//! Late address-only optimization of repeated raw reads in a mesh loop.
//! The original lowerer protects a 32-bit byte address with
//! UMin(index * stride + field, LIMIT - bias) + bias. Prove that neither
//! the wrap nor clamp can occur, including the final component, then use
//! (index * stride + bias) + field. This does not prove the view contains
//! the record. Preserve every load exactly, including mask, OOB behavior,
//! handle, order and executing lanes. No dependence on load widening.

use super::{Attr, Bin, MdDef, Module, Op, Term, Tree, USER_DATA_SPACE, V, pred};
use crate::emit::lower;
use std::sync::OnceLock;

#[cfg(test)]
mod tests;

#[cfg(test)]
thread_local! {
    pub(in crate::emit) static TEST_DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

const LIMIT: u32 = 0x7fff_ffc0;
const BIAS_MASK: u32 = 12;
const MAX_FIELDS: usize = 16;

pub(super) fn run(m: &mut Module) {
    static ACTIVE: OnceLock<bool> = OnceLock::new();
    if !*ACTIVE.get_or_init(|| std::env::var("LARP_RECORD_ADDRESS").as_deref() == Ok("1"))
        || !cfg!(windows)
        || larp_core::host::on_wine()
        || !lower::host_nvidia()
        || lower::host_max_wave() != 32
        || !lower::host_uses_wave32()
        // Restrict the first experiment to one archived MS. All semantic
        // checks below are independent of source identity and block order.
        || crate::emit::by_hash::current_hash() != 0xadc5_c689_b055_2cc2
    {
        return;
    }
    #[cfg(test)]
    if TEST_DISABLED.get() {
        return;
    }
    let _stats = optimize(m);
    #[cfg(test)]
    eprintln!(
        "record address {:016x} headers={} clamps={} removed={}",
        crate::emit::by_hash::current_hash(),
        _stats.0,
        _stats.1,
        _stats.2,
    );
}

fn id(v: V) -> Option<u32> {
    let V::Inst(i) = v else { return None };
    Some(i)
}

fn lit(m: &Module, v: V) -> Option<u32> {
    let (32, k) = m.int_k(v)? else { return None };
    u32::try_from(k).ok()
}

fn i32_value(m: &Module, v: V) -> bool {
    matches!(v, V::Inst(_) | V::Const(_)) && m.int_bits(m.type_of(v)) == Some(32)
}

// Both counters must be zero on the one external edge, and increment
// exactly once on the same backedge. They need not have the same SSA id.
fn counter(m: &Module, head: usize, pre: usize, latch: usize, next: V) -> Option<V> {
    let &Op::Bin(Bin::Add, value, one) = m.op_of(next)? else {
        return None;
    };
    let Op::Phi(incoming) = m.op_of(value)? else {
        return None;
    };
    (i32_value(m, value)
        && i32_value(m, next)
        && lit(m, one) == Some(1)
        && m.blocks[head].phis.contains(&id(value)?)
        && m.blocks[latch].body.contains(&id(next)?)
        && incoming.len() == 2
        && incoming.contains(&(next, latch))
        && incoming
            .iter()
            .any(|&(v, b)| b == pre && lit(m, v) == Some(0)))
    .then_some(value)
}

fn bounded_index(m: &Module, tree: &Tree, depth: &[u32], head: usize) -> Option<(V, u32)> {
    let &[x, y] = tree.preds[head].as_slice() else {
        return None;
    };
    let (pre, latch) = if Module::dominates(&tree.idom, head, x) {
        (y, x)
    } else {
        (x, y)
    };
    let Term::CondBr(stop, exit, back) = m.term(latch)? else {
        return None;
    };
    if head == 0
        || pre == latch
        || !matches!(m.term(pre), Some(Term::Br(h)) if h == head)
        || !Module::dominates(&tree.idom, head, latch)
        || back != head
        || depth[head] != 1
        || depth[latch] != 1
        || depth[pre] != 0
        || depth[exit] != 0
    {
        return None;
    }
    let &Op::Bin(Bin::Or, done, watchdog) = m.op_of(stop)? else {
        return None;
    };
    let &Op::Cmp(pred::IUGE, tick, bound) = m.op_of(watchdog)? else {
        return None;
    };
    let &Op::Cmp(pred::EQ | pred::IUGE, next, _) = m.op_of(done)? else {
        return None;
    };
    let body = &m.blocks[latch].body;
    if ![done, watchdog, stop]
        .into_iter()
        .all(|v| id(v).is_some_and(|i| body.contains(&i)) && m.int_bits(m.type_of(v)) == Some(1))
    {
        return None;
    }
    counter(m, head, pre, latch, tick)?;
    let index = counter(m, head, pre, latch, next)?;
    // Reject zero. Otherwise the watchdog becomes true at or before
    // u32::MAX, while both counters are still exact unsigned integers.
    Some((index, lit(m, bound)?.checked_sub(1)?))
}

// Require the packed shift from b0. The actual word and row may vary.
// Even the full u32 domain of the word produces only 0, 4, 8 or 12.
fn packed_bias(m: &Module, bias: V) -> Option<()> {
    let &Op::Bin(Bin::And, shifted, mask) = m.op_of(bias)? else {
        return None;
    };
    let &Op::Bin(Bin::LShr, word, n) = m.op_of(shifted)? else {
        return None;
    };
    let &Op::Extract(row, 0..=3) = m.op_of(word)? else {
        return None;
    };
    let &[op, handle, index] = m.call_args(row, "dx.op.cbufferLoadLegacy.i32")? else {
        return None;
    };
    (lit(m, mask)? == BIAS_MASK
        && lit(m, n)? < 32
        && lit(m, op)? == 59
        && i32_value(m, index)
        && !m.undef_value(index)
        && i32_value(m, shifted)
        && i32_value(m, word)
        && m.singleton_binding(handle) == Some((0, u64::from(USER_DATA_SPACE), 2)))
    .then_some(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Record {
    handle: V,
    base: V,
    bias: V,
    stride: u32,
}

struct Field {
    raw: u32,
    add: u32,
    clamp: u32,
    limit: u32,
    // Instruction and original literal for a nonzero byte displacement.
    offset: Option<(u32, V)>,
    start: u32,
    end: u32,
}

fn field(m: &Module, raw: u32, index: V, last: u32) -> Option<(Record, Field)> {
    let (f, args, _) = m.raw_srv_load(raw)?;
    let &[opcode, handle, at, secondary, mask, align] = args else {
        return None;
    };
    let (8, mask @ (1 | 3 | 7 | 15)) = m.int_k(mask)? else {
        return None;
    };
    if m.funcs[f as usize].name != "dx.op.rawBufferLoad.f32"
        || m.funcs[f as usize].attr != Some(Attr::ReadOnly)
        || lit(m, opcode)? != 139
        || !i32_value(m, secondary)
        || !m.undef_value(secondary)
        || lit(m, align)? != 4
    {
        return None;
    }
    let &Op::Bin(Bin::Add, min, bias) = m.op_of(at)? else {
        return None;
    };
    let op @ Op::Call(func, _) = m.op_of(min)? else {
        return None;
    };
    let (addr, cap) = m.binary_i32_operands(op, 40)?;
    let &Op::Bin(Bin::Sub, limit, shift) = m.op_of(cap)? else {
        return None;
    };
    let (base, start, offset) = match *m.op_of(addr)? {
        Op::Bin(Bin::Add, base, k) if lit(m, k)? != 0 => (base, lit(m, k)?, Some((id(addr)?, k))),
        Op::Bin(Bin::Mul, ..) => (addr, 0, None),
        _ => return None,
    };
    let &Op::Bin(Bin::Mul, i, step) = m.op_of(base)? else {
        return None;
    };
    let stride = lit(m, step)?;
    let end = start.checked_add(mask.count_ones() * 4)?;
    if m.funcs[*func as usize].attr != Some(Attr::ReadNone)
        || i != index
        || shift != bias
        || lit(m, limit)? != LIMIT
        || ![at, bias, min, addr, cap, base]
            .into_iter()
            .all(|v| i32_value(m, v))
        || !stride.is_multiple_of(4)
        || !start.is_multiple_of(4)
        || end > stride
        || last
            .checked_mul(stride)?
            .checked_add(end - 1)?
            .checked_add(BIAS_MASK)?
            > LIMIT
    {
        return None;
    }
    Some((
        Record {
            handle,
            base,
            bias,
            stride,
        },
        Field {
            raw,
            add: id(at)?,
            clamp: id(min)?,
            limit: id(cap)?,
            offset,
            start,
            end,
        },
    ))
}

struct Plan {
    head: usize,
    record: Record,
    fields: Vec<Field>,
    erase: Vec<u32>,
}

fn plan(m: &Module, head: usize, index: V, last: u32, uses: &[u32]) -> Option<Plan> {
    let body = &m.blocks[head].body;
    if body.len() > 512 {
        return None;
    }
    let pos = |i| body.iter().position(|&j| j == i);
    let mut record = None;
    let mut fields: Vec<Field> = Vec::new();
    let mut caps = Vec::new();
    let mut erase = Vec::new();
    for &raw in body {
        if m.raw_srv_load(raw).is_none() {
            continue;
        }
        let (r, f) = field(m, raw, index, last)?;
        if fields.len() >= MAX_FIELDS
            || *record.get_or_insert(r) != r
            || fields.iter().any(|p| p.start < f.end && p.end > f.start)
            || uses[f.add as usize] != 1
            || uses[f.clamp as usize] != 1
            || pos(id(r.bias)?)? >= pos(f.limit)?
            || pos(f.limit)? >= pos(f.clamp)?
            || pos(f.clamp)? >= pos(f.add)?
            || pos(f.add)? >= pos(raw)?
        {
            return None;
        }
        if let Some((offset, _)) = f.offset {
            if uses[offset as usize] != 1
                || pos(id(r.base)?)? >= pos(offset)?
                || pos(offset)? >= pos(f.clamp)?
            {
                return None;
            }
            erase.push(offset);
        } else {
            if pos(id(r.base)?)? >= pos(f.clamp)? {
                return None;
            }
            erase.push(f.add);
        }
        if let Some(first) = fields.first() {
            if pos(first.clamp)? >= pos(f.clamp)? {
                return None;
            }
            erase.push(f.clamp);
        }
        if !caps.contains(&f.limit) {
            caps.push(f.limit);
        }
        fields.push(f);
    }
    let record = record?;
    packed_bias(m, record.bias)?;
    // Every removed instruction is pure and used only by the matched
    // chain. Require the entire base and bias fan-outs too. The shared
    // scalar takes over a strict subinterval of bias's old lifetime.
    if fields.len() < 4
        || !fields.iter().any(|f| f.offset.is_none())
        || uses[id(record.base)? as usize] as usize != fields.len()
        || uses[id(record.bias)? as usize] as usize != fields.len() + caps.len()
        || caps
            .iter()
            .any(|&i| uses[i as usize] as usize != fields.iter().filter(|f| f.limit == i).count())
    {
        return None;
    }
    erase.extend(caps);
    Some(Plan {
        head,
        record,
        fields,
        erase,
    })
}

impl Plan {
    fn apply(self, m: &mut Module) {
        let slot = self.fields[0].clamp;
        let shared = V::Inst(slot);
        m.insts[slot as usize].op = Op::Bin(Bin::Add, self.record.base, self.record.bias);
        for f in self.fields {
            if let Some((_, k)) = f.offset {
                m.insts[f.add as usize].op = Op::Bin(Bin::Add, shared, k);
            } else {
                let Op::Call(_, args) = &mut m.insts[f.raw as usize].op else {
                    unreachable!("verified raw read")
                };
                args[2] = shared;
            }
        }
        // Only the matched arithmetic dies. Do not run broad DCE or a
        // second optimizing pass over any unrelated expression.
        m.blocks[self.head].body.retain(|i| !self.erase.contains(i));
    }
}

fn optimize(m: &mut Module) -> (usize, usize, usize) {
    if m.pixel_stage
        || m.blocks.is_empty()
        || m.blocks.len() > 512
        || m.insts.len() > 131072
        || m.mds
            .iter()
            .any(|md| matches!(md, MdDef::Value(_, V::Inst(_))))
    {
        return (0, 0, 0);
    }
    let tree = m.dominator_tree();
    let mesh = tree
        .order
        .iter()
        .flat_map(|&b| &m.blocks[b].body)
        .filter(|&&i| {
            matches!(m.call_args(V::Inst(i), "dx.op.setMeshOutputCounts"),
            Some([code, _, _]) if lit(m, *code) == Some(168))
        });
    if mesh.count() != 1 {
        return (0, 0, 0);
    }
    let depth = m.loop_depths(&tree);
    let uses = m.instruction_uses();
    let mut stats = (0, 0, 0);
    for &head in &tree.order {
        if let Some((index, last)) = bounded_index(m, &tree, &depth, head)
            && let Some(p) = plan(m, head, index, last, &uses)
        {
            stats.0 += 1;
            stats.1 += p.fields.len();
            stats.2 += p.erase.len();
            p.apply(m);
        }
    }
    if stats.0 != 0 {
        m.drop_unused_functions();
    }
    stats
}
