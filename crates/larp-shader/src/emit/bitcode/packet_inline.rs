//! One b0 root-constant image for an ordinary, unlinked MS and PS.
//! Work on the exact selected programs after optimization. A dynamic row
//! stays one dynamic read of the same type, at the same point, with the
//! original stage's own USER_ZERO dependency. Only the base row and field
//! numbers change. The host still resolves both original local images.
use super::packet_static::{handle, literal};
use super::{Attr, Bin, MdDef, Op, V};
use crate::emit::{
    self, HostShader, USER_INDEXED_SRV, USER_PROMOTED_SRV_SHIFTS, USER_ZERO, UserData,
    shader::Shader,
};
use crate::{HwStage, RootType};
use std::cell::RefCell;

#[cfg(test)]
#[path = "packet_inline_tests.rs"]
mod tests;

mod mesh_batch;
pub use mesh_batch::{batch_mesh_stage, batch_mesh_stage_with_capacity};

#[cfg(all(test, windows, feature = "host"))]
#[path = "opt/packet_relative_emission_tests.rs"]
pub(super) mod fixture;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Image {
    size: u32,    // unrounded original dwords
    zero: u32,    // the single fixed bootstrap
    dynamic: u64, // fields consumed from dynamically addressed tuples
}

impl Image {
    fn valid(self) -> bool {
        (1..=64).contains(&self.size)
            && self.zero < self.size
            && self.dynamic != 0
            && self.dynamic & (1u64 << self.zero) == 0
            && self.dynamic.leading_zeros() >= 64 - self.size
    }

    fn covers(self, words: &[UserData]) -> bool {
        self.valid()
            && words.len() == self.size as usize
            && words.iter().enumerate().all(|(n, w)| {
                w.index == n as u32
                    && if w.index == self.zero {
                        w.root == RootType::Other(USER_ZERO) && w.slot == 0 && w.dword == 0
                    } else {
                        matches!(
                            w.root,
                            RootType::Constants
                                | RootType::Table
                                | RootType::Other(USER_PROMOTED_SRV_SHIFTS | USER_INDEXED_SRV)
                        )
                    }
            })
    }
}

/// Proven final b0 consumers tied to a source and its exact ordinary DXIL.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InlineUsage {
    stage: HwStage,
    image: Image,
    source: [u8; 32],
    selected: [u8; 32],
}

/// Deterministic, disjoint copies from the fully resolved local MS and PS
/// dwords. A plan is valid only with both of its packed shader siblings.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InlinePlan {
    inputs: [InlineUsage; 2],
    moves: [Vec<(u8, u8)>; 2],
    width: u32,
    // None preserves ordinary absolute rows and both original zeroes.
    // Some, even with two zeroes, forbids introducing any address add.
    relative: Option<[u8; 2]>,
}

impl InlinePlan {
    /// DWORDs in the single b0 inline root parameter, including tail padding.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// The two ordinary local widths, MS first, each rounded to four DWORDs.
    pub fn widths(&self) -> [u32; 2] {
        self.inputs
            .each_ref()
            .map(|u| u.image.size.next_multiple_of(4))
    }

    /// (Local source DWORD, packed destination DWORD) for MS (0) or PS (1).
    /// Begin with a zeroed joint image. Run these copies after all original
    /// patches, including physical SRV indices and packed shifts. Both
    /// distinct USER_ZERO words are copied. Apply any [Self::bias] after
    /// this copy. Unassigned padding stays zero.
    pub fn moves(&self, stage: usize) -> &[(u8, u8)] {
        &self.moves[stage]
    }

    /// If present, overwrite this packed DWORD with the given row index
    /// after copying the original zero word. This applies to this stage's
    /// relative sibling only. Never change the ordinary local binder.
    pub fn bias(&self, stage: usize) -> Option<(u8, u8)> {
        let value = self.relative?[stage];
        if value == 0 {
            return None;
        }
        let zero = self.inputs[stage].image.zero;
        let &(_, dst) = self.moves[stage]
            .iter()
            .find(|&&(src, _)| u32::from(src) == zero)?;
        Some((dst, value))
    }
}

/// First fit in descending group size. Each stage's dynamic fields from
/// one old row form an indivisible group. Its fixed bootstrap is a separate
/// load and can occupy any free lane. Ties use stage, then ascending row,
/// with that stage's bootstrap last. No value-based aliasing across stages.
pub fn pack_inline(mesh: &InlineUsage, pixel: &InlineUsage) -> Option<InlinePlan> {
    if mesh.stage != HwStage::Ms || pixel.stage != HwStage::Ps {
        return None;
    }
    let mut groups = Vec::new();
    let mut original = 0;
    for (stage, image) in [mesh.image, pixel.image].into_iter().enumerate() {
        if !image.valid() {
            return None;
        }
        original += image.size.next_multiple_of(4);
        for row in 0..image.size.div_ceil(4) {
            let mask = image.dynamic & (15u64 << (row * 4));
            if mask != 0 {
                groups.push((stage, mask));
            }
        }
        groups.push((stage, 1u64 << image.zero));
    }
    if original > 64 {
        return None;
    }
    groups.sort_by_key(|&(_, mask)| std::cmp::Reverse(mask.count_ones()));
    let mut used = [0u8; 16];
    let mut moves = [Vec::new(), Vec::new()];
    let mut width = 0;
    for (stage, mut mask) in groups {
        let n = mask.count_ones() as u8;
        let row = used.iter().position(|&k| k + n <= 4)?;
        width = width.max((row as u32 + 1) * 4);
        while mask != 0 {
            moves[stage].push((mask.trailing_zeros() as u8, row as u8 * 4 + used[row]));
            used[row] += 1;
            mask &= mask - 1;
        }
    }
    for m in &mut moves {
        m.sort_unstable();
    }
    (width <= original).then(|| InlinePlan {
        inputs: [mesh.clone(), pixel.clone()],
        moves,
        width,
        relative: None,
    })
}

/// Preserve the ordinary instruction sequence, including a folded row-zero
/// address. The only code edits are literal addresses, lane numbers and the
/// b0 extent. Each bootstrap now contains that stage's first addressed row.
/// Bind both siblings and their exact [InlinePlan::bias] patches together.
pub fn pack_inline_relative(mesh: &InlineUsage, pixel: &InlineUsage) -> Option<InlinePlan> {
    let mut plan = pack_inline(mesh, pixel)?;
    let mut anchors = [None; 2];
    for (stage, anchor) in anchors.iter_mut().enumerate() {
        let first = plan.inputs[stage].image.dynamic & 15;
        if first != 0 {
            let &(_, dst) = plan.moves[stage]
                .iter()
                .find(|&&(src, _)| u32::from(src) == first.trailing_zeros())?;
            *anchor = Some(dst / 4);
        }
    }
    // Permute complete packed rows, preserving every lane. A stage with
    // no dynamic old row 0 needs no anchor. If each anchor row contains a
    // different dynamic group of the opposite stage, neither order can
    // avoid a negative delta. Decline that layout.
    for order in [anchors, [anchors[1], anchors[0]]] {
        let mut rows = [u8::MAX; 16];
        let mut next = 0;
        for old in order.into_iter().flatten().chain(0..(plan.width / 4) as u8) {
            if rows[old as usize] == u8::MAX {
                rows[old as usize] = next;
                next += 1;
            }
        }
        let bias = anchors.map(|v| v.map_or(0, |old| rows[old as usize]));
        if (0..2).any(|stage| {
            let zero = plan.inputs[stage].image.zero;
            plan.moves[stage].iter().any(|&(src, dst)| {
                u32::from(src) != zero && rows[usize::from(dst / 4)] < bias[stage]
            })
        }) {
            continue;
        }
        for copies in &mut plan.moves {
            for (_, dst) in copies {
                *dst = 4 * rows[usize::from(*dst / 4)] + *dst % 4;
            }
        }
        plan.relative = Some(bias);
        return Some(plan);
    }
    None
}

/// Call under this stage's actual translation mode. Supply only ordinary
/// unlinked MS and PS binaries, with no replacement, quad or table sibling.
pub fn inspect_inline(source: &[u8], base: &HostShader, selected: &[u8]) -> Option<InlineUsage> {
    let (image, _) = translate(source, base, selected, None, None)?;
    Some(InlineUsage {
        stage: base.stage,
        image,
        source: *blake3::hash(source).as_bytes(),
        selected: *blake3::hash(selected).as_bytes(),
    })
}

/// Return a private sibling for this specific joint inline layout only.
/// The ordinary translation, its metadata and cache identity stay intact.
pub fn packed_inline_stage(
    source: &[u8],
    base: &HostShader,
    selected: &[u8],
    plan: &InlinePlan,
) -> Option<Vec<u8>> {
    let stage = match base.stage {
        HwStage::Ms => 0,
        HwStage::Ps => 1,
        _ => return None,
    };
    let input = &plan.inputs[stage];
    if input.stage != base.stage
        || blake3::hash(source).as_bytes() != &input.source
        || blake3::hash(selected).as_bytes() != &input.selected
    {
        return None;
    }
    let target = Target {
        image: input.image,
        moves: plan.moves[stage].clone(),
        width: plan.width,
        relative: plan.relative.map(|rows| rows[stage]),
    };
    let (image, bytes) = translate(source, base, selected, Some(target), None)?;
    (image == input.image && !bytes.is_empty()).then_some(bytes)
}

struct Target {
    image: Image,
    moves: Vec<(u8, u8)>,
    width: u32,
    relative: Option<u8>,
}

struct Request {
    stage: HwStage,
    capacity: Option<u32>,
    selected: [u8; 32],
    target: Option<Target>,
    result: Option<(Image, Vec<u8>)>,
    refused: bool,
}

thread_local! {
    static REQUEST: RefCell<Option<Request>> = const { RefCell::new(None) };
}

pub(in crate::emit) fn active() -> bool {
    REQUEST.with_borrow(Option::is_some)
}

fn translate(
    source: &[u8],
    base: &HostShader,
    selected: &[u8],
    target: Option<Target>,
    capacity: Option<u32>,
) -> Option<(Image, Vec<u8>)> {
    if active()
        || source.is_empty()
        || selected.is_empty()
        || (!base.dxil.is_empty() && base.dxil != selected)
        || !matches!(base.stage, HwStage::Ms | HwStage::Ps)
        || !emit::host_nvidia()
        || !emit::promote_bindings_enabled()
        || emit::mesh_link::columns_active()
        || larp_core::host::on_macos()
        || larp_core::host::on_wine()
    {
        return None;
    }
    base.indexed_srv_inputs()?;
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            REQUEST.set(None);
        }
    }
    let _reset = Reset;
    REQUEST.set(Some(Request {
        stage: base.stage,
        capacity,
        selected: *blake3::hash(selected).as_bytes(),
        target,
        result: None,
        refused: false,
    }));
    let mut original = emit::translate(source).ok()?;
    let request = REQUEST.take()?;
    if request.refused || original.dxil != selected {
        return None;
    }
    let (image, bytes) = request.result?;
    if base.dxil.is_empty() {
        original.dxil.clear();
    }
    (image.covers(&base.user_data) && &original == base).then_some((image, bytes))
}

/// Mesh lowering may produce several attempts. Only operate on an exact
/// match, require all matches to agree, and require that same binary to be
/// returned by the normal translator. No edited bytes enter its decisions.
pub(in crate::emit) fn observe(mut s: Shader, original: &[u8]) {
    REQUEST.with_borrow_mut(|slot| {
        let Some(request) = slot else { return };
        if request.refused || blake3::hash(original).as_bytes() != &request.selected {
            return;
        }
        let result = trace(&s, request.stage).and_then(|proof| {
            let image = proof.image;
            let bytes = if let Some(capacity) = request.capacity {
                if request.stage != HwStage::Ms || request.target.is_some() {
                    return None;
                }
                let width = mesh_batch::expand(&mut s, &proof, capacity)?;
                s.finish_resources(width * 4)
            } else if let Some(target) = &request.target {
                rewrite(&mut s, request.stage, &proof, target)?;
                s.finish_resources(target.width * 4)
            } else {
                Vec::new()
            };
            Some((image, bytes))
        });
        request.refused =
            result.is_none() || (request.result.is_some() && request.result != result);
        request.result = result;
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Address {
    Fixed,
    Zero,
    Add(u32),
}

struct Read {
    id: u32,
    row: u32,
    address: Address,
    fields: Vec<(u32, u32)>, // instruction, original absolute DWORD
}

struct Trace {
    cb: u32,
    image: Image,
    reads: Vec<Read>,
}

fn trace(s: &Shader, stage: HwStage) -> Option<Trace> {
    trace_at(s, stage, 0)
}

// The bootstrap location is always absolute. Only its extracted scalar
// contributes a bias to subsequent dynamic address calculations.
fn trace_at(s: &Shader, stage: HwStage, bias: u32) -> Option<Trace> {
    let m = &s.m;
    if !(1..=64).contains(&s.user_data)
        || bias >= s.user_data.div_ceil(4)
        || s.quad_mask
        || s.geometry.is_some()
        || s.entry != 0
        || m.insts.len() > 131072
        || match stage {
            HwStage::Ms => s.mesh.is_none() || s.pixel || s.threads.is_none(),
            HwStage::Ps => !s.pixel || s.mesh.is_some() || s.threads.is_some(),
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
    let mut boot = None;
    let mut zero = None;
    let mut reads = Vec::new();
    for (pos, &id) in body.iter().enumerate() {
        let inst = &m.insts[id as usize];
        if let Op::Extract(V::Inst(src), _) = inst.op
            && Some(src) == boot
            && zero.replace(id).is_some()
        {
            return None;
        }
        let Op::Call(f, args) = &inst.op else {
            continue;
        };
        let &[opcode, h, at] = args.as_slice() else {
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
            || m.type_of(at) != s.t.i32
            || reads.len() >= 17
        {
            return None;
        }
        let (row, address) = if let Some(row) = literal(m, at) {
            if boot.replace(id).is_some() || uses[id as usize] != 1 {
                return None;
            }
            (row, Address::Fixed)
        } else if at == V::Inst(zero?) {
            (bias, Address::Zero)
        } else {
            let V::Inst(add) = at else { return None };
            let Op::Bin(Bin::Add, base, V::Inst(z)) = m.insts[add as usize].op else {
                return None;
            };
            if z != zero? || uses[add as usize] != 1 || !body[..pos].contains(&add) {
                return None;
            }
            (literal(m, base)?.checked_add(bias)?, Address::Add(add))
        };
        if row >= s.user_data.div_ceil(4) {
            return None;
        }
        reads.push(Read {
            id,
            row,
            address,
            fields: Vec::new(),
        });
    }
    if reads.len() < 2
        || reads.len() != uses[cb as usize] as usize
        || reads.len() != uses[zero? as usize] as usize + 1
    {
        return None;
    }
    let mut dynamic = 0;
    let mut fixed = None;
    // Some extracts are sunk into later blocks. Every live consumer must
    // be accounted for, including any phi, branch or metadata reference.
    for block in &m.blocks {
        for &id in &block.body {
            let inst = &m.insts[id as usize];
            let Op::Extract(V::Inst(src), lane) = inst.op else {
                continue;
            };
            let Some(read) = reads.iter_mut().find(|r| r.id == src) else {
                continue;
            };
            if inst.ty != s.t.i32 || lane >= 4 {
                return None;
            }
            let word = read.row * 4 + lane;
            if word >= s.user_data {
                return None;
            }
            if matches!(read.address, Address::Fixed) {
                if id != zero? || fixed.replace(word).is_some() {
                    return None;
                }
            } else {
                dynamic |= 1u64 << word;
            }
            read.fields.push((id, word));
        }
    }
    let image = Image {
        size: s.user_data,
        zero: fixed?,
        dynamic,
    };
    if !image.valid()
        || reads
            .iter()
            .any(|r| r.fields.is_empty() || r.fields.len() != uses[r.id as usize] as usize)
    {
        return None;
    }
    Some(Trace { cb, image, reads })
}

fn rewrite(s: &mut Shader, stage: HwStage, proof: &Trace, target: &Target) -> Option<()> {
    if target.image != proof.image
        || !(4..=64).contains(&target.width)
        || !target.width.is_multiple_of(4)
    {
        return None;
    }
    let mut map = [None; 64];
    let mut wanted = proof.image.dynamic | (1u64 << proof.image.zero);
    let mut assigned = 0u64;
    for &(src, dst) in &target.moves {
        if src >= 64
            || u32::from(dst) >= target.width
            || wanted & (1u64 << src) == 0
            || assigned & (1u64 << dst) != 0
        {
            return None;
        }
        map[src as usize] = Some(u32::from(dst));
        wanted &= !(1u64 << src);
        assigned |= 1u64 << dst;
    }
    if wanted != 0 {
        return None;
    }
    let zero = map[proof.image.zero as usize]?;
    let expected = Image {
        size: target.width,
        zero,
        dynamic: assigned & !(1u64 << zero),
    };
    let before = s.m.insts.len();
    let bias = u32::from(target.relative.unwrap_or(0));
    if target.relative.is_some() {
        let first = proof.image.dynamic & 15;
        if (first == 0 && bias != 0)
            || target
                .moves
                .iter()
                .any(|&(src, dst)| first & (1u64 << src) != 0 && u32::from(dst / 4) != bias)
        {
            return None;
        }
    }
    for read in &proof.reads {
        let row = map[read.fields.first()?.1 as usize]? / 4;
        for &(id, src) in &read.fields {
            let dst = map[src as usize]?;
            if dst / 4 != row {
                return None;
            }
            s.m.insts[id as usize].op = Op::Extract(V::Inst(read.id), dst % 4);
        }
        let relative = if matches!(read.address, Address::Fixed) {
            row
        } else {
            row.checked_sub(bias)?
        };
        let at = s.m.i32(relative);
        let operand = match read.address {
            Address::Fixed => at,
            Address::Zero if relative == 0 => continue,
            Address::Zero if target.relative.is_some() => return None,
            Address::Zero => {
                // add(0, zero) was folded on the old first row. Restore a
                // private dynamic address immediately before that same load.
                let Op::Call(_, args) = &s.m.insts[read.id as usize].op else {
                    return None;
                };
                let z = args[2];
                let value = s.m.bin(s.entry, Bin::Add, at, z);
                let body = &mut s.m.blocks[s.entry].body;
                let pos = body.iter().position(|&id| id == read.id)?;
                body[pos..].rotate_right(1);
                value
            }
            Address::Add(id) => {
                let Op::Bin(Bin::Add, base, _) = &mut s.m.insts[id as usize].op else {
                    return None;
                };
                *base = at;
                continue;
            }
        };
        let Op::Call(_, args) = &mut s.m.insts[read.id as usize].op else {
            return None;
        };
        args[2] = operand;
    }
    // Change just this b0 annotation. Other CBVs can have identical
    // aggregate constants interned at the same original byte size.
    let fields = [s.m.i32(13), s.m.i32(target.width * 4)];
    let props = s.m.aggregate(s.t.props, &fields);
    let Op::Call(_, args) = &mut s.m.insts[proof.cb as usize].op else {
        return None;
    };
    args[2] = props;
    s.user_data = target.width;
    let check = trace_at(s, stage, bias)?;
    if check.image != expected || check.reads.len() != proof.reads.len() {
        return None;
    }
    if target.relative.is_some() {
        if before != s.m.insts.len() {
            return None;
        }
        for (old, new) in proof.reads.iter().zip(&check.reads) {
            if old.id != new.id
                || old.address != new.address
                || old.fields.len() != new.fields.len()
                || old
                    .fields
                    .iter()
                    .zip(&new.fields)
                    .any(|(&(id, src), &(ex, dst))| id != ex || map[src as usize] != Some(dst))
            {
                return None;
            }
        }
    }
    Some(())
}
