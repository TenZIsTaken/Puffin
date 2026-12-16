//! Reject `undef` in the repeated path inputs. Walk only the acyclic
//! arithmetic used here. The leaves are constants and enabled components
//! of existing reads, not resource status or unused fields. This is an
//! SSA check under the original shader's valid binding and read contract.
//! No attempt is made to re-evaluate FP operations or assume finite data.

use super::super::Cast;
use super::{Attr, Bin, Module, Op, V, id, pred};

pub(super) fn inputs(m: &Module, roots: [V; 4]) -> Option<()> {
    let mut seen = vec![0u8; m.insts.len()];
    let mut room = 1024;
    for v in roots {
        visit(m, v, &mut seen, &mut room, 64)?;
    }
    Some(())
}

fn visit(m: &Module, v: V, seen: &mut [u8], room: &mut u32, depth: u32) -> Option<()> {
    if m.int_k(v).is_some() || m.f32_value(v).is_some() {
        return Some(());
    }
    let i = id(v)? as usize;
    match seen[i] {
        0 => seen[i] = 1,
        2 => return Some(()),
        _ => return None,
    }
    *room = room.checked_sub(1)?;
    let next = depth.checked_sub(1)?;
    let mut edge = |v| visit(m, v, seen, room, next);
    match m.op_of(v)? {
        &Op::Extract(raw, lane @ 0..=3) => {
            let (func, args, _) = m.raw_srv_load(id(raw)?)?;
            let &[op, _, at, unused, mask, alignment] = args else {
                return None;
            };
            let (8, bits @ (1 | 3 | 7 | 15)) = m.int_k(mask)? else {
                return None;
            };
            if m.funcs[func as usize].name != "dx.op.rawBufferLoad.f32"
                || m.funcs[func as usize].attr != Some(Attr::ReadOnly)
                || m.int_k(op)? != (32, 139)
                || m.undef_value(at)
                || !m.undef_value(unused)
                || bits & (1 << lane) == 0
                || m.int_k(alignment)? != (32, 4)
            {
                return None;
            }
        }
        Op::Phi(incoming) if (1..=4).contains(&incoming.len()) => {
            for &(value, _) in incoming {
                edge(value)?;
            }
        }
        &Op::Cast(Cast::Bitcast | Cast::SiToFp, a) => edge(a)?,
        &Op::Bin(Bin::LShr, a, bits) if m.int_k(bits) == Some((32, 16)) => edge(a)?,
        &Op::Cmp(pred::OLT | pred::OGT | pred::EQ, a, b)
        | &Op::Bin(
            Bin::Add | Bin::Sub | Bin::Mul | Bin::ExactAdd | Bin::ExactMul | Bin::And | Bin::Or,
            a,
            b,
        ) => {
            edge(a)?;
            edge(b)?;
        }
        Op::Call(f, args) => {
            let func = &m.funcs[*f as usize];
            let (&op, data) = args.split_first()?;
            if func.attr != Some(Attr::ReadNone) {
                return None;
            }
            match (func.name.as_str(), m.int_k(op)?, data) {
                ("dx.op.unary.f32", (32, 7 | 29), [_])
                | ("dx.op.legacyF16ToF32", (32, 131), [_])
                | ("dx.op.binary.f32", (32, 35), [_, _])
                | ("dx.op.tertiary.f32", (32, 46), [_, _, _]) => (),
                ("dx.op.tertiary.i32", (32, code), &[width, offset, _])
                    if matches!(
                        (code, m.int_k(width)?, m.int_k(offset)?),
                        (51, (32, 16), (32, 0 | 16)) | (52, (32, 1), (32, 2))
                    ) =>
                {
                    ()
                }
                _ => return None,
            }
            for &x in data {
                edge(x)?;
            }
        }
        _ => return None,
    }
    seen[i] = 2;
    Some(())
}
