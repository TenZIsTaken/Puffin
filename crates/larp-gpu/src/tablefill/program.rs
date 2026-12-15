//! Immutable programs shared by dense transient layouts. A program consists
//! of three slices of precomputed slot instructions, selected by the current
//! layout's class boundaries. No guest address, record or resource survives.

use larp_shader::ResourceType;

use super::{CBV, CLASS_SHIFT, Described, INDEX, Layout, SRV, UAV, with_layout};

const SLOTS: usize = u64::BITS as usize;

#[derive(Clone, Copy)]
pub(crate) struct Op {
    pub(crate) bit: u64,
    pub(crate) entry: u32,
    pub(crate) kind: ResourceType,
}

const fn instructions(class: u32, kind: ResourceType) -> [Op; SLOTS] {
    let mut ops = [Op {
        bit: 0,
        entry: 0,
        kind,
    }; SLOTS];
    let mut i = 0;
    while i < SLOTS {
        ops[i].bit = 1u64 << i;
        ops[i].entry = (i as u32) | (class << CLASS_SHIFT);
        i += 1;
    }
    ops
}

static OPS: [[Op; SLOTS]; 3] = [
    instructions(SRV, ResourceType::Srv),
    instructions(UAV, ResourceType::Uav),
    instructions(CBV, ResourceType::Cbv),
];
static REVERSE: [u16; SLOTS] = {
    let mut at = [0; SLOTS];
    let mut i = 0;
    while i < SLOTS {
        at[i] = i as u16 + 1;
        i += 1;
    }
    at
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Program {
    srv_end: u8,
    uav_end: u8,
    len: u8,
}

impl Program {
    pub(crate) fn count(self) -> u32 {
        u32::from(self.len)
    }

    pub(crate) fn reverse(self) -> &'static [u16] {
        &REVERSE[..usize::from(self.len)]
    }

    #[inline(always)]
    pub(crate) fn op(self, i: usize) -> Op {
        let class = usize::from(i >= usize::from(self.srv_end))
            + usize::from(i >= usize::from(self.uav_end));
        OPS[class][i]
    }

    /// The previous build could have taken the generic path. Its dynamic
    /// bookkeeping may differ, but all ordered (slot, class) pairs must match.
    pub(crate) fn matches(self, count: u32, entries: &[u32]) -> bool {
        const SHAPE: u32 = INDEX | (3 << CLASS_SHIFT);
        count == self.count()
            && entries.len() == usize::from(self.len)
            && entries
                .iter()
                .enumerate()
                .all(|(i, e)| e & SHAPE == self.op(i).entry)
    }
}

pub(crate) fn enabled() -> bool {
    crate::programs::selected().tables
}

pub(crate) fn select(described: Described, in_heap: u32) -> Option<Program> {
    if !matches!(described, Described::Transient(_)) || !enabled() {
        return None;
    }
    with_layout(described, |header, words| recognize(header, words, in_heap))?
}

fn recognize(header: Layout, words: &[[u8; 4]], in_heap: u32) -> Option<Program> {
    let n = words.len();
    if n == 0 || n > SLOTS || usize::from(header.count) != n || u32::from(header.count) > in_heap {
        return None;
    }
    // All ten bits of every source index are observed anew. This accepts
    // neither an address match nor matching run lengths as proof of order.
    let mut difference = 0;
    for (i, &word) in words.iter().enumerate() {
        difference |= (u32::from_le_bytes(word) >> 16 & 0x3ff) ^ i as u32;
    }
    if difference != 0 {
        return None;
    }
    let [srv, uav, _] = header.runs();
    Some(Program {
        srv_end: srv as u8,
        uav_end: (srv + uav) as u8,
        len: n as u8,
    })
}

#[cfg(test)]
pub(crate) fn test_program(srv: u8, uav: u8, cbv: u8) -> Program {
    let count = srv + uav + cbv;
    let header = Layout {
        count: u16::from(count),
        sizes: [0, srv, 0, uav, cbv],
    };
    let words: Vec<_> = (0..count)
        .map(|k| (u32::from(k) << 16).to_le_bytes())
        .collect();
    recognize(header, &words, u32::MAX).unwrap()
}

#[cfg(test)]
mod table_program_tests {
    use super::*;

    #[test]
    fn only_live_transient_tables_can_use_a_program() {
        assert!(select(Described::None, 16).is_none());
        assert!(select(Described::Persistent(0), 16).is_none());
    }

    #[test]
    fn every_supported_length_and_class_boundary_matches_production() {
        for count in 1..=64u8 {
            for srv in 0..=count {
                for uav in [0, (count - srv) / 2, count - srv] {
                    let cbv = count - srv - uav;
                    let layout = Layout {
                        count: u16::from(count),
                        sizes: [0, srv, 0, uav, cbv],
                    };
                    let words: Vec<_> = (0..count)
                        .map(|k| ((u32::from(k) << 16) | 0xac00_1234).to_le_bytes())
                        .collect();
                    let mut expected = vec![];
                    let slots = super::super::decode(layout, &words, &mut expected);
                    let program = recognize(layout, &words, slots).unwrap();
                    assert!(program.matches(slots, &expected));
                    assert!(!program.matches(slots + 1, &expected));
                    for (i, e) in expected.iter_mut().enumerate() {
                        assert_eq!(*e, program.op(i).entry);
                        assert_eq!(program.op(i).bit, 1u64 << i);
                        assert_eq!(program.reverse()[i], i as u16 + 1);
                        *e |= 0xfc00_0000;
                    }
                    assert!(program.matches(slots, &expected));
                    expected[0] ^= 1 << CLASS_SHIFT;
                    assert!(!program.matches(slots, &expected));
                }
            }
        }
    }

    #[test]
    fn changes_at_the_same_address_and_sparse_or_invalid_layouts_fall_back() {
        let mut header = Layout {
            count: 3,
            sizes: [0, 1, 0, 1, 1],
        };
        let mut words = [0u32, 1, 2].map(|i| (i << 16).to_le_bytes());
        let plan = recognize(header, &words, 3).unwrap();
        assert!(recognize(header, &words, 2).is_none());
        words[1][0] = 22;
        assert_eq!(recognize(header, &words, 3), Some(plan));
        for index in [0u32, 2, 3, 257, 513, 1023] {
            words[1] = (index << 16).to_le_bytes();
            assert!(recognize(header, &words, 3).is_none());
        }
        words[1] = 0x10000u32.to_le_bytes();
        words.swap(0, 1);
        assert!(recognize(header, &words, 3).is_none());
        words.swap(0, 1);
        header.count = 4;
        assert!(recognize(header, &words, 4).is_none());
        for n in [0u8, 65] {
            header.count = u16::from(n);
            header.sizes = [0, n, 0, 0, 0];
            let words: Vec<_> = (0..n).map(|i| (u32::from(i) << 16).to_le_bytes()).collect();
            assert!(recognize(header, &words, 65).is_none());
        }
    }
}
