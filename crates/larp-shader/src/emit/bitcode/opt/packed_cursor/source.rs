//! Prove the complete source of the repeated DWORD. As for ordinary
//! immutable SRV reuse, the application must obey D3D12's descriptor and
//! concurrent access rules. No load moves before its first demanded trip.
use super::*;

fn cell(m: &Module, ptr: V) -> Option<(V, u32)> {
    let Op::Gep(_, g @ V::Global(_), ix) = m.op_of(ptr)? else {
        return None;
    };
    let &[zero, index] = ix.as_slice() else {
        return None;
    };
    let TypeDef::Ptr(array, 3) = m.types[m.type_of(*g).0 as usize] else {
        return None;
    };
    let TypeDef::Array(n, elem) = m.types[array.0 as usize] else {
        return None;
    };
    let index = lit(m, index)?;
    (lit(m, zero)? == 0 && index < n && m.int_bits(elem) == Some(32)).then_some((*g, index))
}

// Reject writes through *any* view, not just the matching SRV handle.
// Shared-memory stores are confined to literal TGSM words and cannot
// alias an external resource. A transformed loop permits no such stores.
pub(super) fn immutable(m: &Module, tree: &Tree) -> bool {
    let effects = m.effects();
    let mut mesh = 0;
    if m.stores_to_buffers() {
        return false;
    }
    for &b in &tree.order {
        for &i in &m.blocks[b].body {
            match &m.insts[i as usize].op {
                Op::Store(p, _) if cell(m, *p).is_some() => continue,
                Op::Call(f, args) => {
                    let code = args.first().and_then(|&k| lit(m, k));
                    match (m.funcs[*f as usize].name.as_str(), code) {
                        ("dx.op.setMeshOutputCounts", Some(168)) => {
                            mesh += 1;
                            continue;
                        }
                        ("dx.op.barrier", Some(80))
                        | ("dx.op.emitIndices", Some(169))
                        | (
                            "dx.op.storeVertexOutput.f32" | "dx.op.storeVertexOutput.i32",
                            Some(171),
                        )
                        | (
                            "dx.op.storePrimitiveOutput.f32" | "dx.op.storePrimitiveOutput.i32",
                            Some(172),
                        ) => continue,
                        ("dx.op.annotateHandle", _) => {
                            let Some(&V::Const(c)) = args.get(2) else {
                                return false;
                            };
                            let Const::Aggregate(props) = &m.consts[c as usize].1 else {
                                return false;
                            };
                            if !props
                                .first()
                                .and_then(|&k| lit(m, V::Const(k)))
                                .is_some_and(|kind| kind & 0x1000 == 0)
                            {
                                return false;
                            }
                        }
                        _ => (),
                    }
                }
                _ => (),
            }
            if m.class(&effects, i) == Effect::Writes {
                return false;
            }
        }
    }
    mesh == 1
}

pub(super) fn loop_body(m: &Module, b: usize) -> bool {
    m.blocks[b]
        .body
        .iter()
        .all(|&i| match &m.insts[i as usize].op {
            Op::Bin(..) | Op::Cast(..) | Op::Select(..) | Op::Cmp(..) | Op::Extract(..) => true,
            Op::Call(f, _) => {
                let fun = &m.funcs[*f as usize];
                match (fun.name.as_str(), fun.attr) {
                    ("dx.op.rawBufferLoad.f32", Some(Attr::ReadOnly)) => {
                        m.raw_srv_load(i).is_some()
                    }
                    (
                        "dx.op.unary.f32" | "dx.op.binary.i32" | "dx.op.binary.f32"
                        | "dx.op.tertiary.f32" | "dx.op.tertiary.i32",
                        Some(Attr::ReadNone),
                    ) => true,
                    _ => false,
                }
            }
            _ => false,
        })
}

// Only a b0 DWORD or a row indexed by a b0 bootstrap. No assumption
// about the value of USER_ZERO, only that both reads use the same root.
fn root_word(m: &Module, v: V) -> Option<()> {
    let &Op::Extract(row, 0..=3) = m.op_of(v)? else {
        return None;
    };
    let &[op, h, index] = m.call_args(row, "dx.op.cbufferLoadLegacy.i32")? else {
        return None;
    };
    if lit(m, op)? != 59
        || !i32_value(m, v)
        || m.singleton_binding(h)? != (0, u64::from(USER_DATA_SPACE), 2)
    {
        return None;
    }
    if lit(m, index).is_some() {
        return Some(());
    }
    let x = match *m.op_of(index)? {
        Op::Bin(Bin::Add, a, b) if lit(m, a).is_some() => b,
        Op::Bin(Bin::Add, a, b) if lit(m, b).is_some() => a,
        Op::Extract(..) => index,
        _ => return None,
    };
    let &Op::Extract(source, 0..=3) = m.op_of(x)? else {
        return None;
    };
    let &[code, cbv, n] = m.call_args(source, "dx.op.cbufferLoadLegacy.i32")? else {
        return None;
    };
    (lit(m, code)? == 59 && cbv == h && lit(m, n).is_some()).then_some(())
}

fn available(m: &Module, tree: &Tree, pre: usize, v: V) -> Option<()> {
    let i = id(v)?;
    tree.order
        .iter()
        .any(|&b| m.blocks[b].body.contains(&i) && Module::dominates(&tree.idom, b, pre))
        .then_some(())
}

fn entry_scalar(m: &Module, scalar: V, block: usize) -> Option<()> {
    let &Op::Extract(raw, 0) = m.op_of(scalar)? else {
        return None;
    };
    let (f, args, _) = m.raw_srv_load(id(raw)?)?;
    let &[code, _, address, secondary, mask, alignment] = args else {
        return None;
    };
    (m.blocks[block].body.contains(&id(raw)?)
        && m.blocks[block].body.contains(&id(scalar)?)
        && m.funcs[f as usize].name == "dx.op.rawBufferLoad.f32"
        && m.funcs[f as usize].attr == Some(Attr::ReadOnly)
        && lit(m, code)? == 139
        && i32_value(m, address)
        && i32_value(m, secondary)
        && m.undef_value(secondary)
        && m.int_k(mask)? == (8, 1)
        && lit(m, alignment)? == 4)
        .then_some(())
}

// The record scalar has already been read. Before mesh prefix sharing
// it is the scalar raw extract in entry. If already shared, check the
// active flat-zero store, physical dword and synchronizing barrier too.
// Never move or duplicate this source.
fn base(m: &Module, tree: &Tree, pre: usize, v: V) -> Option<()> {
    if lit(m, v).is_some() {
        return Some(());
    }
    available(m, tree, pre, v)?;
    if root_word(m, v).is_some() {
        return Some(());
    }
    let &Op::Bin(Bin::Mul, tag, stride) = m.op_of(v)? else {
        return None;
    };
    let &Op::Bin(Bin::LShr, bits, shift) = m.op_of(tag)? else {
        return None;
    };
    let &Op::Cast(Cast::Bitcast, fp) = m.op_of(bits)? else {
        return None;
    };
    if lit(m, shift)? >= 32
        || !lit(m, stride)?.is_multiple_of(4)
        || !i32_value(m, bits)
        || m.types[m.type_of(fp).0 as usize] != TypeDef::Float
    {
        return None;
    }
    if matches!(m.op_of(fp), Some(Op::Extract(..))) {
        return entry_scalar(m, fp, 0);
    }
    let &Op::Cast(Cast::Bitcast, ld) = m.op_of(fp)? else {
        return None;
    };
    let &Op::Load(p) = m.op_of(ld)? else {
        return None;
    };
    let slot = cell(m, p)?;
    let Term::CondBr(leader, writer, join) = m.term(0)? else {
        return None;
    };
    let &Op::Cmp(pred::EQ, flat, zero) = m.op_of(leader)? else {
        return None;
    };
    let &[code] = m.call_args(flat, "dx.op.flattenedThreadIdInGroup.i32")? else {
        return None;
    };
    if lit(m, code)? != 96
        || lit(m, zero)? != 0
        || !i32_value(m, ld)
        || tree.preds[writer] != [0]
        || tree.preds[join].len() != 2
        || !matches!(m.term(writer), Some(Term::Br(b)) if b == join)
        || !m.blocks[join].body.contains(&id(ld)?)
        || !Module::dominates(&tree.idom, join, pre)
    {
        return None;
    }
    let barrier = V::Inst(*m.blocks[join].body.first()?);
    let &[code, mode] = m.call_args(barrier, "dx.op.barrier")? else {
        return None;
    };
    if lit(m, code)? != 80 || lit(m, mode)? != 9 {
        return None;
    }
    let mut initialized = false;
    for &b in &tree.order {
        for &i in &m.blocks[b].body {
            if let Op::Store(dst, value) = m.insts[i as usize].op
                && cell(m, dst)? == slot
            {
                if initialized || b != writer {
                    return None;
                }
                let &Op::Cast(Cast::Bitcast, scalar) = m.op_of(value)? else {
                    return None;
                };
                entry_scalar(m, scalar, writer)?;
                initialized = true;
            }
        }
    }
    initialized.then_some(())
}

pub(super) fn prefix(m: &Module, tree: &Tree, pre: usize, index: V, p: [V; 17]) -> Option<()> {
    let bin = |at: usize| match m.op_of(p[at])? {
        &Op::Bin(k, x, y) => Some((k, x, y)),
        _ => None,
    };
    let (Bin::And, i, low_mask) = bin(0)? else {
        return None;
    };
    let (Bin::Add, q, start) = bin(1)? else {
        return None;
    };
    let (Bin::Add, record, delta) = bin(2)? else {
        return None;
    };
    let (Bin::LShr, word, shift) = bin(3)? else {
        return None;
    };
    let (Bin::And, shifted, mask) = bin(4)? else {
        return None;
    };
    let (Bin::Sub, limit, bias) = bin(5)? else {
        return None;
    };
    let min = m.binary_i32_operands(m.op_of(p[6])?, 40)?;
    let (Bin::Add, bounded, post) = bin(7)? else {
        return None;
    };
    let (_, args, handle) = m.raw_srv_load(id(p[8])?)?;
    let &[code, view, at, secondary, width, align] = args else {
        return None;
    };
    let &[create, slot, sampler, nonuniform] = m.call_args(handle, "dx.op.createHandleFromHeap")?
    else {
        return None;
    };
    if !p[..8].iter().all(|&v| i32_value(m, v))
        || i != index
        || lit(m, low_mask)? != !3u32
        || q != p[0]
        || !lit(m, start)?.is_multiple_of(4)
        || delta != p[1]
        || lit(m, shift)? >= 32
        || shifted != p[3]
        || lit(m, mask)? != 12
        || lit(m, limit)? != 0x7fff_ffc0
        || bias != p[4]
        || min != (p[2], p[5])
        || bounded != p[6]
        || post != p[4]
        || lit(m, code)? != 139
        || at != p[7]
        || !m.undef_value(secondary)
        || !i32_value(m, secondary)
        || m.int_k(width)? != (8, 1)
        || lit(m, align)? != 4
        || lit(m, create)? != 218
        || m.int_k(sampler)? != (1, 0)
        || m.int_k(nonuniform)? != (1, 0)
        || !matches!(m.op_of(p[9]), Some(&Op::Extract(v, 0)) if v == p[8])
        || m.types[m.type_of(p[9]).0 as usize] != TypeDef::Float
        || !matches!(m.op_of(p[10]), Some(&Op::Cast(Cast::Bitcast, v)) if v == p[9])
    {
        return None;
    }
    base(m, tree, pre, record)?;
    root_word(m, word)?;
    root_word(m, slot)?;
    available(m, tree, pre, word)?;
    available(m, tree, pre, view)
}
