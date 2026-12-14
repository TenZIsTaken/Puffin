// Adapted from mathiash98/vodka-macos f1fa732 (GPL-3.0).
//! Adapted from larp-macos c97f36cc (GPL-3.0-or-later).
//! Mesh output linking: after [`crate::emit::mesh_link`] drops outputs from
//! a mesh program's signatures, or columns from an output, the stores that
//! name them are renumbered to the outputs' new places and columns, and the
//! stores to what was dropped are left out. The same for the inputs and
//! columns it drops from the paired pixel program's signature: the reads of
//! those that stay are renumbered. And which columns of a clip distance
//! output a mesh program writes anything into that can clip.

use super::{Cast, Module, Op, V};

type Why = &'static str;

/// Where a signature element is after linking: its new place in its
/// signature, and for each of its columns the new column, or none where the
/// column is left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Kept {
    pub id: u32,
    pub columns: [Option<u8>; 4],
}

impl Kept {
    /// An element that keeps its first `width` columns where they are.
    pub fn first(id: u32, width: u8) -> Self {
        Self::of(id, (1u8 << width.min(4)) - 1)
    }

    /// An element that keeps the columns of `mask`, moved together to the
    /// element's start in their order.
    pub fn of(id: u32, mask: u8) -> Self {
        let mut columns = [None; 4];
        let mut next = 0;
        for (column, new) in columns.iter_mut().enumerate() {
            if mask >> column & 1 != 0 {
                *new = Some(next);
                next += 1;
            }
        }
        Self { id, columns }
    }

    /// How many columns it keeps.
    pub fn width(&self) -> u8 {
        self.columns.iter().flatten().count() as u8
    }

    /// The bits of `mask`, one a column, where its columns are now.
    pub fn moved(&self, mask: u8) -> u8 {
        (0..4)
            .filter(|&c| mask >> c & 1 != 0)
            .filter_map(|c| self.columns[c])
            .fold(0, |m, new| m | 1 << new)
    }
}

impl Module {
    /// Renumbers the mesh output stores after outputs, or columns of them,
    /// were dropped from the signatures (`vertices`/`prims`: old id -> where
    /// it is now, or `None` if dropped) and removes the stores to what was
    /// dropped. Nothing changes on an error.
    pub fn link_signature_ops(
        &mut self,
        vertices: &[Option<Kept>],
        prims: &[Option<Kept>],
    ) -> Result<(), Why> {
        // First decide, without changing anything: (instruction, new id and column, or removal).
        let mut plan = Vec::new();
        for (id, inst) in self.insts.iter().enumerate() {
            let Op::Call(f, args) = &inst.op else {
                continue;
            };
            let name = &self.funcs[*f as usize].name;
            let name = name.strip_prefix("dx.op.").unwrap_or(name);
            let map = if name.starts_with("storeVertexOutput") {
                vertices
            } else if name.starts_with("storePrimitiveOutput") {
                prims
            } else {
                continue;
            };
            let old = args
                .get(1)
                .and_then(|&v| self.int_value(v))
                .ok_or("mesh output id is not a constant")?;
            let column = args
                .get(3)
                .and_then(|&v| self.int_value(v))
                .ok_or("mesh output column is not a constant")?;
            let entry = usize::try_from(old)
                .ok()
                .and_then(|old| map.get(old))
                .ok_or("mesh output id outside its signature")?;
            let now = entry.and_then(|kept| {
                let new = usize::try_from(column)
                    .ok()
                    .and_then(|c| kept.columns.get(c).copied().flatten())?;
                Some((kept.id, new, i64::from(new) != column))
            });
            plan.push((id, now));
        }
        // Then apply it.
        let mut removed = vec![false; self.insts.len()];
        for (id, now) in plan {
            match now {
                Some((new, column, moved)) => {
                    let new = self.i32(new);
                    let column = moved.then(|| self.i8(column));
                    if let Op::Call(_, args) = &mut self.insts[id].op {
                        args[1] = new;
                        if let Some(column) = column {
                            args[3] = column;
                        }
                    }
                }
                None => removed[id] = true,
            }
        }
        for block in &mut self.blocks {
            block.body.retain(|&id| !removed[id as usize]);
        }
        Ok(())
    }

    /// How many columns of mesh vertex output `id` are at work as clip
    /// distances: one past the last column a store gives anything but a
    /// value that clips nothing ([`Module::never_under_zero`]), and 0 where
    /// every store to the output is such a value. The columns from there on
    /// can be left out of the output: a distance that is never under zero
    /// clips no triangle.
    pub fn clip_columns_at_work(&self, id: u32) -> Result<u8, Why> {
        let mut columns = 0u8;
        for inst in &self.insts {
            let Op::Call(f, args) = &inst.op else {
                continue;
            };
            let name = &self.funcs[*f as usize].name;
            if !name
                .strip_prefix("dx.op.")
                .unwrap_or(name)
                .starts_with("storeVertexOutput")
            {
                continue;
            }
            let to = args
                .get(1)
                .and_then(|&v| self.int_value(v))
                .ok_or("mesh output id is not a constant")?;
            if to != i64::from(id) {
                continue;
            }
            let column = args
                .get(3)
                .and_then(|&v| self.int_value(v))
                .ok_or("mesh output column is not a constant")?;
            let column = u8::try_from(column)
                .ok()
                .filter(|c| *c < 4)
                .ok_or("mesh output column outside its element")?;
            let idle = args
                .get(4)
                .is_some_and(|&v| self.never_under_zero(v, &mut Vec::new()));
            if !idle {
                columns = columns.max(column + 1);
            }
        }
        Ok(columns)
    }

    /// Whether `v`, an f32 or the bits of one, is zero or more whichever way
    /// the program ran: a constant of zero or more (a NaN is not one), or a
    /// join of such values, through bitcasts. As the stores stand when a
    /// program is linked, before anything is folded, a constant the console
    /// program wrote on each of its paths is a join of that constant.
    /// `seen` holds the joins on the way: one met again adds no other value.
    fn never_under_zero(&self, v: V, seen: &mut Vec<u32>) -> bool {
        match v {
            V::Const(_) => self.float_k(v).is_some_and(|k| k >= 0.0),
            V::Inst(i) => match &self.insts[i as usize].op {
                Op::Cast(Cast::Bitcast, inner) => self.never_under_zero(*inner, seen),
                Op::Phi(incoming) => {
                    if seen.contains(&i) {
                        return true;
                    }
                    seen.push(i);
                    !incoming.is_empty()
                        && incoming
                            .iter()
                            .all(|&(value, _)| self.never_under_zero(value, seen))
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// Renumbers a pixel program's reads of its inputs after inputs, or
    /// columns of them, were dropped from its signature (`inputs`: old id ->
    /// where it is now, or `None` if dropped). A read of a dropped input or
    /// column is an error, and nothing changes on an error.
    pub fn link_input_ops(&mut self, inputs: &[Option<Kept>]) -> Result<(), Why> {
        // The operations that name an input by its place in the signature, and a column of it.
        const READS: [&str; 5] = [
            "loadInput",
            "evalSnapped",
            "evalSampleIndex",
            "evalCentroid",
            "attributeAtVertex",
        ];
        let mut plan = Vec::new();
        for (id, inst) in self.insts.iter().enumerate() {
            let Op::Call(f, args) = &inst.op else {
                continue;
            };
            let name = &self.funcs[*f as usize].name;
            let name = name.strip_prefix("dx.op.").unwrap_or(name);
            if !READS.iter().any(|read| name.starts_with(read)) {
                continue;
            }
            let old = args
                .get(1)
                .and_then(|&v| self.int_value(v))
                .ok_or("an input id is not a constant")?;
            let column = args
                .get(3)
                .and_then(|&v| self.int_value(v))
                .ok_or("an input column is not a constant")?;
            let entry = usize::try_from(old)
                .ok()
                .and_then(|old| inputs.get(old))
                .ok_or("an input id outside its signature")?;
            let kept = entry.ok_or("a read of an input left out as unread")?;
            let new = usize::try_from(column)
                .ok()
                .and_then(|c| kept.columns.get(c).copied().flatten())
                .ok_or("a read of an input column left out as unread")?;
            plan.push((id, kept.id, new, i64::from(new) != column));
        }
        for (id, new, column, moved) in plan {
            let new = self.i32(new);
            let column = moved.then(|| self.i8(column));
            if let Op::Call(_, args) = &mut self.insts[id].op {
                args[1] = new;
                if let Some(column) = column {
                    args[3] = column;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A module of one block with a call of `name` for each of `calls` (signature element,
    /// column), as the stores of mesh outputs and the reads of inputs name them: the opcode,
    /// the element, the row, the column, and one operand more.
    fn calling(name: &str, calls: &[(u32, u8)]) -> (Module, usize) {
        let mut m = Module::default();
        let (void, i32t, i8t) = (m.void(), m.int(32), m.int(8));
        let ty = m.func_ty(void, vec![i32t, i32t, i32t, i8t, i32t]);
        let f = m.function(name, ty, None, false);
        let block = m.new_block();
        for &(element, column) in calls {
            let args = vec![m.i32(171), m.i32(element), m.i32(0), m.i8(column), m.i32(7)];
            m.call(block, f, args);
        }
        (m, block)
    }

    /// The calls left in `block`: (signature element, column).
    fn calls(m: &Module, block: usize) -> Vec<(i64, i64)> {
        let of = |&id: &u32| match &m.insts[id as usize].op {
            Op::Call(_, args) => Some((m.int_value(args[1])?, m.int_value(args[3])?)),
            _ => None,
        };
        m.blocks[block].body.iter().filter_map(of).collect()
    }

    #[test]
    fn kept_columns_move_together_in_their_order() {
        let kept = Kept::of(5, 0b1011);
        assert_eq!(kept.columns, [Some(0), Some(1), None, Some(2)]);
        assert_eq!(
            (kept.width(), kept.moved(0b1001), kept.moved(0b0100)),
            (3, 0b101, 0)
        );
        assert_eq!(Kept::first(2, 1).columns, [Some(0), None, None, None]);
        assert_eq!(Kept::first(2, 4), Kept::of(2, 0b1111));
        assert_eq!(Kept::first(0, 0).width(), 0);
    }

    /// Stores follow their outputs to new places and their columns to new columns; a store to
    /// an output or to a column that was left out goes.
    #[test]
    fn stores_follow_their_outputs_and_columns() {
        let all = [
            (0, 0),
            (0, 1),
            (0, 2),
            (0, 3),
            (1, 0),
            (1, 1),
            (2, 0),
            (2, 3),
        ];
        let (mut m, block) = calling("dx.op.storeVertexOutput.f32", &all);
        m.link_signature_ops(
            &[Some(Kept::of(0, 0b1011)), None, Some(Kept::first(1, 1))],
            &[],
        )
        .unwrap();
        assert_eq!(calls(&m, block), [(0, 0), (0, 1), (0, 2), (1, 0)]);
        // A primitive's stores take the primitives' map, and an unknown output changes nothing.
        let (mut m, block) = calling("dx.op.storePrimitiveOutput.f32", &[(0, 1), (1, 0)]);
        m.link_signature_ops(
            &[None, None],
            &[Some(Kept::first(0, 2)), Some(Kept::first(1, 1))],
        )
        .unwrap();
        assert_eq!(calls(&m, block), [(0, 1), (1, 0)]);
        assert!(
            m.link_signature_ops(&[], &[Some(Kept::first(0, 2))])
                .is_err()
        );
        assert_eq!(calls(&m, block), [(0, 1), (1, 0)]);
    }

    /// Reads follow their inputs likewise; a read of an input or a column that was left out is
    /// an error and changes nothing.
    #[test]
    fn reads_follow_their_inputs_and_columns() {
        let (mut m, block) = calling("dx.op.loadInput.f32", &[(0, 0), (0, 3), (2, 2)]);
        m.link_input_ops(&[Some(Kept::of(0, 0b1011)), None, Some(Kept::first(1, 4))])
            .unwrap();
        assert_eq!(calls(&m, block), [(0, 0), (0, 2), (1, 2)]);
        let (mut m, block) = calling("dx.op.evalCentroid.f32", &[(0, 0), (0, 2)]);
        assert_eq!(
            m.link_input_ops(&[Some(Kept::of(0, 0b1011))]),
            Err("a read of an input column left out as unread")
        );
        assert_eq!(
            m.link_input_ops(&[None]),
            Err("a read of an input left out as unread")
        );
        assert_eq!(calls(&m, block), [(0, 0), (0, 2)]);
    }

    /// A clip distance column is at work unless every store to it is a constant of zero or
    /// more, also where that constant comes through a join and a cast of its bits.
    #[test]
    fn clip_columns_at_work_end_at_the_last_store_that_can_clip() {
        let mut m = Module::default();
        let (void, f32t, i32t, i8t) = (m.void(), m.float(), m.int(32), m.int(8));
        let ty = m.func_ty(void, vec![i32t, i32t, i32t, i8t, f32t, i32t]);
        let store = m.function("dx.op.storeVertexOutput.f32", ty, None, false);
        let (a, b, block) = (m.new_block(), m.new_block(), m.new_block());
        let joined = |m: &mut Module, on_a: V, on_b: V| {
            let bits = m.phi(block, i32t);
            m.set_phi(bits, vec![(on_a, a), (on_b, b)]);
            m.cast(block, Cast::Bitcast, bits, f32t)
        };
        let (zero, one) = (m.i32(0), m.i32(1.0f32.to_bits()));
        let computed = m.bin(b, super::super::Bin::Mul, one, one);
        let values = [
            joined(&mut m, zero, computed),
            joined(&mut m, zero, one),
            m.f32(0.0f32.to_bits()),
            m.f32((-0.0f32).to_bits()),
        ];
        for (column, value) in values.into_iter().enumerate() {
            let args = vec![
                m.i32(171),
                m.i32(3),
                m.i32(0),
                m.i8(column as u8),
                value,
                m.i32(0),
            ];
            m.call(block, store, args);
        }
        assert_eq!(m.clip_columns_at_work(3), Ok(1));
        assert_eq!(m.clip_columns_at_work(2), Ok(0));
        let under = m.f32((-1.0f32).to_bits());
        let args = vec![m.i32(171), m.i32(3), m.i32(0), m.i8(2), under, m.i32(0)];
        m.call(block, store, args);
        assert_eq!(m.clip_columns_at_work(3), Ok(3));
    }
}
