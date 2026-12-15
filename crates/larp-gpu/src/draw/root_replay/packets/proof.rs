//! Wire types and the device-independent guard. No title or D3D12 access.
use std::collections::HashMap;

pub const COUNT: usize = 2048;
pub const LIMIT: usize = 64;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gap {
    Continue,
    Chunk,
    Barrier,
    Query,
    FixedState,
    Other,
    PreviousRejected,
    Recording,
    Pipeline,
    Signature,
    Heaps,
    Descriptors,
    Resources,
    Input,
    Preparation,
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reject {
    NotDrawn = 1,
    Abandoned,
    Unexpected,
    SpecialDraw,
    Pipeline,
    Query,
    Writable,
    IndirectReads,
    Sampler,
    Replacement,
    Signature,
    Missing,
    Alignment,
    Heap,
    Descriptor,
    Generation,
    Input,
    Targets,
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Words = 1,
    Cbv,
    Raw,
    Single,
    Bundle,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Spec {
    pub kind: Kind,
    pub stage: u8,
    pub width: u8,
    // Single SRV: encoded DXIL shape. Bundle: descriptor count.
    pub detail: u8,
}

pub fn srv_shape(encoded: u8) -> bool {
    matches!(encoded & 0x7f, 1 | 2 | 4 | 5 | 6 | 7 | 10 | 11)
}

#[derive(Default)]
pub struct Signature {
    slots: Vec<Option<Spec>>,
    cost: usize,
}

impl Signature {
    pub fn add(
        &mut self,
        stage: u8,
        param: u32,
        kind: Kind,
        width: u32,
        detail: u8,
    ) -> Result<(), Reject> {
        let i = param as usize;
        let cost = if matches!(kind, Kind::Cbv | Kind::Raw) {
            2
        } else {
            width as usize
        };
        if i >= LIMIT
            || stage > 1
            || width == 0
            || width > LIMIT as u32
            || (kind != Kind::Words && width != 1)
            || self.cost + cost > LIMIT
            || !match kind {
                Kind::Single => srv_shape(detail),
                Kind::Bundle => detail > 0,
                _ => detail == 0,
            }
        {
            return Err(Reject::Signature);
        }
        if i >= self.slots.len() {
            self.slots.resize(i + 1, None);
        }
        if self.slots[i].is_some() {
            return Err(Reject::Signature);
        }
        self.cost += cost;
        self.slots[i] = Some(Spec {
            kind,
            stage,
            width: width as u8,
            detail,
        });
        Ok(())
    }

    pub fn finish(self) -> Result<Vec<Spec>, Reject> {
        if self.slots.is_empty() {
            return Err(Reject::Signature);
        }
        self.slots
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or(Reject::Signature)
    }
}

// None of these identity keys leaves the recording process. A changed
// component starts a new context, including ABA of a root or heap.
#[derive(Default)]
pub struct Key {
    pub recording: u64,
    pub pipeline: usize,
    pub signature: usize,
    pub root_generation: u32,
    pub heaps: [usize; 2],
    pub host_view_heap: usize,
    pub live: u64,
    pub frame_seq_moved_opened: [u64; 4],
    pub refresh_uses_writes_indirect: [u64; 4],
    pub input: Vec<u64>,
    pub shape: Vec<Spec>,
}

impl Key {
    pub fn gap(&self, prev: &Self) -> Gap {
        if self.recording != prev.recording {
            Gap::Recording
        } else if self.pipeline != prev.pipeline {
            Gap::Pipeline
        } else if self.signature != prev.signature
            || self.root_generation != prev.root_generation
            || self.shape != prev.shape
        {
            Gap::Signature
        } else if self.heaps != prev.heaps || self.host_view_heap != prev.host_view_heap {
            Gap::Heaps
        } else if self.live != prev.live
            || self.frame_seq_moved_opened != prev.frame_seq_moved_opened
        {
            Gap::Descriptors
        } else if self.refresh_uses_writes_indirect != prev.refresh_uses_writes_indirect {
            Gap::Resources
        } else if self.input != prev.input {
            Gap::Input
        } else {
            Gap::Continue
        }
    }
}

pub fn index(handle: u64, base: u64, second: u64) -> Result<u32, Reject> {
    let step = second.checked_sub(base).ok_or(Reject::Heap)?;
    let distance = handle.checked_sub(base).ok_or(Reject::Heap)?;
    if base == 0 || step == 0 || step > u64::from(u32::MAX) || !distance.is_multiple_of(step) {
        return Err(Reject::Heap);
    }
    u32::try_from(distance / step).map_err(|_| Reject::Heap)
}

// All payloads are words. Only addresses start as 64-bit values. They
// become collision-free tokens within this chunk after alignment checks.
pub struct Resolved {
    pub key: Key,
    pub values: Vec<u64>,
}

pub struct Row {
    pub ordinal: u32,
    pub chunk: u64,
    pub gap: Gap,
    pub args: Vec<u32>,
    pub attempts: u16,
    pub setters: u16,
}

impl Row {
    pub fn encode(
        &self,
        result: Result<&Resolved, Reject>,
        tokens: &mut HashMap<u64, u32>,
    ) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend(self.ordinal.to_le_bytes());
        data.extend(self.chunk.to_le_bytes());
        let (reject, slots) = match result {
            Ok(r) => (0, r.key.shape.len() as u8),
            Err(reason) => (reason as u8, 0),
        };
        data.extend([self.gap as u8, reject, self.args.len() as u8, slots]);
        data.extend(self.attempts.to_le_bytes());
        data.extend(self.setters.to_le_bytes());
        for a in &self.args {
            data.extend(a.to_le_bytes());
        }
        if let Ok(r) = result {
            let key = &r.key;
            for n in [key.recording, u64::from(key.root_generation), key.live]
                .into_iter()
                .chain(key.frame_seq_moved_opened)
                .chain(key.refresh_uses_writes_indirect)
            {
                data.extend(n.to_le_bytes());
            }
            let mut values = r.values.iter();
            for spec in &key.shape {
                data.extend([spec.kind as u8, spec.stage, spec.width, spec.detail]);
                for &v in values.by_ref().take(spec.width as usize) {
                    let word = if matches!(spec.kind, Kind::Cbv | Kind::Raw) {
                        let next = tokens.len() as u32 + 1;
                        *tokens.entry(v).or_insert(next)
                    } else {
                        v as u32
                    };
                    data.extend(word.to_le_bytes());
                }
            }
        }
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_dense_typed_parameters_within_root_budget() {
        let mut s = Signature::default();
        s.add(1, 2, Kind::Single, 1, 0x82).unwrap();
        s.add(0, 0, Kind::Words, 61, 0).unwrap();
        s.add(0, 1, Kind::Raw, 1, 0).unwrap();
        assert!(s.add(1, 3, Kind::Bundle, 1, 2).is_err());
        assert_eq!(s.finish().unwrap().len(), 3);
        let mut s = Signature::default();
        s.add(0, 1, Kind::Cbv, 1, 0).unwrap();
        assert!(s.add(1, 1, Kind::Raw, 1, 0).is_err());
        assert!(s.add(0, 0, Kind::Single, 1, 0xc2).is_err());
        assert!(s.add(0, 0, Kind::Bundle, 1, 0).is_err());
        assert!(s.add(0, 0, Kind::Cbv, 2, 0).is_err());
        assert!(s.finish().is_err());
        assert!(Signature::default().finish().is_err());
    }

    #[test]
    fn every_generation_breaks_even_if_pointers_match() {
        let prev = Key::default();
        for i in 0..4 {
            let mut next = Key::default();
            next.frame_seq_moved_opened[i] += 1;
            assert_eq!(next.gap(&prev), Gap::Descriptors);
            next = Key::default();
            next.refresh_uses_writes_indirect[i] += 1;
            assert_eq!(next.gap(&prev), Gap::Resources);
        }
        assert_eq!(prev.gap(&prev), Gap::Continue);
        for (next, gap) in [
            (
                Key {
                    root_generation: 1,
                    ..Key::default()
                },
                Gap::Signature,
            ),
            (
                Key {
                    recording: 1,
                    ..Key::default()
                },
                Gap::Recording,
            ),
            (
                Key {
                    live: 1,
                    ..Key::default()
                },
                Gap::Descriptors,
            ),
            (
                Key {
                    host_view_heap: 1,
                    ..Key::default()
                },
                Gap::Heaps,
            ),
            (
                Key {
                    pipeline: 1,
                    ..Key::default()
                },
                Gap::Pipeline,
            ),
            (
                Key {
                    input: vec![1],
                    ..Key::default()
                },
                Gap::Input,
            ),
        ] {
            assert_eq!(next.gap(&prev), gap);
        }
    }

    #[test]
    fn bad_handles_and_low_word_collisions_cannot_alias() {
        assert_eq!(index(0x10040, 0x10000, 0x10020), Ok(2));
        for (v, base, second) in [
            (1, 0, 32),
            (1, 32, 64),
            (64, 32, 32),
            (65, 32, 64),
            (1 << 50, 32, 64),
        ] {
            assert_eq!(index(v, base, second), Err(Reject::Heap));
        }
        let mut tokens = HashMap::new();
        let row = Row {
            ordinal: 0,
            chunk: 1,
            gap: Gap::Chunk,
            args: vec![1; 4],
            attempts: 3,
            setters: 2,
        };
        let r = Resolved {
            key: Key {
                shape: vec![
                    Spec {
                        kind: Kind::Cbv,
                        stage: 0,
                        width: 1,
                        detail: 0
                    };
                    3
                ],
                ..Key::default()
            },
            values: vec![0x100000100, 0x200000100, 0x100000100],
        };
        let data = row.encode(Ok(&r), &mut tokens);
        assert_eq!(tokens.len(), 2);
        assert_eq!(
            &data[data.len() - 24..],
            &[
                2, 0, 1, 0, 1, 0, 0, 0, 2, 0, 1, 0, 2, 0, 0, 0, 2, 0, 1, 0, 1, 0, 0, 0
            ]
        );
    }
}
