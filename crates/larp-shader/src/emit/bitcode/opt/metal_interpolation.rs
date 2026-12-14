// Adapted from vodka-macos f1fa732 (GPL-3.0).
//! A masked register write can hide the original perspective weights until
//! after simplification. Metal's shader converter rejects attributeAtVertex,
//! so recover ordinary interpolation when the entire reconstruction is visible.

use super::{Bin, HashSet, Module, Op, Term, V, for_each_operand};
use crate::emit::container::SigElement;

const VERTEX: &str = "dx.op.attributeAtVertex.f32";
const LOAD: &str = "dx.op.loadInput.f32";

impl Module {
    pub(crate) fn metal_interpolation(&mut self, inputs: &mut Vec<SigElement>) -> bool {
        if !self.fast_fp || !self.func_ids.contains_key(VERTEX) {
            return false;
        }
        // Only remove a trailing, unique perspective-center SV_Barycentrics.
        // Its removal then leaves all other signature IDs intact.
        let Some((weights, attrs)) = inputs.split_last() else {
            return false;
        };
        if (
            weights.kind,
            weights.comp,
            weights.interp,
            weights.col,
            weights.cols,
        ) != (28, 9, 2, 0, 3)
            || weights.row.is_some()
            || attrs.iter().any(|a| a.kind == 28)
        {
            return false;
        }

        let mut replacements = Vec::new();
        let mut internal = HashSet::new();
        let mut changed = HashSet::new();
        let live = || {
            self.blocks
                .iter()
                .flat_map(|b| b.phis.iter().chain(&b.body).copied())
        };
        for id in live() {
            if let Some((index, load, nodes)) = self.perspective_load(V::Inst(id), attrs) {
                changed.insert(index);
                internal.extend(nodes);
                replacements.push((id, load));
            }
        }
        // Hardware interpolation may round differently from explicit FMA.
        // Respect strict output and non-finite check dependencies.
        let strict = self.strict_fp_insts();
        if replacements.is_empty() || replacements.iter().any(|&(id, _)| strict[id as usize]) {
            return false;
        }

        // Interpolation mode applies to a whole signature element. Reject
        // mixed flat reads, custom weights and shared intermediate results
        // before changing any instruction or declaration.
        let results: HashSet<_> = replacements.iter().map(|&(id, _)| id).collect();
        for id in live() {
            if internal.contains(&V::Inst(id)) || results.contains(&id) {
                continue;
            }
            let op = &self.insts[id as usize].op;
            let mut shared = false;
            for_each_operand(op, |v| shared |= internal.contains(&v));
            if shared {
                return false;
            }
            if let Op::Call(f, args) = op {
                let name = &self.funcs[*f as usize].name;
                if name.starts_with("dx.op.attributeAtVertex") || name.starts_with("dx.op.eval") {
                    return false;
                }
                if name.starts_with("dx.op.loadInput") {
                    let Some(index) = args.get(1).and_then(|&v| self.int_value(v)) else {
                        return false;
                    };
                    if index as usize >= attrs.len() || changed.contains(&(index as usize)) {
                        return false;
                    }
                }
            }
        }
        if self
            .blocks
            .iter()
            .any(|b| matches!(b.term, Some(Term::CondBr(v, ..)) if internal.contains(&v)))
        {
            return false;
        }

        for (id, load) in replacements {
            self.insts[id as usize].op = load;
        }
        for index in changed {
            inputs[index].interp = 2;
        }
        inputs.pop();
        self.drop_dead();
        true
    }

    // v0 + bary.y * (v1 - v0) + bary.z * (v2 - v0), with all vertices
    // from the same f32 component and both weights read directly.
    fn perspective_load(&self, value: V, attrs: &[SigElement]) -> Option<(usize, Op, [V; 8])> {
        let call = |v, name: &str, opcode| {
            let args = self.call_args(v, name)?;
            let (&code, operands) = args.split_first()?;
            (self.int_value(code) == Some(opcode)).then_some(operands)
        };
        let fmad = |v| <[V; 3]>::try_from(call(v, "dx.op.tertiary.f32", 46)?).ok();
        let [z, dz, partial] = fmad(value)?;
        let [y, dy, v0] = fmad(partial)?;
        let delta = |v| {
            let &Op::Bin(Bin::Sub, a, b) = self.op_of(v)? else {
                return None;
            };
            (b == v0).then_some(a)
        };
        let v1 = delta(dy)?;
        let v2 = delta(dz)?;
        let &[id, row, col, _] = call(v0, VERTEX, 137)? else {
            return None;
        };
        let index = usize::try_from(self.int_value(id)?).ok()?;
        let attr = attrs.get(index)?;
        if (attr.kind, attr.comp, attr.interp) != (0, 9, 1)
            || attr.half
            || attr.row.is_none()
            || self.int_value(row)? != 0
            || !(0..i64::from(attr.cols)).contains(&self.int_value(col)?)
        {
            return None;
        }
        for (k, vertex) in [v0, v1, v2].into_iter().enumerate() {
            let &[i, r, c, n] = call(vertex, VERTEX, 137)? else {
                return None;
            };
            if [i, r, c] != [id, row, col] || self.int_value(n)? != k as i64 {
                return None;
            }
        }
        for (weight, channel) in [(y, 1), (z, 2)] {
            let &[i, r, c, _] = call(weight, LOAD, 4)? else {
                return None;
            };
            if self.int_value(i)? != attrs.len() as i64
                || self.int_value(r)? != 0
                || self.int_value(c)? != channel
            {
                return None;
            }
        }
        let Op::Call(f, args) = self.op_of(y)? else {
            return None;
        };
        let load = Op::Call(*f, vec![args[0], id, row, col, args[4]]);
        Some((index, load, [y, z, v0, v1, v2, dy, dz, partial]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::{bitcode::Attr, shader::Shader};

    #[derive(Clone, Copy, PartialEq)]
    enum Case {
        Regular,
        Strict,
        Disabled,
        Swapped,
        Mixed,
        Shared,
        Flat,
        Centroid,
    }

    fn shader(case: Case) -> Shader {
        let mut s = Shader::new(true);
        s.m.set_fast_fp(case != Case::Disabled);
        if case == Case::Strict {
            s.m.set_strict_outputs(vec![0]);
        }
        s.inputs.push(SigElement {
            name: "TEXCOORD".into(),
            index: 0,
            kind: 0,
            comp: 9,
            interp: 1,
            row: Some(0),
            col: 0,
            cols: 4,
            usage: 8,
            half: false,
        });
        s.inputs.push(SigElement {
            name: "SV_Barycentrics".into(),
            index: 0,
            kind: 28,
            comp: 9,
            interp: if case == Case::Centroid { 3 } else { 2 },
            row: None,
            col: 0,
            cols: 3,
            usage: 6,
            half: false,
        });
        let b = s.entry;
        let zero = s.m.i32(0);
        let one = s.m.i32(1);
        let col = s.m.i8(3);
        let undef = s.m.undef(s.t.i32);
        let [y, z] = [1, 2].map(|i| {
            let c = s.m.i8(i);
            s.op(
                b,
                "loadInput.f32",
                Attr::ReadNone,
                s.t.f32,
                4,
                &[one, zero, c, undef],
            )
        });
        let [a, d, e] = [0, 1, 2].map(|i| {
            let k = s.m.i8(i);
            let c = if case == Case::Mixed && i == 2 {
                k
            } else {
                col
            };
            s.op(
                b,
                "attributeAtVertex.f32",
                Attr::ReadNone,
                s.t.f32,
                137,
                &[zero, zero, c, k],
            )
        });
        let mut result = a;
        let weights = if case == Case::Swapped {
            [z, y]
        } else {
            [y, z]
        };
        for (v, w) in [d, e].into_iter().zip(weights) {
            let delta = s.m.bin(b, Bin::Sub, v, a);
            result = s.op(
                b,
                "tertiary.f32",
                Attr::ReadNone,
                s.t.f32,
                46,
                &[w, delta, result],
            );
        }
        if case == Case::Shared {
            result = s.m.bin(b, Bin::Add, result, a);
        }
        if case == Case::Flat {
            let flat = s.op(
                b,
                "loadInput.f32",
                Attr::ReadNone,
                s.t.f32,
                4,
                &[zero, zero, col, undef],
            );
            result = s.m.bin(b, Bin::Add, result, flat);
        }
        s.op(
            b,
            "storeOutput.f32",
            Attr::NoUnwind,
            s.t.void,
            5,
            &[zero, zero, col, result],
        );
        s.m.terminate(b, Term::Ret);
        s
    }

    #[test]
    fn recovers_perspective_and_preserves_component() {
        let mut s = shader(Case::Regular);
        assert!(s.m.metal_interpolation(&mut s.inputs));
        assert_eq!(s.inputs.len(), 1);
        assert_eq!(s.inputs[0].interp, 2);
        assert!(!s.m.func_ids.contains_key(VERTEX));
        let body = &s.m.blocks[s.entry].body;
        assert_eq!(body.len(), 2);
        let args = s.m.call_args(V::Inst(body[0]), LOAD).unwrap();
        assert_eq!(s.m.int_value(args[1]), Some(0));
        assert_eq!(s.m.int_value(args[3]), Some(3));
    }

    #[test]
    fn leaves_custom_or_shared_inputs_intact() {
        for case in [
            Case::Strict,
            Case::Disabled,
            Case::Swapped,
            Case::Mixed,
            Case::Shared,
            Case::Flat,
            Case::Centroid,
        ] {
            let mut s = shader(case);
            assert!(!s.m.metal_interpolation(&mut s.inputs));
            assert_eq!(s.inputs.len(), 2);
            assert_eq!(s.inputs[0].interp, 1);
            assert!(s.m.func_ids.contains_key(VERTEX));
        }
    }
}
