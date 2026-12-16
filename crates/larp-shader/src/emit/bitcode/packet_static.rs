//! Fixed-row sibling for one shared, immutable b0 *root CBV* only. Never
//! bind this program to inline root constants. The driver workaround in
//! shader::USER_ZERO remains mandatory for all ordinary translations.
//!
//! After all optimization, prove every use of the one USER_ZERO scalar is
//! a local b0 address. Replace each such address in place and remove only
//! the private additions, fixed bootstrap read and its scalar extract.
//! No motion, optimization rerun, resource changes or new SSA values.
use super::{Attr, Bin, Const, MdDef, Module, Op, V};
use crate::emit::{self, HostShader, USER_DATA_SPACE, USER_ZERO, UserData, shader::Shader};
use crate::{HwStage, RootType};
use std::cell::Cell;

#[cfg(test)]
#[path = "packet_static_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug)]
struct Proof {
    size: u32,
    zero: u32,
    read: u64,
}

impl Proof {
    fn covers(self, words: &[UserData], offset: u32) -> bool {
        if self.size > 64 || !offset.is_multiple_of(4) || offset >= self.size {
            return false;
        }
        let mut occupied = 0u64;
        let mut zero = None;
        for w in words {
            if w.index >= self.size - offset || occupied & (1u64 << (offset + w.index)) != 0 {
                return false;
            }
            occupied |= 1u64 << (offset + w.index);
            if w.root == RootType::Other(USER_ZERO)
                && (w.slot != 0 || w.dword != 0 || zero.replace(offset + w.index).is_some())
            {
                return false;
            }
        }
        self.read != 0
            && zero == Some(self.zero)
            && self.read & !occupied == 0
            && occupied & (1u64 << (self.size - 1)) != 0
    }
}

#[derive(Clone, Copy)]
struct Request {
    stage: HwStage,
    offset: u32,
    proof: Option<Proof>,
    rejected: bool,
}

thread_local! {
    static REQUEST: Cell<Option<Request>> = const { Cell::new(None) };
}

/// For an independently verified ordinary unlinked mesh + pixel pair.
/// Call under the same translation mode used to verify both ordinary
/// binaries. Use offset_words = 0 for MS, MS.user_data_dwords() for PS.
/// This returns a shader valid only in that joint root-CBV PSO. Both
/// stage images retain their exact locations and actual zero words.
pub fn fixed_packet_stage(source: &[u8], base: &HostShader, offset_words: u32) -> Option<Vec<u8>> {
    if !emit::host_nvidia()
        || REQUEST.get().is_some()
        || !offset_words.is_multiple_of(4)
        || offset_words >= 64
        || !matches!(base.stage, HwStage::Ms | HwStage::Ps)
        || (offset_words == 0) != (base.stage == HwStage::Ms)
    {
        return None;
    }
    let request = Request {
        stage: base.stage,
        offset: offset_words,
        proof: None,
        rejected: false,
    };
    crate::with_translation_setting(&REQUEST, Some(request), || {
        // Both entry points verify the ordinary stage-local binding map,
        // including any indexed suffix, before and after retranslation.
        // The host separately compares *ordinary* bytes with the selected
        // PSO. The fixed prefix necessarily differs from ordinary bytes.
        let bytes = if base.stage == HwStage::Ms {
            let mut metadata = base.clone();
            metadata.dxil.clear();
            emit::verified_packet_prefix(source, &metadata)?
        } else {
            emit::relocate_pixel(source, base, offset_words)?
        };
        let result = REQUEST.get()?;
        (!result.rejected && result.proof?.covers(&base.user_data, offset_words)).then_some(bytes)
    })
}

#[cfg(all(test, windows, feature = "host"))]
pub(in crate::emit) fn fixed_fixture(
    stage: HwStage,
    offset: u32,
    words: &[UserData],
    generate: impl FnOnce() -> Vec<u8>,
) -> Option<Vec<u8>> {
    assert!(REQUEST.get().is_none());
    let request = Request {
        stage,
        offset,
        proof: None,
        rejected: false,
    };
    crate::with_translation_setting(&REQUEST, Some(request), || {
        let bytes = generate();
        let result = REQUEST.get()?;
        (!result.rejected && result.proof?.covers(words, offset)).then_some(bytes)
    })
}

/// Shader::finish, after all optimizer passes and before resource metadata.
pub(in crate::emit) fn apply(s: &mut Shader) {
    let Some(mut req) = REQUEST.get() else { return };
    if req.rejected {
        return;
    }
    // The geometry path can make several complete attempts when it
    // settles counts or shrinks promotions. Prove each one's local shape.
    // Its selected final attempt must additionally match the host layout.
    let trial = if req.proof.is_some() && req.stage != HwStage::Ms {
        None
    } else {
        simplify(s, req.stage, req.offset)
    };
    req.rejected = trial.is_none();
    req.proof = trial;
    REQUEST.set(Some(req));
}

pub(super) fn literal(m: &Module, v: V) -> Option<u32> {
    u32::try_from(m.int_value(v)?).ok()
}

pub(super) fn handle(s: &Shader, uses: &[u32]) -> Option<u32> {
    let m = &s.m;
    let mut raw = None;
    let mut cb = None;
    for (b, block) in m.blocks.iter().enumerate() {
        for &id in &block.body {
            let inst = &m.insts[id as usize];
            let Op::Call(f, args) = &inst.op else {
                continue;
            };
            let fun = &m.funcs[*f as usize];
            if fun.name == "dx.op.createHandleFromBinding" {
                let &[opcode, V::Const(k), index, uniform] = args.as_slice() else {
                    return None;
                };
                let (ty, Const::Aggregate(fields)) = &m.consts[k as usize] else {
                    return None;
                };
                let &[lo, hi, space, class] = fields.as_slice() else {
                    return None;
                };
                if *ty != s.t.bind {
                    return None;
                }
                if literal(m, V::Const(class))? != 2
                    || literal(m, V::Const(space))? != USER_DATA_SPACE
                    || literal(m, V::Const(lo))? != 0
                {
                    continue;
                }
                if b != s.entry
                    || literal(m, V::Const(hi))? != 0
                    || literal(m, opcode)? != 217
                    || literal(m, index)? != 0
                    || literal(m, uniform)? != 0
                    || inst.ty != s.t.handle
                    || fun.attr != Some(Attr::ReadNone)
                    || uses[id as usize] != 1
                    || raw.replace(V::Inst(id)).is_some()
                {
                    return None;
                }
            } else if fun.name == "dx.op.annotateHandle"
                && let &[opcode, source, V::Const(k)] = args.as_slice()
                && Some(source) == raw
            {
                let (ty, Const::Aggregate(fields)) = &m.consts[k as usize] else {
                    return None;
                };
                let &[kind, size] = fields.as_slice() else {
                    return None;
                };
                if b != s.entry
                    || *ty != s.t.props
                    || literal(m, opcode)? != 216
                    || literal(m, V::Const(kind))? != 13
                    || literal(m, V::Const(size))? != s.user_data.next_multiple_of(4) * 4
                    || inst.ty != s.t.handle
                    || fun.attr != Some(Attr::ReadNone)
                    || cb.replace(id).is_some()
                {
                    return None;
                }
            }
        }
    }
    cb
}

fn simplify(s: &mut Shader, stage: HwStage, offset: u32) -> Option<Proof> {
    let m = &s.m;
    if s.user_data > 64
        || !offset.is_multiple_of(4)
        || offset >= s.user_data
        || s.quad_mask
        || s.geometry.is_some()
        || s.entry != 0
        || m.insts.len() > 131072
        || match stage {
            HwStage::Ms => offset != 0 || s.mesh.is_none() || s.pixel || s.threads.is_none(),
            HwStage::Ps => offset == 0 || !s.pixel || s.mesh.is_some() || s.threads.is_some(),
            _ => true,
        }
    {
        return None;
    }
    let mut uses = m.instruction_uses();
    for md in &m.mds {
        if let MdDef::Value(_, V::Inst(id)) = md {
            uses[*id as usize] += 1;
        }
    }
    let cb = handle(s, &uses)?;
    let body = &m.blocks[s.entry].body;
    let mut edits = Vec::new();
    let mut drop_ids = Vec::new();
    let mut bootstrap = None;
    let mut zero = None;
    let mut proof = Proof {
        size: s.user_data,
        zero: 0,
        read: 0,
    };
    for &id in body {
        let inst = &m.insts[id as usize];
        if let Op::Extract(V::Inst(src), lane) = inst.op
            && Some(src) == bootstrap
        {
            if inst.ty != s.t.i32 || lane >= 4 || zero.replace(id).is_some() {
                return None;
            }
            proof.zero += lane;
            if proof.zero >= s.user_data {
                return None;
            }
            drop_ids.push(id);
        }
        let Op::Call(f, args) = &inst.op else {
            continue;
        };
        let &[opcode, h, row] = args.as_slice() else {
            continue;
        };
        if h != V::Inst(cb) {
            continue;
        }
        let fun = &m.funcs[*f as usize];
        if fun.name != "dx.op.cbufferLoadLegacy.i32"
            || fun.attr != Some(Attr::ReadOnly)
            || literal(m, opcode)? != 59
            || inst.ty != s.t.cbuf_ret
            || m.type_of(row) != s.t.i32
        {
            return None;
        }
        if let Some(r) = literal(m, row) {
            if bootstrap.replace(id).is_some()
                || uses[id as usize] != 1
                || !(offset / 4..s.user_data.div_ceil(4)).contains(&r)
            {
                return None;
            }
            proof.zero = r * 4;
            drop_ids.push(id);
            continue;
        }
        let V::Inst(arg) = row else { return None };
        let r = if arg == zero? {
            0
        } else {
            let Op::Bin(Bin::Add, base, V::Inst(z)) = m.insts[arg as usize].op else {
                return None;
            };
            if z != zero? || uses[arg as usize] != 1 || !body.contains(&arg) {
                return None;
            }
            drop_ids.push(arg);
            literal(m, base)?
        };
        if !(offset / 4..s.user_data.div_ceil(4)).contains(&r) || edits.len() >= 16 {
            return None;
        }
        edits.push((id, r, 0u32));
    }
    if edits.is_empty()
        || edits.len() + 1 != uses[cb as usize] as usize
        || uses[zero? as usize] as usize != edits.len()
    {
        return None;
    }
    // All remaining consumers of every row must be ordinary i32 fields.
    // Require even a rematerialized, non-entry use to be in its own image.
    for block in &m.blocks {
        for &id in &block.body {
            let ins = &m.insts[id as usize];
            let Op::Extract(V::Inst(src), lane) = ins.op else {
                continue;
            };
            let Some((_, r, count)) = edits.iter_mut().find(|e| e.0 == src) else {
                continue;
            };
            if lane >= 4 || ins.ty != s.t.i32 {
                return None;
            }
            let index = *r * 4 + lane;
            if index >= s.user_data || index == proof.zero {
                return None;
            }
            proof.read |= 1u64 << index;
            *count += 1;
        }
    }
    if edits
        .iter()
        .any(|&(id, _, n)| n == 0 || n != uses[id as usize])
    {
        return None;
    }
    for (id, r, _) in edits {
        let k = s.m.i32(r);
        let Op::Call(_, args) = &mut s.m.insts[id as usize].op else {
            unreachable!()
        };
        args[2] = k;
    }
    s.m.blocks[s.entry].body.retain(|id| !drop_ids.contains(id));
    Some(proof)
}
