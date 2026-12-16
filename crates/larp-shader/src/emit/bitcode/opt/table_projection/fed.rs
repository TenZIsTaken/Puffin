//! Pixel-only projection of promoted constant-offset SRVs. The binder
//! still resolves each original resource. Only a completed proof for the
//! entire selected subset permits this program on a particular draw.
use super::{
    Attr, Bin, FxHashMap, FxHashSet, Module, Op, ROOT_CBV_SPACE, Shader, USER_DATA_SPACE, Uses, V,
    binding, literal,
};
use crate::emit::{self, HostShader, PROMOTED_SRV_BASE, USER_PROMOTED_SRV_SHIFTS, USER_ZERO};
use crate::{HwStage, RootType};
use std::cell::RefCell;
mod biased;

struct Request {
    regs: Vec<(u8, u32)>,
    heap: u32,
    suffix: u32,
    zero: u32,
    shifts: u32,
    accepted: Option<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Aligned,
    Biased,
    Pages,
}

thread_local! {
    static REQUEST: RefCell<Option<(Request, Form)>> = const { RefCell::new(None) };
}

struct Reset;
impl Drop for Reset {
    fn drop(&mut self) {
        REQUEST.set(None);
    }
}

#[cfg(all(test, windows, feature = "host"))]
pub(in crate::emit) fn test_finish(
    s: Shader,
    regs: &[(u8, u32)],
    heap: u32,
    suffix: u32,
    zero: u32,
    shifts: u32,
) -> Option<Vec<u8>> {
    test_variant(s, regs, heap, suffix, zero, shifts, Form::Aligned)
}

#[cfg(all(test, windows, feature = "host"))]
pub(in crate::emit) fn test_finish_biased(
    s: Shader,
    regs: &[(u8, u32)],
    heap: u32,
    suffix: u32,
    zero: u32,
    shifts: u32,
) -> Option<Vec<u8>> {
    test_variant(s, regs, heap, suffix, zero, shifts, Form::Biased)
}

#[cfg(all(test, windows, feature = "host"))]
pub(in crate::emit) fn test_finish_pages(
    s: Shader,
    regs: &[(u8, u32)],
    heap: u32,
    suffix: u32,
    zero: u32,
    shifts: u32,
) -> Option<Vec<u8>> {
    test_variant(s, regs, heap, suffix, zero, shifts, Form::Pages)
}

#[cfg(all(test, windows, feature = "host"))]
fn test_variant(
    s: Shader,
    regs: &[(u8, u32)],
    heap: u32,
    suffix: u32,
    zero: u32,
    shifts: u32,
    form: Form,
) -> Option<Vec<u8>> {
    assert!(REQUEST.with_borrow(Option::is_none));
    REQUEST.set(Some((
        Request {
            regs: regs.to_vec(),
            heap,
            suffix,
            zero,
            shifts,
            accepted: None,
        },
        form,
    )));
    let _reset = Reset;
    let result = s.finish();
    (REQUEST.take()?.0.accepted == Some(true)).then_some(result)
}

/// Re-emit the selected shifted PS. The caller must match the unmodified
/// pixel program to the actual PSO under the exact stage translation mode.
/// Following both padded blocks, supply one aligned byte offset per selected
/// register in this order. The old packed shift retains its ordinary bias.
pub fn project_fed_pixel(
    source: &[u8],
    base: &HostShader,
    prefix: u32,
    linked: bool,
    registers: &[u8],
    heap: u32,
) -> Option<Vec<u8>> {
    projected(source, base, prefix, linked, registers, heap, Form::Aligned)
}

/// The same proof as project_fed_pixel. The suffix words must include
/// their original two-bit shifts in bytes. Other packed fields stay live.
pub fn project_biased_pixel(
    source: &[u8],
    base: &HostShader,
    prefix: u32,
    linked: bool,
    registers: &[u8],
    heap: u32,
) -> Option<Vec<u8>> {
    projected(source, base, prefix, linked, registers, heap, Form::Biased)
}

/// Keep the original raw SRVs. Each selected root names a proven base
/// in its own buffer. Its suffix word includes the ordinary bias in bytes.
pub fn project_page_pixel(
    source: &[u8],
    base: &HostShader,
    prefix: u32,
    linked: bool,
    registers: &[u8],
    heap: u32,
) -> Option<Vec<u8>> {
    projected(source, base, prefix, linked, registers, heap, Form::Pages)
}

fn projected(
    source: &[u8],
    base: &HostShader,
    prefix: u32,
    linked: bool,
    registers: &[u8],
    heap: u32,
    form: Form,
) -> Option<Vec<u8>> {
    let suffix = prefix.checked_add(base.user_data_dwords())?;
    let word = |code| {
        let mut words = base
            .user_data
            .iter()
            .filter(|w| w.root == RootType::Other(code));
        let w = words.next()?;
        (words.next().is_none() && w.slot == 0 && w.dword == 0).then_some(w.index + prefix)
    };
    if !emit::host_nvidia()
        || base.stage != HwStage::Ps
        || prefix == 0
        || prefix % 4 != 0
        || registers.is_empty()
        || registers.len() > 16
        || suffix > 64 - registers.len() as u32
        || registers.windows(2).any(|p| p[0] >= p[1])
        || heap == 0
        || heap != emit::heap_view_slot()
        || (emit::view_heap_limit() != 0 && heap >= emit::view_heap_limit())
        || REQUEST.with_borrow(Option::is_some)
    {
        return None;
    }
    let regs = registers
        .iter()
        .map(|&r| {
            let mut slots = base.promoted_srvs.iter().filter(|v| v.0 == r);
            let bound = slots.next()?.3;
            (slots.next().is_none()
                && r.checked_sub(PROMOTED_SRV_BASE)? < 16
                && (16..=65536).contains(&bound))
            .then_some((r, bound))
        })
        .collect::<Option<_>>()?;
    let request = Request {
        regs,
        heap,
        suffix,
        zero: word(USER_ZERO)?,
        shifts: word(USER_PROMOTED_SRV_SHIFTS)?,
        accepted: None,
    };
    REQUEST.set(Some((request, form)));
    let _reset = Reset;
    let dxil = if linked {
        emit::relocate_linked_pixel(source, base, prefix)
    } else {
        emit::relocate_pixel(source, base, prefix)
    }?;
    (REQUEST.take()?.0.accepted == Some(true)).then_some(dxil)
}

pub(in crate::emit) fn apply(s: &mut Shader) -> bool {
    REQUEST.with_borrow_mut(|request| {
        let Some((r, form)) = request else {
            return false;
        };
        if r.accepted.replace(false).is_some() {
            return false;
        }
        let Some(plan) = inspect(s, r) else {
            return false;
        };
        if *form != Form::Aligned {
            if !biased::rewrite(s, r, plan, *form == Form::Pages) {
                return false;
            }
        } else {
            rewrite(s, r, plan);
        }
        r.accepted = Some(true);
        true
    })
}

struct Plan {
    cb: u32,
    zero: u32,
    remove: FxHashSet<u32>,
    sites: FxHashMap<u32, usize>,
}

// Resolve the two existing address fields in the compacted, optimized IR.
// Reject a second producer, a literal for an ordinary row, or a wrong lane.
fn field(s: &Shader, cb: u32, index: u32, zero: Option<V>) -> Option<u32> {
    let m = &s.m;
    let mut found = None;
    for &id in m.blocks.iter().flat_map(|b| &b.body) {
        let Op::Extract(src, lane) = m.insts[id as usize].op else {
            continue;
        };
        if lane != index % 4 {
            continue;
        }
        let Some(&[op, h, row]) = m.call_args(src, "dx.op.cbufferLoadLegacy.i32") else {
            continue;
        };
        if h != V::Inst(cb) || literal(m, op)? != 59 {
            continue;
        }
        let valid = match zero {
            None => literal(m, row) == Some(index / 4),
            Some(z) if index < 4 && row == z => true,
            Some(z) => matches!(m.op_of(row), Some(&Op::Bin(Bin::Add,k,v))
                if v==z && literal(m,k)==Some(index/4)),
        };
        if valid {
            // A scalar extraction can sink into a material branch. Its
            // source row and the bootstrap must still dominate that branch.
            let V::Inst(load) = src else { return None };
            let entry = &m.blocks[s.entry].body;
            if !entry.contains(&load)
                || (zero.is_none() && !entry.contains(&id))
                || found.replace(id).is_some()
            {
                return None;
            }
        }
    }
    found
}

// The ordinary binder places (byte bias / 4) in two bits per static SRV.
// Verify that the actual address is exactly that bias + an in-bounds,
// aligned literal. No general indexing, wrapping arithmetic or widened tails.
fn within(m: &Module, at: V, packed: V, reg: u8, size: u32, mask: V) -> Option<()> {
    let (8, bits) = m.int_k(mask)? else {
        return None;
    };
    let n = match bits {
        1 => 4,
        3 => 8,
        7 => 12,
        15 => 16,
        _ => return None,
    };
    let (offset, shift) = match m.op_of(at)? {
        &Op::Bin(Bin::Add, k, v) if literal(m, k).is_some() => (literal(m, k)?, v),
        &Op::Bin(Bin::Add, v, k) => (literal(m, k)?, v),
        _ => (0, at),
    };
    if offset % 4 != 0 || offset.checked_add(n)? > size {
        return None;
    }
    let k = u32::from(reg.checked_sub(PROMOTED_SRV_BASE)?);
    let (&op, a, b) = match m.op_of(shift)? {
        Op::Bin(op, a, b) => (op, *a, *b),
        _ => return None,
    };
    let valid = match k {
        0 => {
            op == Bin::Shl
                && literal(m, b)? == 2
                && matches!(m.op_of(a),
            Some(&Op::Bin(Bin::And,x,y)) if x==packed && literal(m,y)==Some(3))
        }
        1 => op == Bin::And && literal(m, b)? == 12 && a == packed,
        2..=15 => {
            op == Bin::And
                && literal(m, b)? == 12
                && matches!(m.op_of(a),
            Some(&Op::Bin(Bin::LShr,x,y)) if x==packed && literal(m,y)==Some(2*k-2))
        }
        _ => false,
    };
    valid.then_some(())
}
fn inspect(s: &Shader, r: &Request) -> Option<Plan> {
    if !s.pixel
        || s.entry != 0
        || s.mesh.is_some()
        || s.quad_mask
        || s.geometry.is_some()
        || s.user_data.next_multiple_of(4) != r.suffix
        || r.zero >= r.suffix
        || r.shifts >= r.suffix
        || r.shifts == r.zero
    {
        return None;
    }
    let m = &s.m;
    let tree = m.dominator_tree();
    let uses = Uses::gather(m, &tree)?;
    let cb = binding(s, &tree, &uses, (0, USER_DATA_SPACE, 2), (13, r.suffix * 4))?;
    let zero = field(s, cb, r.zero, None)?;
    let packed = V::Inst(field(s, cb, r.shifts, Some(V::Inst(zero)))?);
    let mut plan = Plan {
        cb,
        zero,
        remove: FxHashSet::default(),
        sites: FxHashMap::default(),
    };
    for (index, &(reg, size)) in r.regs.iter().enumerate() {
        if s.root_srvs.iter().filter(|v| v.0 == reg).count() != 1 {
            return None;
        }
        let handle = super::binding_in(
            s,
            &tree,
            &uses,
            (u32::from(reg), ROOT_CBV_SPACE, 0),
            (11, 0),
            None,
        )?;
        let &[_, V::Inst(raw), _] = m.call_args(V::Inst(handle), "dx.op.annotateHandle")? else {
            return None;
        };
        if !plan.remove.insert(raw) || !plan.remove.insert(handle) {
            return None;
        }
        let mut count = 0;
        for &b in &tree.order {
            let mut ready = b != s.entry;
            for &id in &m.blocks[b].body {
                ready |= id == zero;
                let Some(&[op, h, at, elem, mask, align]) =
                    m.call_args(V::Inst(id), "dx.op.rawBufferLoad.f32")
                else {
                    continue;
                };
                if h != V::Inst(handle) {
                    continue;
                }
                if !ready
                    || literal(m, op)? != 139
                    || literal(m, align)? != 4
                    || m.type_of(at) != s.t.i32
                    || !matches!(elem,V::Const(x) if s.m.consts[x as usize]==(s.t.i32,super::Const::Undef))
                    || plan.sites.insert(id, index).is_some()
                {
                    return None;
                }
                within(m, at, packed, reg, size, mask)?;
                count += 1;
            }
        }
        if count == 0 || count != uses.counts[handle as usize] {
            return None;
        }
    }
    Some(plan)
}

fn update_metadata(s: &mut Shader, r: &Request, cb: u32) {
    s.root_srvs
        .retain(|v| !r.regs.iter().any(|&(reg, _)| v.0 == reg));
    // Only static declarations require this flag. As in indexed_srvs,
    // a dynamically indexed ByteAddressBuffer still has raw annotation.
    if s.root_srvs.is_empty()
        && s.root_uavs.is_empty()
        && !s.table_srvs.iter().any(|v| v.1 == 11)
        && !s.table_uavs.iter().any(|v| v.1 == 11)
    {
        s.flags &= !emit::shader::flags::RAW_BUFFERS;
    }
    extend_user_data(s, r, cb);
}

fn extend_user_data(s: &mut Shader, r: &Request, cb: u32) {
    s.user_data = r.suffix + r.regs.len() as u32;
    let fields = [s.m.i32(13), s.m.i32(s.user_data.next_multiple_of(4) * 4)];
    let props = s.m.aggregate(s.t.props, &fields);
    let Op::Call(_, args) = &mut s.m.insts[cb as usize].op else {
        unreachable!()
    };
    args[2] = props;
}

fn rewrite(s: &mut Shader, r: &Request, plan: Plan) {
    let Plan {
        cb,
        zero,
        remove,
        sites,
    } = plan;
    update_metadata(s, r, cb);
    let mut offsets = Vec::new();
    let mut heap = None;
    for b in 0..s.m.blocks.len() {
        let body = std::mem::take(&mut s.m.blocks[b].body);
        s.m.blocks[b].body.reserve(body.len());
        for id in body {
            if remove.contains(&id) {
                continue;
            }
            if let Some(&index) = sites.get(&id) {
                let Op::Call(_, args) = &s.m.insts[id as usize].op else {
                    unreachable!()
                };
                let address = s.m.bin(b, Bin::Add, args[2], offsets[index]);
                let Op::Call(_, args) = &mut s.m.insts[id as usize].op else {
                    unreachable!()
                };
                args[1] = heap.expect("all loads follow the verified zero");
                args[2] = address;
            }
            s.m.blocks[b].body.push(id);
            if id == zero {
                let slot = s.m.i32(r.heap);
                heap = Some(s.heap_handle(b, slot, false, false, (11, 0)));
                let mut row = None;
                for i in 0..r.regs.len() as u32 {
                    if i % 4 == 0 {
                        let k = s.m.i32((r.suffix + i) / 4);
                        let at = s.m.bin(b, Bin::Add, k, V::Inst(zero));
                        row = Some(s.op(
                            b,
                            "cbufferLoadLegacy.i32",
                            Attr::ReadOnly,
                            s.t.cbuf_ret,
                            59,
                            &[V::Inst(cb), at],
                        ));
                    }
                    offsets.push(s.m.extract(b, row.unwrap(), i % 4));
                }
            }
        }
    }
}
