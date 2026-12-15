//! Decode a self-contained, tokenized stream. Neither recorder gets access
//! to the live reference deltas while measuring the resolved arguments.

use super::{Arg, DRAWS, LIMIT, MAGIC, Slot};
use crate::draw::Sent;
use std::ops::Range;

#[cfg(windows)]
mod device;

const MAX_BYTES: usize = 32 + 4 * LIMIT + DRAWS * LIMIT * 6 + 32;

struct Trace {
    slots: Vec<Slot>,
    rows: Vec<u32>,
    deltas: Vec<[u8; 2]>,
    stride: usize,
    names: usize,
    skip: u64,
    first: u64,
}

fn take<const N: usize>(bytes: &mut &[u8]) -> Result<[u8; N], &'static str> {
    let (data, rest) = bytes
        .split_first_chunk::<N>()
        .ok_or("truncated graphics trace")?;
    *bytes = rest;
    Ok(*data)
}

fn parse(data: &[u8]) -> Result<Trace, &'static str> {
    if !(64..=MAX_BYTES).contains(&data.len()) {
        return Err("bad graphics trace size");
    }
    let (mut bytes, digest) = data.split_at(data.len() - 32);
    if blake3::hash(bytes).as_bytes() != digest || &take(&mut bytes)? != MAGIC {
        return Err("bad graphics trace digest or version");
    }
    let skip = u64::from_le_bytes(take(&mut bytes)?);
    let first = u64::from_le_bytes(take(&mut bytes)?);
    let draws = u32::from_le_bytes(take(&mut bytes)?) as usize;
    let count = u32::from_le_bytes(take(&mut bytes)?) as usize;
    if skip > first || draws != DRAWS || !(3..=LIMIT).contains(&count) {
        return Err("invalid graphics trace header");
    }
    let mut slots = Vec::with_capacity(count);
    let (mut mask, mut cost, mut stride) = (0u64, 0, 0);
    for _ in 0..count {
        let [kind, param, width, reserved] = take(&mut bytes)?;
        let kind = match kind {
            1 => Arg::Srv,
            2 => Arg::Cbv,
            3 => Arg::Uav,
            4 => Arg::Table,
            5 => Arg::Constants,
            _ => return Err("unknown graphics root argument"),
        };
        let slot = Slot { kind, param, width };
        cost += slot.cost();
        if param as usize >= count
            || mask & (1 << param) != 0
            || cost > LIMIT
            || reserved != 0
            || width == 0
            || (kind != Arg::Constants && width != 1)
        {
            return Err("invalid graphics root signature");
        }
        mask |= 1 << param;
        stride += width as usize;
        slots.push(slot);
    }
    if !slots.iter().any(|s| s.kind == Arg::Constants)
        || !slots.iter().any(|s| s.kind == Arg::Table)
        || !slots
            .iter()
            .any(|s| matches!(s.kind, Arg::Cbv | Arg::Srv | Arg::Uav))
        || bytes.len() != draws * (2 * count + 4 * stride)
    {
        return Err("incomplete graphics root workload");
    }
    let mut names = Vec::new();
    let mut rows = Vec::new();
    let mut deltas = Vec::new();
    for _ in 0..draws {
        for slot in &slots {
            deltas.push(take(&mut bytes)?);
            for _ in 0..slot.width {
                let value = u32::from_le_bytes(take(&mut bytes)?);
                if slot.kind != Arg::Constants {
                    let id = value as usize;
                    if id == names.len() + 1 {
                        names.push(slot.kind);
                    } else if id == 0 || names.get(id - 1) != Some(&slot.kind) {
                        return Err("invalid graphics resource token");
                    }
                }
                rows.push(value);
            }
        }
    }
    let trace = Trace {
        slots,
        rows,
        deltas,
        stride,
        names: names.len(),
        skip,
        first,
    };
    trace.verify()?;
    Ok(trace)
}

/// Independently track one fixed signature. Agreement is tested against
/// the live spans and a row-by-row oracle before recording either list.
struct Native {
    known: u64,
    views: [u64; LIMIT],
    constants: [u32; LIMIT],
}

impl Native {
    fn new() -> Self {
        Self {
            known: 0,
            views: [0; LIMIT],
            constants: [0; LIMIT],
        }
    }

    #[inline]
    fn view(&mut self, param: usize, value: u64) -> bool {
        let bit = 1u64 << param;
        if self.known & bit != 0 && self.views[param] == value {
            return false;
        }
        self.known |= bit;
        self.views[param] = value;
        true
    }

    #[inline]
    fn words(&mut self, param: usize, base: usize, input: &[u32]) -> Option<Range<usize>> {
        let bit = 1u64 << param;
        let prev = &mut self.constants[base..base + input.len()];
        let (mut lo, mut hi) = (0, input.len());
        if self.known & bit != 0 {
            while lo < hi && input[lo] == prev[lo] {
                lo += 1;
            }
            if lo == hi {
                return None;
            }
            while prev[hi - 1] == input[hi - 1] {
                hi -= 1;
            }
        }
        self.known |= bit;
        prev[lo..hi].copy_from_slice(&input[lo..hi]);
        Some(lo..hi)
    }
}

fn span(range: Option<Range<usize>>) -> [u8; 2] {
    range.map_or([0; 2], |r| [r.start as u8, r.len() as u8])
}

impl Trace {
    fn verify(&self) -> Result<(), &'static str> {
        let mut sent = Sent::default();
        sent.begin(false);
        let mut native = Native::new();
        for (draw, row) in self.rows.chunks_exact(self.stride).enumerate() {
            let mut base = 0;
            for (i, slot) in self.slots.iter().enumerate() {
                let end = base + slot.width as usize;
                let values = &row[base..end];
                let param = slot.param as usize;
                let (production, reference) = if slot.kind == Arg::Constants {
                    (
                        span(sent.args[0].changed_words(param as u32, values)),
                        span(native.words(param, base, values)),
                    )
                } else {
                    let token = values[0] as u64;
                    (
                        [0, sent.args[0].change(param as u32, slot.kind, token) as u8],
                        [0, native.view(param, token) as u8],
                    )
                };
                let mut delta = [0; 2];
                for (j, &value) in values.iter().enumerate() {
                    if draw == 0 || self.rows[(draw - 1) * self.stride + base + j] != value {
                        if delta[1] == 0 {
                            delta[0] = j as u8;
                        }
                        delta[1] = j as u8 - delta[0] + 1;
                    }
                }
                if [
                    production,
                    reference,
                    self.deltas[draw * self.slots.len() + i],
                ] != [delta; 3]
                {
                    return Err("live, production or native graphics root delta mismatch");
                }
                base = end;
            }
        }
        Ok(())
    }
}

fn sample() -> Vec<u8> {
    let mut p = super::Probe::new(1, 20);
    for draw in 0..DRAWS {
        assert!(draw == 0 || p.resume(1));
        p.view(2, Arg::Srv, (draw % 3) as u64, true);
        p.view(0, Arg::Table, 123, draw == 0);
        let range = if draw == 0 { 0..3 } else { 1..2 };
        p.words(1, &[10, draw as u32, 12], Some(&range));
        assert_eq!(p.complete(), draw + 1 == DRAWS);
    }
    p.encode(12)
}

#[test]
fn validates_live_ranges_and_resource_identity() {
    let bytes = sample();
    let t = parse(&bytes).unwrap();
    assert_eq!((t.names, t.stride, t.skip, t.first), (4, 5, 12, 20));
    for len in [0, 32, 63, bytes.len() - 1] {
        assert!(parse(&bytes[..len]).is_err());
    }
    for (at, value) in [
        (0, 0),
        (24, 31),
        (32, 99),
        (33, 0),
        (34, 3),
        (35, 1),
        (42, 61),
        (45, 0),
        (46, 0),
        (52, 1),
        (56, 3),
    ] {
        let mut edited = bytes[..bytes.len() - 32].to_vec();
        edited[at] = value;
        edited.extend(blake3::hash(&edited).as_bytes());
        assert!(parse(&edited).is_err(), "accepted edit to byte {at}");
    }
}

#[test]
fn rejects_interrupted_or_inconsistent_signatures() {
    let mut p = super::Probe::new(1, 0);
    assert!(!p.resume(1));
    p.view(0, Arg::Srv, 123, true);
    p.view(0, Arg::Table, 456, true);
    assert!(!p.complete());
    assert!(!p.resume(1));
    let mut stable = super::Probe::new(10, 0);
    stable.view(0, Arg::Srv, 1, true);
    stable.view(1, Arg::Table, 2, true);
    stable.words(2, &[0; 3], Some(&(0..3)));
    assert!(!stable.complete());
    assert!(!stable.resume(11));
    assert!(stable.resume(10));
    stable.view(0, Arg::Cbv, 1, false);
    assert!(!stable.complete());
    assert!(!stable.valid);
}
