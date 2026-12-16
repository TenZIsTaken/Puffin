//! A PSO-specific prefix for the pixel stage's b0. The stage-local binder
//! keeps its ordinary layout. Only the shader's physical reads and declared
//! extent include the preceding geometry stage. No persistent shader cache.
use super::{Attr, Bin, Const, MdDef, Module, Op, V};
use crate::emit::{
    self, HostShader, USER_DATA_SPACE, USER_QUAD_MASK, USER_ZERO, UserData, shader::Shader,
};
use crate::{HwStage, RootType};
use std::cell::Cell;

#[cfg(test)]
#[path = "relocate_pixel_tests.rs"]
mod tests;

#[derive(Clone, Copy)]
enum Request {
    Pending(u32),
    Applied(u32),
    Verified(u32),
    Refused,
}

thread_local! {
    static REQUEST: Cell<Option<Request>> = const { Cell::new(None) };
}

fn width(words: &[UserData], offset: u32) -> Option<u32> {
    let last = words.last()?.index;
    if offset % 4 != 0
        || offset >= 64
        || last >= 64 - offset
        || words.windows(2).any(|p| p[0].index >= p[1].index)
        || words
            .iter()
            .any(|w| w.root == RootType::Other(USER_QUAD_MASK))
    {
        return None;
    }
    Some(last + 1 + offset)
}

/// Re-emit an ordinary pixel program at a whole-row offset in b0, space 0.
/// The caller must verify the selected, unreplaced base DXIL against a fresh
/// translation of source in this same translation mode. Never publish this
/// result as a standalone translation. Bind both stage-local images, in order,
/// including padding, under a single shared root binding.
pub fn relocate_pixel(source: &[u8], base: &HostShader, offset_words: u32) -> Option<Vec<u8>> {
    if base.stage != HwStage::Ps || offset_words == 0 {
        return None;
    }
    checked(source, base, offset_words, || emit::translate(source).ok())
}

/// Relocate a pixel shader after compacting its signature for a linked
/// mesh. Require the actual base to match link_pixel, not translate.
pub fn relocate_linked_pixel(
    source: &[u8],
    base: &HostShader,
    offset_words: u32,
) -> Option<Vec<u8>> {
    if base.stage != HwStage::Ps || offset_words == 0 {
        return None;
    }
    checked(source, base, offset_words, || {
        emit::link_pixel(source, false, false).ok()
    })
}

/// Prove every b0 access in the ordinary geometry stage addresses its own
/// segment. The caller must require the returned bytes to match the actual
/// MS or VS and supply exactly base.user_data_dwords() as the pixel offset.
pub fn verified_packet_prefix(source: &[u8], base: &HostShader) -> Option<Vec<u8>> {
    if !matches!(base.stage, HwStage::Ms | HwStage::Vs) {
        return None;
    }
    checked(source, base, 0, || emit::translate(source).ok())
}

/// Replay mandatory mesh linking under the access guard. Use the unlinked
/// inputs to reconstruct the same signature and compare against the final
/// linked mesh. A no-op link is not a successful verification.
pub fn verified_linked_prefix(
    source: &[u8],
    base: &HostShader,
    cached: &[u8],
    pixel: &[u8],
) -> Option<Vec<u8>> {
    if base.stage != HwStage::Ms || cached.is_empty() || pixel.is_empty() {
        return None;
    }
    checked(source, base, 0, || {
        emit::link_mesh(source, cached, pixel, false).ok()?
    })
}

fn checked(
    source: &[u8],
    base: &HostShader,
    offset_words: u32,
    compile: impl FnOnce() -> Option<HostShader>,
) -> Option<Vec<u8>> {
    if source.is_empty()
        || REQUEST.get().is_some()
        || !emit::promote_bindings_enabled()
        || emit::mesh_link::columns_active()
        || larp_core::host::on_macos()
        || larp_core::host::on_wine()
    {
        return None;
    }
    let expected = width(&base.user_data, offset_words)?;
    base.indexed_srv_inputs()?;
    crate::with_translation_setting(&REQUEST, Some(Request::Pending(offset_words)), || {
        let mut translated = compile()?;
        let actual = match REQUEST.get()? {
            Request::Applied(n) if offset_words != 0 => n,
            Request::Verified(n) if offset_words == 0 => n,
            _ => return None,
        };
        let dxil = std::mem::take(&mut translated.dxil);
        let mut original = base.clone();
        original.dxil.clear();
        let matches = if offset_words == 0 {
            base.dxil.is_empty() || dxil == base.dxil
        } else {
            dxil != base.dxil
        };
        (actual == expected && translated == original && !dxil.is_empty() && matches)
            .then_some(dxil)
    })
}

/// After packing and indexing, before Shader::finish fixes the placeholder
/// annotations and constructs resource metadata. Refuse pixel retries and a
/// lowering that lost promotions. Never alter the promotion budget.
pub(in crate::emit) fn apply(s: &mut Shader, words: &[UserData]) {
    let Some(request) = REQUEST.get() else { return };
    REQUEST.set(Some(Request::Refused));
    if emit::promote_bindings_enabled() {
        REQUEST.set(Some(attempt(request, s, words, emit::host_nvidia())));
    }
}

fn attempt(request: Request, s: &mut Shader, words: &[UserData], dynamic: bool) -> Request {
    // Mesh lowering may run twice to settle its counts or promotion budget.
    // No prefix pass changes IR. Check every completed geometry attempt and
    // compare the final width, metadata and bytecode against the selected base.
    let offset = match request {
        Request::Pending(n) => n,
        Request::Verified(_) if !s.pixel => 0,
        _ => return Request::Refused,
    };
    match move_rows(s, words, offset, dynamic) {
        Some(size) if offset == 0 => Request::Verified(size),
        Some(size) => Request::Applied(size),
        None => Request::Refused,
    }
}
struct Input {
    raw: u32,
    handle: Option<u32>,
    zero: Option<V>,
    count: u32,
}

// Resolve all b0, space 0 bindings before visiting reads. Indexing promoted
// SRVs can add a second b0 handle with its own USER_ZERO producer.
fn bindings(s: &Shader, uses: &[u32]) -> Option<Vec<Input>> {
    let m = &s.m;
    let mut result = Vec::new();
    for (id, ins) in m.insts.iter().enumerate() {
        let Op::Call(f, args) = &ins.op else { continue };
        let fun = &m.funcs[*f as usize];
        if fun.name != "dx.op.createHandleFromBinding" {
            continue;
        }
        let &[opcode, V::Const(bind), index, varying] = args.as_slice() else {
            return None;
        };
        let (ty, Const::Aggregate(fields)) = &m.consts[bind as usize] else {
            return None;
        };
        let &[lo, hi, space, class] = fields.as_slice() else {
            return None;
        };
        if *ty != s.t.bind {
            return None;
        }
        if m.int_value(V::Const(class))? != 2
            || m.int_value(V::Const(space))? != i64::from(USER_DATA_SPACE)
            || m.int_value(V::Const(lo))? != 0
        {
            continue;
        }
        if m.int_value(V::Const(hi))? != 0
            || m.int_value(opcode)? != 217
            || m.int_value(index)? != 0
            || m.int_value(varying)? != 0
            || ins.ty != s.t.handle
            || fun.attr != Some(Attr::ReadNone)
            || result.len() >= 2
            || uses[id] != 1
            || !m.blocks[s.entry].body.contains(&(id as u32))
        {
            return None;
        }
        result.push(Input {
            raw: id as u32,
            handle: None,
            zero: None,
            count: 0,
        });
    }
    (!result.is_empty()).then_some(result)
}

fn placeholder(m: &Module, props: u32) -> Option<bool> {
    let Const::Aggregate(fields) = &m.consts[props as usize].1 else {
        return None;
    };
    let &[kind, size] = fields.as_slice() else {
        return None;
    };
    Some(m.int_value(V::Const(kind))? == 13 && m.int_value(V::Const(size))? == -1)
}

enum Edit {
    Direct(u32, u32),
    Dynamic(u32, u32),
}

fn move_rows(s: &mut Shader, words: &[UserData], offset: u32, dynamic: bool) -> Option<u32> {
    let size = width(words, offset)?;
    if s.pixel != (offset != 0)
        || s.quad_mask
        || s.geometry.is_some()
        || s.mesh.is_some() != s.threads.is_some()
        || (s.pixel && s.mesh.is_some())
        || s.user_data != size - offset
    {
        return None;
    }
    let mut zeros = words
        .iter()
        .filter(|w| w.root == RootType::Other(USER_ZERO));
    let zero = zeros.next();
    if zero.is_some() != dynamic
        || zeros.next().is_some()
        || zero.is_some_and(|w| w.slot != 0 || w.dword != 0)
    {
        return None;
    }

    let m = &s.m;
    let mut uses = m.instruction_uses();
    for md in &m.mds {
        if let MdDef::Value(_, V::Inst(id)) = md {
            uses[*id as usize] += 1;
        }
    }
    let mut inputs = bindings(s, &uses)?;
    let mut seen = 0u64;
    let mut edits = Vec::new();
    let body = &m.blocks[s.entry].body;
    for (pos, &id) in body.iter().enumerate() {
        let ins = &m.insts[id as usize];
        let Op::Call(f, args) = &ins.op else { continue };
        let &[opcode, V::Inst(src), arg] = args.as_slice() else {
            continue;
        };
        let fun = &m.funcs[*f as usize];
        if let Some(h) = inputs.iter_mut().find(|h| h.raw == src) {
            let V::Const(props) = arg else { return None };
            if h.handle.replace(id).is_some()
                || ins.ty != s.t.handle
                || fun.name != "dx.op.annotateHandle"
                || fun.attr != Some(Attr::ReadNone)
                || m.int_value(opcode)? != 216
                || m.type_of(arg) != s.t.props
                || !placeholder(m, props)?
            {
                return None;
            }
            continue;
        }
        let Some(h) = inputs.iter_mut().find(|h| h.handle == Some(src)) else {
            continue;
        };
        if fun.name != "dx.op.cbufferLoadLegacy.i32"
            || fun.attr != Some(Attr::ReadOnly)
            || m.int_value(opcode)? != 59
            || ins.ty != s.t.cbuf_ret
            || uses[id as usize] != 1
        {
            return None;
        }
        let extract = *body.get(pos + 1)?;
        let field = &m.insts[extract as usize];
        let Op::Extract(V::Inst(load), lane @ 0..=3) = field.op else {
            return None;
        };
        if field.ty != s.t.i32 || id != load || m.type_of(arg) != s.t.i32 {
            return None;
        }
        let (base, add) = match arg {
            V::Const(_) => (arg, None),
            V::Inst(i) => {
                let Op::Bin(Bin::Add, k, z) = m.insts[i as usize].op else {
                    return None;
                };
                if uses[i as usize] != 1 || h.zero != Some(z) {
                    return None;
                }
                (k, Some(i))
            }
            _ => return None,
        };
        let row = u32::try_from(m.int_value(base)?).ok()?;
        let index = row.checked_mul(4)?.checked_add(lane)?;
        let ordinal = words.binary_search_by_key(&index, |w| w.index).ok()?;
        if zero.is_some_and(|z| z.index == index) {
            if add.is_some() || h.zero.replace(V::Inst(extract)).is_some() {
                return None;
            }
        } else if add.is_some() != dynamic {
            return None;
        }
        h.count += 1;
        seen |= 1u64 << ordinal;
        let target = row + offset / 4;
        edits.push(match add {
            None => Edit::Direct(id, target),
            Some(i) => Edit::Dynamic(i, target),
        });
    }
    if seen.count_ones() as usize != words.len() {
        return None;
    }
    for h in inputs {
        if h.count == 0 || h.count != uses[h.handle? as usize] || h.zero.is_some() != dynamic {
            return None;
        }
    }
    // No mutation, including constant interning, for the geometry stage.
    if offset == 0 {
        return Some(size);
    }
    // Each edit targets one single-use address instruction or a direct row
    // operand. Never rewrite a shared constant globally or add an SSA value.
    for edit in edits {
        match edit {
            Edit::Direct(id, row) => {
                let k = s.m.i32(row);
                let Op::Call(_, args) = &mut s.m.insts[id as usize].op else {
                    unreachable!()
                };
                args[2] = k;
            }
            Edit::Dynamic(id, row) => {
                let k = s.m.i32(row);
                let Op::Bin(Bin::Add, literal, _) = &mut s.m.insts[id as usize].op else {
                    unreachable!()
                };
                *literal = k;
            }
        }
    }
    s.user_data = size;
    Some(size)
}
