//! LARP_THIN_PACKED=1. Record the root argument directly in the form
//! needed by State. A header still names exactly one call, with its true
//! payload length above bit 15. This keeps Commands, upload ownership,
//! CLOSE, and the 64-call poll independent of the representation.
//!
//! The low byte selects a typed operation and compute/graphics. The high
//! byte of the opcode is its slot. All other operands retain their full
//! precision. Slots outside this range use the ordinary encoding. Neither
//! side caches previous arguments or predicts a recording's shape.

use super::{
    COMPUTE_CONSTANTS, Commands, GRAPHICS_CONSTANTS, Plain, ROOT_VIEW, TABLE, plans::Setters, work,
};

pub(super) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("LARP_THIN_PACKED").is_some_and(|v| v == "1")
            && !crate::host::on_wine()
            && !larp_tracy::fine()
            && [
                "LARP_THIN_TRACE",
                "LARP_ROOT_PACKET_CAPTURE",
                "LARP_ROOT_REPLAY_CAPTURE",
                "LARP_MESH_BATCH_CENSUS",
            ]
            .iter()
            .all(|key| std::env::var_os(key).is_none())
    })
}

// Bit 0 selects compute. Bit 3 means a second word was removed. Ordinary
// stream opcodes never enter this range, including the reserved methods.
const VIEW: u64 = 0x80;
const SIZED: u64 = 0x82;
const NOTED: u64 = 0x84;
const BLOCK: u64 = 0x86;
const CONSTANT: u64 = 0x88;
const HANDLE: u64 = 0x8a;
const UNSIZED: u64 = 0x8c;
const _: () = assert!(super::after(21) < VIEW);

#[inline(always)]
pub(super) fn is_setter(op: u64) -> bool {
    (VIEW..=UNSIZED).contains(&(op & 0xfe))
}

#[inline(always)]
pub(super) fn saving(op: u64) -> u16 {
    1 + ((op >> 3) & 1) as u16
}

/// Only plain root calls reach these cases. The caller has already
/// reported the original operation to the producer-side PSO predictor.
#[inline(always)]
pub(super) fn write(words: &mut Vec<u64>, meter: &mut work::Meter, op: u64, args: &[u64]) -> bool {
    let (kind, slot, compute, value, extra) = match (op, args) {
        (TABLE, &[meta, handle, layout]) if meta as u32 <= 3 => {
            let noted = meta & 2 != 0;
            (
                if noted { NOTED } else { HANDLE },
                meta >> 32,
                meta & 1,
                handle,
                layout,
            )
        }
        (ROOT_VIEW, &[meta, address, size]) if meta as u32 <= 1 => (
            if size == 0 { UNSIZED } else { SIZED },
            meta >> 32,
            meta & 1,
            address,
            size,
        ),
        (op, &[slot, address])
            if op == Plain::GRAPHICS_VIEW as u64 || op == Plain::COMPUTE_VIEW as u64 =>
        {
            (
                VIEW,
                slot,
                u64::from(op == Plain::COMPUTE_VIEW as u64),
                address,
                0,
            )
        }
        (op, &[slot, value, offset])
            if (op == Plain::GRAPHICS_CONSTANT as u64 || op == Plain::COMPUTE_CONSTANT as u64)
                && value <= u32::MAX as u64
                && offset <= u32::MAX as u64 =>
        {
            (
                CONSTANT,
                slot,
                u64::from(op == Plain::COMPUTE_CONSTANT as u64),
                value | offset << 32,
                0,
            )
        }
        _ => return false,
    };
    if slot > u8::MAX as u64 {
        return false;
    }
    let tag = kind | slot << 8 | compute;
    if matches!(kind, SIZED | NOTED) {
        words.extend_from_slice(&[tag | 2 << 16, value, extra]);
    } else {
        words.extend_from_slice(&[tag | 1 << 16, value]);
    }
    meter.saved(saving(kind));
    true
}

/// The blob and its padding are copied by the same recorder as before.
#[inline(always)]
pub(super) fn block(op: u64, args: &[u64]) -> Option<(u64, u64)> {
    if !matches!(op, COMPUTE_CONSTANTS | GRAPHICS_CONSTANTS) {
        return None;
    }
    let &[meta, count] = args else { return None };
    let slot = meta as u32;
    if slot > u8::MAX as u32 || count > u32::MAX as u64 {
        return None;
    }
    Some((
        BLOCK | u64::from(slot) << 8 | u64::from(op == COMPUTE_CONSTANTS),
        (meta & !0xffff_ffff) | count,
    ))
}

/// One dispatch for adjacent setters of this kind, even as their slots,
/// graphics/compute sets and payloads change. Guard each complete header
/// before advancing. A payload can itself look exactly like a header.
#[inline(always)]
fn span<const KIND: u64, const WIDTH: usize>(
    sink: &mut impl Setters,
    words: &[u64],
    limit: usize,
) -> usize {
    let mut n = 0;
    for cmd in words.chunks_exact(WIDTH).take(limit) {
        let head = cmd[0];
        if head & !0xff01 != (KIND | ((WIDTH - 1) as u64) << 16) {
            break;
        }
        let compute = head & 1 != 0;
        let slot = u32::from((head >> 8) as u8);
        match KIND {
            VIEW | UNSIZED => sink.view(compute, slot, cmd[1], 0),
            SIZED => sink.view(compute, slot, cmd[1], cmd[2]),
            NOTED => sink.table(compute, slot, cmd[1], Some(cmd[2])),
            HANDLE => sink.table(compute, slot, cmd[1], None),
            CONSTANT => sink.constants(compute, slot, &[cmd[1] as u32], (cmd[1] >> 32) as u32),
            _ => unreachable!(),
        }
        n += 1;
    }
    n
}

/// The first command was already counted and polled by translate. Leave
/// the first ordinary opcode, draw, or next poll to its existing handler.
pub(super) fn run<'a>(
    sink: &mut impl Setters,
    mut words: &'a [u64],
    rest: &mut Commands<'a>,
    calls: &mut u64,
) -> u16 {
    let budget = 64 - (*calls & 63) as usize;
    let mut done = 0;
    let mut saved = 0;
    while done < budget
        && let Some(&head) = words.first()
    {
        let limit = budget - done;
        let kind = head & 0xfe;
        let (n, width) = match kind {
            VIEW => (span::<VIEW, 2>(sink, words, limit), 2),
            UNSIZED => (span::<UNSIZED, 2>(sink, words, limit), 2),
            SIZED => (span::<SIZED, 3>(sink, words, limit), 3),
            NOTED => (span::<NOTED, 3>(sink, words, limit), 3),
            HANDLE => (span::<HANDLE, 2>(sink, words, limit), 2),
            CONSTANT => (span::<CONSTANT, 2>(sink, words, limit), 2),
            BLOCK => {
                let width = 1 + (head >> 16) as usize;
                let cmd = &words[..width];
                let meta = cmd[1];
                let values = super::at_slice::<u32>(cmd, 2, meta as u32 as usize);
                sink.constants(
                    head & 1 != 0,
                    u32::from((head >> 8) as u8),
                    values,
                    (meta >> 32) as u32,
                );
                (1, width)
            }
            _ => break,
        };
        // Private, producer-built streams have a complete typed command
        // here, and the command count never exceeds one poll interval.
        assert!(n != 0);
        saved += saving(kind) * n as u16;
        done += n;
        words = &words[n * width..];
    }
    *calls += (done - 1) as u64;
    rest.0 = words;
    saved
}

#[cfg(test)]
mod tests;
