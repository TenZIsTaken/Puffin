//! In an exact-count mesh program, each lane owns one primitive. Replace
//! its initial degenerate triangle and subsequent guarded overwrites with
//! an SSA triple and one guarded export. The other primitive slots, vertex
//! attributes, primitive attributes and all count calculations stay intact.

use super::{Bin, Module, Op, Term, V, pred, successors};

#[cfg(test)]
thread_local! {
    pub(in crate::emit) static TEST_FINAL: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    pub(in crate::emit) static FOLDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

pub(in crate::emit) fn enabled() -> bool {
    #[cfg(test)]
    if let Some(wanted) = TEST_FINAL.get() {
        return wanted;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_MESH_FINAL_INDICES").is_some_and(|v| v == "1"))
}

struct Write {
    id: u32,
    block: usize,
    values: [V; 3],
}

struct Plan {
    blocks: Vec<usize>,
    preds: Vec<Vec<usize>>,
    writes: Vec<Write>,
    exit: usize,
    guard: V,
    function: u32,
    opcode: V,
}

impl Module {
    fn inside_mesh_count(&self, condition: V, flat: V, count: V) -> bool {
        let V::Inst(i) = condition else { return false };
        matches!(self.insts[i as usize].op, Op::Cmp(pred::IULT, x, p) if x == flat && p == count)
    }

    fn mesh_index_plan(&self, start: usize, flat: V, p: V, threads: u32) -> Option<Plan> {
        if !(1..=128).contains(&threads) {
            return None;
        }
        // Recognize Lower::mesh_pre_cull's first guarded zero write.
        let Term::CondBr(guard, init, join) = self.term(start)? else {
            return None;
        };
        if !self.inside_mesh_count(guard, flat, p)
            || init == join
            || !matches!(self.term(init), Some(Term::Br(t)) if t == join)
        {
            return None;
        }
        let (order, preds, _) = self.analyze();
        let mut reached = vec![false; self.blocks.len()];
        let mut visited = vec![false; self.blocks.len()];
        reached[start] = true;
        let mut blocks = Vec::new();
        let mut exit = None;
        let mut writes = Vec::new();
        let mut export = None;
        let mut counts = 0;
        // Require a closed acyclic region with one return, no back edges
        // or side entries. Loops before the count do not affect the proof.
        for b in order {
            if !reached[b] {
                continue;
            }
            if b != start && (preds[b].is_empty() || preds[b].iter().any(|&i| !visited[i])) {
                return None;
            }
            visited[b] = true;
            blocks.push(b);
            let term = self.term(b)?;
            if matches!(term, Term::Ret) && exit.replace(b).is_some() {
                return None;
            }
            if matches!(term, Term::CondBr(_, a, c) if a == c) {
                return None;
            }
            for &next in successors(Some(term)).iter() {
                if visited[next] {
                    return None;
                }
                reached[next] = true;
            }
            for &id in &self.blocks[b].body {
                let Op::Call(f, args) = &self.insts[id as usize].op else {
                    continue;
                };
                match self.funcs[*f as usize].name.as_str() {
                    "dx.op.setMeshOutputCounts" => {
                        if b != start || args.len() != 3 || args[2] != p {
                            return None;
                        }
                        counts += 1;
                        continue;
                    }
                    "dx.op.emitIndices" => {}
                    _ => continue,
                }
                let &[op, index, a, c, d] = args.as_slice() else {
                    return None;
                };
                if self.int_value(op) != Some(169) {
                    return None;
                }
                let values = [a, c, d];
                let zero = values.iter().all(|&v| self.int_value(v) == Some(0));
                if index != flat {
                    // A declared maximum larger than the group can require
                    // additional zero writes to disjoint slots. Keep them.
                    let V::Inst(i) = index else { return None };
                    let Op::Bin(Bin::Add, base, offset) = self.insts[i as usize].op else {
                        return None;
                    };
                    if !zero
                        || base != flat
                        || !(i64::from(threads)..=256).contains(&self.int_value(offset)?)
                    {
                        return None;
                    }
                    continue;
                }
                if b == init {
                    if !zero || !writes.is_empty() || preds[b] != [start] {
                        return None;
                    }
                    export = Some((*f, op));
                } else {
                    // A real export can carry an additional program guard,
                    // but must also be inside the same primitive count.
                    let &[head] = preds[b].as_slice() else {
                        return None;
                    };
                    let Term::CondBr(test, yes, _) = self.term(head)? else {
                        return None;
                    };
                    let V::Inst(i) = test else { return None };
                    let bound = match self.insts[i as usize].op {
                        Op::Bin(Bin::And, _, rhs) => rhs,
                        _ => test,
                    };
                    if yes != b
                        || !self.inside_mesh_count(bound, flat, p)
                        || export != Some((*f, op))
                    {
                        return None;
                    }
                }
                writes.push(Write {
                    id,
                    block: b,
                    values,
                });
            }
        }
        if counts != 1 || writes.len() < 2 || reached != visited {
            return None;
        }
        let (function, opcode) = export?;
        Some(Plan {
            blocks,
            preds,
            writes,
            exit: exit?,
            guard,
            function,
            opcode,
        })
    }

    pub(in crate::emit) fn final_mesh_indices(
        &mut self,
        start: usize,
        flat: V,
        p: V,
        threads: u32,
    ) -> bool {
        let Some(plan) = self.mesh_index_plan(start, flat, p, threads) else {
            return false;
        };
        let zero = plan.writes[0].values;
        let mut ending = vec![zero; self.blocks.len()];
        let mut writes = plan.writes.iter().peekable();
        for b in plan.blocks {
            let from = &plan.preds[b];
            let mut value = if b == start { zero } else { ending[from[0]] };
            // The last actual export on this path wins. Unexported lanes
            // keep the initial zeroes. Join only differing components.
            if writes.peek().is_some_and(|w| w.block == b) {
                while let Some(w) = writes.next_if(|w| w.block == b) {
                    self.blocks[b].body.retain(|&i| i != w.id);
                    value = w.values;
                }
            } else if b != start && from.len() > 1 {
                for (lane, v) in value.iter_mut().enumerate() {
                    if from[1..].iter().any(|&prev| ending[prev][lane] != *v) {
                        let phi = self.phi(b, self.type_of(*v));
                        self.set_phi(
                            phi,
                            from.iter()
                                .map(|&prev| (ending[prev][lane], prev))
                                .collect(),
                        );
                        *v = phi;
                    }
                }
            }
            ending[b] = value;
        }
        debug_assert!(writes.next().is_none());
        let emit = self.new_block();
        let done = self.new_block();
        self.terminate(plan.exit, Term::CondBr(plan.guard, emit, done));
        let [a, b, c] = ending[plan.exit];
        self.call(
            emit,
            V::Func(plan.function),
            vec![plan.opcode, flat, a, b, c],
        );
        self.terminate(emit, Term::Br(done));
        self.terminate(done, Term::Ret);
        #[cfg(test)]
        FOLDS.set(FOLDS.get() + 1);
        true
    }
}

#[cfg(test)]
#[path = "mesh_indices_tests.rs"]
mod tests;

#[cfg(all(test, windows, feature = "host"))]
#[path = "mesh_indices_gpu_tests.rs"]
mod gpu;
