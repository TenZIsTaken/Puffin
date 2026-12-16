//! Lower a finalized PSO stage to a pointer-free binding program. Programs
//! outlive individual command lists. Every input, including the meaning of
//! a table slot, is supplied by the current bind.
use super::*;
use crate::pipeline::host::Stage;
use larp_shader::emit::{self, UserData};

const LIMIT: usize = 64;

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
static LIVE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static COMPILED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn memory() -> (u64, u64, u64) {
    (
        LIVE.load(Relaxed),
        PEAK.load(Relaxed),
        COMPILED.load(Relaxed),
    )
}

pub(super) fn get(stage: &Stage) -> Option<&Program> {
    if !crate::programs::selected().bind {
        return None;
    }
    let program = stage
        .plan
        .bind_program
        .get_or_init(|| {
            let mut p = Box::new(Program::compile(stage)?);
            if crate::cardzones::times() {
                p.born = crate::queue::presented();
                let bytes = p.retained();
                let now = LIVE.fetch_add(bytes, Relaxed) + bytes;
                PEAK.fetch_max(now, Relaxed);
                COMPILED.fetch_add(1, Relaxed);
            }
            Some(p)
        })
        .as_deref();
    if crate::cardzones::times() {
        use crate::tablefill::{N, add};
        if let Some(p) = program {
            add(N::BoundProgram, 1);
            if p.born < crate::queue::presented() {
                add(N::BoundPrior, 1);
            }
            add(
                N::PatchWords,
                stage.translated().host.user_data.len() as u64,
            );
            add(N::PatchOps, p.patches.len() as u64);
            add(N::BindingOps, p.bindings.len() as u64);
        } else {
            add(N::BindFallback, 1);
        }
    }
    program
}

/// Index, not content. No descriptor, handle, resource or validity stamp
/// belongs in the executable shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Patch {
    Constants {
        dst: u8,
        slot: u8,
        src: u32,
        len: u8,
    },
    Table {
        dst: u8,
        slot: u8,
        ordinal: u8,
    },
    Shift(u8),
    Bias {
        dst: u8,
        slot: u8,
    },
    Quad(u8),
    Base(u8),
    Address {
        dst: u8,
        slot: u8,
        dword: u32,
        high: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Binding {
    Cbv(u8, u8),
    Srv(u8, u8, bool),
    Tables(u8),
    Strides(u8),
    Shifts(u8),
    Directory(u8),
    BeginPromoted,
    Promoted { slot: u8, entry: u32, param: u8 },
    Uav(u8, u8),
    Faults(u8),
}

pub(crate) struct Program {
    born: u64,
    constants: Option<(u8, u8)>,
    patches: Box<[Patch]>,
    bindings: Box<[Binding]>,
}

impl Drop for Program {
    fn drop(&mut self) {
        if self.born != u64::MAX {
            LIVE.fetch_sub(self.retained(), Relaxed);
        }
    }
}

fn parameter(n: u32) -> Option<u8> {
    (n < LIMIT as u32).then_some(n as u8)
}

fn patches(
    words: &[UserData],
    width: usize,
    ordinal: impl Fn(u8) -> Option<u8>,
) -> Option<Box<[Patch]>> {
    if width > LIMIT || words.len() > width {
        return None;
    }
    let mut occupied = 0u64;
    let mut output = Vec::with_capacity(words.len());
    for &UserData {
        index,
        slot,
        root,
        dword,
    } in words
    {
        if index as usize >= width || occupied & (1u64 << index) != 0 {
            return None;
        }
        occupied |= 1u64 << index;
        let dst = index as u8;
        let patch = match root {
            RootType::Constants => {
                // A contiguous span of one title root needs one tag check
                // and one bounded copy, even when the source is short.
                if let Some(Patch::Constants {
                    dst: at,
                    slot: s,
                    src,
                    len,
                }) = output.last_mut()
                    && *s == slot
                    && *at + *len == dst
                    && src.checked_add(u32::from(*len)) == Some(dword)
                {
                    *len += 1;
                    continue;
                }
                Patch::Constants {
                    dst,
                    slot,
                    src: dword,
                    len: 1,
                }
            }
            RootType::Table => Patch::Table {
                dst,
                slot,
                ordinal: ordinal(slot)?,
            },
            RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS) => Patch::Shift(dst),
            // Filled from the live descriptor slot in the promotion loop.
            RootType::Other(emit::USER_INDEXED_SRV) => continue,
            RootType::Other(emit::USER_VIEW_BIAS) => Patch::Bias { dst, slot },
            RootType::Other(emit::USER_MEMORY_BASE) => Patch::Base(dst),
            RootType::Other(emit::USER_QUAD_MASK) => Patch::Quad(dst),
            RootType::Other(emit::USER_ZERO | emit::USER_GROUP_BASE) => continue,
            RootType::Other(kind)
                if kind == emit::USER_VIEW_ADDRESS || kind == emit::USER_VIEW_ADDRESS + 1 =>
            {
                Patch::Address {
                    dst,
                    slot,
                    dword,
                    high: kind != emit::USER_VIEW_ADDRESS,
                }
            }
            // Including the RTAS user words. Keep those coupled to the
            // original structure lookup and instance array binding.
            _ => return None,
        };
        output.push(patch);
    }
    Some(output.into_boxed_slice())
}

fn read_binding(slot: u8, param: u32, biased: bool) -> Option<Binding> {
    let param = parameter(param)?;
    Some(match slot {
        emit::SLOT_TABLES => Binding::Tables(param),
        emit::SLOT_STRIDES => Binding::Strides(param),
        emit::SLOT_SHIFTS => Binding::Shifts(param),
        emit::SLOT_MEMORY => Binding::Directory(param),
        s if emit::sites::is_rtas_slot(s) => return None,
        _ => Binding::Srv(slot, param, biased),
    })
}

fn copy_words(dst: &mut [u32], words: &[u32], src: usize) {
    // Untouched lanes have already been zeroed, including holes and padding.
    let Some(input) = words.get(src..) else {
        return;
    };
    let n = dst.len().min(input.len());
    dst[..n].copy_from_slice(&input[..n]);
}

fn staged_offset(made: &[(u8, u32)], slot: u8, ordinal: u8) -> Option<u32> {
    // stage_lists emits at most one entry per slot. It can omit slots
    // (including the lone-table path), so an ordinal is only a hint.
    if let Some(&(s, value)) = made.get(usize::from(ordinal))
        && s == slot
    {
        return Some(value);
    }
    made.iter().find(|m| m.0 == slot).map(|m| m.1)
}

impl Program {
    fn retained(&self) -> u64 {
        (size_of::<Self>() + size_of_val(&*self.patches) + size_of_val(&*self.bindings)) as u64
    }

    fn compile(stage: &Stage) -> Option<Self> {
        if stage.plan.structures || stage.heap_structures || stage.walks_listed {
            return None;
        }
        let constants = match stage.user_data {
            Some((param, n)) if n > 0 && n <= LIMIT as u32 => Some((parameter(param)?, n as u8)),
            Some(_) => return None,
            None => None,
        };
        let patches = patches(
            &stage.translated().host.user_data,
            usize::from(constants.map_or(0, |p| p.1)),
            |slot| {
                let index = stage
                    .plan
                    .tables
                    .binary_search_by_key(&slot, |p| p.slot)
                    .ok()?;
                u8::try_from(index).ok()
            },
        )?;
        let mut bindings = Vec::new();
        for &(slot, param) in &stage.root_cbvs {
            bindings.push(Binding::Cbv(slot, parameter(param)?));
        }
        for &(slot, param) in &stage.root_srvs {
            bindings.push(read_binding(slot, param, stage.plan.biased(slot))?);
        }
        if !stage.promoted_cbvs.is_empty() {
            bindings.push(Binding::BeginPromoted);
            for &(slot, entry, param) in &stage.promoted_cbvs {
                bindings.push(Binding::Promoted {
                    slot,
                    entry,
                    param: parameter(param)?,
                });
            }
        }
        for &(slot, param) in &stage.root_uavs {
            if crate::rt::is_positions_slot(slot) || slot == emit::sites::SLOT_RT_COUNTS {
                return None;
            }
            let param = parameter(param)?;
            bindings.push(if slot == emit::SLOT_FAULTS {
                Binding::Faults(param)
            } else {
                Binding::Uav(slot, param)
            });
        }
        Some(Self {
            born: u64::MAX,
            constants,
            patches,
            bindings: bindings.into_boxed_slice(),
        })
    }

    fn fill(
        &self,
        state: &mut State,
        compute: bool,
        made: &[(u8, u32)],
        shifts: u32,
        memory: Option<&crate::memory::Ready>,
        values: &mut [u32],
    ) -> bool {
        let roots = if compute {
            &state.compute
        } else {
            &state.graphics
        };
        for &patch in &self.patches {
            match patch {
                Patch::Constants {
                    dst,
                    slot,
                    src,
                    len,
                } => {
                    if let Some(Root::Constants(words)) = roots.get(usize::from(slot)) {
                        let from = usize::from(dst);
                        copy_words(
                            &mut values[from..from + usize::from(len)],
                            words,
                            src as usize,
                        );
                    } else {
                        // Preserve the diagnostic for a missing root even
                        // though all lanes in this run are already zero.
                        state.user_value(compute, slot, RootType::Constants, src);
                    }
                }
                Patch::Table { dst, slot, ordinal } => {
                    values[usize::from(dst)] = staged_offset(made, slot, ordinal)
                        .unwrap_or_else(|| state.user_value(compute, slot, RootType::Table, 0));
                }
                Patch::Bias { dst, slot } => {
                    let Ok(bias) = view_bias(roots, &state.upload_blocks, slot, |a| {
                        Ok(state
                            .memo
                            .find_ref(a, 1, Asker::ViewBias)?
                            .map(|s| (s.offset(a) & 15) as u32))
                    }) else {
                        return false;
                    };
                    values[usize::from(dst)] = bias;
                }
                Patch::Shift(dst) => values[usize::from(dst)] = shifts,
                Patch::Quad(dst) => values[usize::from(dst)] = state.quad_bits,
                Patch::Base(dst) => values[usize::from(dst)] = memory.map_or(0, |m| m.base),
                Patch::Address {
                    dst,
                    slot,
                    dword,
                    high,
                } => {
                    values[usize::from(dst)] = state.host_word(
                        compute,
                        emit::USER_VIEW_ADDRESS + u32::from(high),
                        slot,
                        dword,
                        memory,
                    );
                }
            }
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn execute(
        &self,
        state: &mut State,
        list: &HostList,
        compute: bool,
        writes: bool,
        made: &[(u8, u32)],
        shifts: u32,
        view: Option<D3D12_GPU_DESCRIPTOR_HANDLE>,
        memory: Option<&crate::memory::Ready>,
        buffer: &mut [u32; LIMIT],
        combining: bool,
    ) -> bool {
        if let Some((param, n)) = self.constants {
            let values = &mut buffer[..usize::from(n)];
            if !self.fill(state, compute, made, shifts, memory, values) {
                return false;
            }
            if !combining {
                // SAFETY: this stage was lowered from the signature installed
                // on this list, after all sharing and fallback decisions.
                unsafe { state.sent.constants(list, compute, param.into(), values) };
            }
        } else if combining {
            // The caller will publish the final two complete blocks together.
            return false;
        }
        for &op in &self.bindings {
            let (param, kind, gpu) = match op {
                Binding::Tables(p) => (p, Arg::Table, view.map(|v| v.ptr)),
                Binding::Directory(p) => (p, Arg::Srv, memory.map(|m| m.directory)),
                Binding::Faults(p) => (p, Arg::Uav, memory.map(|m| m.faults)),
                Binding::Strides(p) => {
                    let gpu = state.heap_buffers(list);
                    if gpu.is_none() {
                        once!("view heap: a shader picks buffers from one that is not set");
                    }
                    (p, Arg::Srv, gpu)
                }
                Binding::Shifts(p) => {
                    let gpu = state.view_shifts(list);
                    if gpu.is_none() {
                        once!("view heap: a shader reads buffers through one that is not set");
                    }
                    (p, Arg::Srv, gpu)
                }
                Binding::Srv(slot, p, biased) => {
                    let gpu = match state.roots_ref(compute).get(usize::from(slot)) {
                        Some(&Root::View(address, size)) => {
                            match state.root_srv(list, address, size, biased) {
                                Ok(gpu) => gpu,
                                Err(_) => return false,
                            }
                        }
                        _ => {
                            once!(slot, "root view: a shader reads one the title did not set");
                            None
                        }
                    };
                    if !root_srv_at(&mut state.sent, list, gpu, p.into(), compute) {
                        return false;
                    }
                    continue;
                }
                Binding::Cbv(slot, p) => {
                    let Some(&Root::View(address, size)) =
                        state.roots_ref(compute).get(usize::from(slot))
                    else {
                        once!(slot, "root view: a shader reads one the title did not set");
                        continue;
                    };
                    let block = (!state.upload_blocks.is_empty())
                        .then(|| state.upload_view(list, address))
                        .flatten()
                        .map(|(_, gpu, _)| gpu)
                        .filter(|gpu| gpu % 256 == 0);
                    let gpu = match block {
                        Some(gpu) => Some(gpu),
                        None => match root_view(list, &mut state.memo, address, size) {
                            Ok(gpu) => gpu,
                            Err(_) => return false,
                        },
                    };
                    (p, Arg::Cbv, gpu)
                }
                Binding::BeginPromoted => {
                    state.prepare_cbv_cache(
                        list.refresh_key(),
                        list.indirect_epoch(),
                        crate::descriptor::stage::seq(),
                    );
                    continue;
                }
                Binding::Promoted { slot, entry, param } => {
                    let Ok(gpu) = state.promoted_cbv_gpu(list, compute, slot, entry) else {
                        return false;
                    };
                    (param, Arg::Cbv, Some(gpu))
                }
                Binding::Uav(slot, p) => {
                    let address = match state.roots_ref(compute).get(usize::from(slot)) {
                        Some(&Root::View(a, _)) => Some(a),
                        _ => {
                            once!(
                                slot,
                                "root view: a shader writes through one the title did not set"
                            );
                            None
                        }
                    };
                    if !state.root_uav(list, address, p.into(), compute, writes) {
                        return false;
                    }
                    continue;
                }
            };
            if let Some(value) = gpu {
                // SAFETY: the same live-view resolvers and lifetime guards
                // as State::bind provide the address or current table handle.
                unsafe { state.sent.set(list, compute, param.into(), kind, value) };
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(slot: u8, index: u32, dword: u32, root: RootType) -> UserData {
        UserData {
            slot,
            index,
            dword,
            root,
        }
    }

    #[test]
    fn constant_span_guards_check_source_slot_contiguity_and_destination() {
        let c = RootType::Constants;
        let words = [
            word(1, 0, 5, c),
            word(1, 1, 6, c),
            word(2, 2, 7, c),
            word(2, 4, 8, c),
            word(2, 5, 99, c),
        ];
        let ops = patches(&words, 8, Some).unwrap();
        assert_eq!(ops.len(), 4);
        assert_eq!(
            ops[0],
            Patch::Constants {
                dst: 0,
                slot: 1,
                src: 5,
                len: 2
            }
        );
        let mut lanes = [0; 3];
        copy_words(&mut lanes, &[255, 256, 257], 1);
        assert_eq!(lanes, [256, 257, 0]);
        copy_words(&mut lanes, &[3], usize::MAX);
        assert_eq!(lanes, [256, 257, 0]);
    }

    #[test]
    fn reject_unknown_overlapping_or_out_of_signature_instructions_before_execution() {
        let c = word(0, 4, 0, RootType::Constants);
        assert!(patches(&[c], 4, Some).is_none());
        assert!(patches(&[c], 65, Some).is_none());
        assert!(patches(&[c, c], 8, Some).is_none());
        assert!(patches(&[word(1, 0, 0, RootType::Descriptor)], 4, Some).is_none());
        assert!(patches(&[word(1, 0, 0, RootType::Table)], 4, |_| None).is_none());
        assert_eq!(
            read_binding(emit::SLOT_TABLES, 1, false),
            Some(Binding::Tables(1))
        );
        assert_eq!(
            read_binding(emit::SLOT_SHIFTS, 2, false),
            Some(Binding::Shifts(2))
        );
        assert_eq!(
            read_binding(emit::SLOT_STRIDES, 3, false),
            Some(Binding::Strides(3))
        );
        assert_eq!(
            read_binding(emit::SLOT_MEMORY, 4, false),
            Some(Binding::Directory(4))
        );
        assert_eq!(read_binding(emit::sites::SLOT_RTAS, 1, true), None);
        assert_eq!(read_binding(1, 64, false), None);
    }

    #[test]
    fn patch_current_roots_and_table_offsets_over_many_rebindings() {
        let mut state = State::default();
        let mut data = Vec::new();
        for i in 0..32 {
            data.push(word(1, i, i + 3, RootType::Constants));
        }
        data.push(word(4, 34, 0, RootType::Table));
        data.push(word(6, 35, 0, RootType::Table));
        for (i, kind) in [
            emit::USER_PROMOTED_SRV_SHIFTS,
            emit::USER_QUAD_MASK,
            emit::USER_MEMORY_BASE,
            emit::USER_GROUP_BASE,
            emit::USER_ZERO,
            emit::USER_VIEW_BIAS,
            emit::USER_INDEXED_SRV,
        ]
        .into_iter()
        .enumerate()
        {
            data.push(word(3, 36 + i as u32, 0, RootType::Other(kind)));
        }
        let p = Program {
            born: u64::MAX,
            constants: Some((2, 44)),
            patches: patches(&data, 44, |slot| Some((slot - 4) / 2)).unwrap(),
            bindings: Box::default(),
        };
        assert_eq!(p.patches.len(), 7);
        let mut rng = 0xb02d_fe21u32;
        for frame in 0..1024u32 {
            let compute = frame & 1 != 0;
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = (rng % 44) as usize;
            let source: Vec<_> = (0..n).map(|d| rng.wrapping_add(d as u32)).collect();
            let roots = state.roots(compute);
            roots.clear();
            set(roots, 1, Root::Constants(source));
            state.quad_bits = frame;
            let mem = crate::memory::Ready {
                directory: 4,
                faults: 8,
                base: frame + 1000,
            };
            let mut made = [(4, frame + 10), (6, frame + 20)];
            if rng & 4 != 0 {
                made.swap(0, 1);
            }
            let mut actual = [0u32; 44];
            actual[42] = (rng >> 10) & 0xfffff;
            assert!(p.fill(&mut state, compute, &made, rng, Some(&mem), &mut actual));
            let mut expected = [0u32; 44];
            for u in &data {
                expected[u.index as usize] = match u.root {
                    RootType::Table => made.iter().find(|m| m.0 == u.slot).unwrap().1,
                    RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS) => rng,
                    RootType::Other(emit::USER_INDEXED_SRV) => (rng >> 10) & 0xfffff,
                    RootType::Other(kind) => {
                        state.host_word(compute, kind, u.slot, u.dword, Some(&mem))
                    }
                    _ => state.user_value(compute, u.slot, u.root, u.dword),
                };
            }
            assert_eq!(actual, expected);
        }
        assert_eq!(staged_offset(&[(4, 7)], 6, 0), None);
        assert_eq!(staged_offset(&[(6, 99)], 6, 1), Some(99));
    }
}
