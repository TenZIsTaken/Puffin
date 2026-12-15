//! Experimental replay-only alternative. Map each word to its class by
//! position in the layout. The two blocks overlap for non-power-of-two
//! lengths, assigning the same value wherever they meet. This gives the
//! compiler fixed vector widths without reading any padding past a run.

use super::super::{CLASS_SHIFT, Layout, append_valid_entries};

#[inline]
pub(super) fn decode(header: Layout, words: &[[u8; 4]], out: &mut Vec<u32>) -> u32 {
    match words.len() {
        0 => u32::from(header.count),
        1 => append::<1>(header, words, out),
        2..=3 => append::<2>(header, words, out),
        4..=7 => append::<4>(header, words, out),
        8..=16 => append::<8>(header, words, out),
        17..=32 => append::<16>(header, words, out),
        _ => append::<0>(header, words, out),
    }
}

#[inline(always)]
fn append<const WIDTH: usize>(header: Layout, words: &[[u8; 4]], out: &mut Vec<u32>) -> u32 {
    let count = u32::from(header.count);
    let runs = header.runs();
    let [srv, uav, _] = runs;
    let entry = |i: usize, word: [u8; 4]| {
        let slot = u32::from_le_bytes(word) >> 16 & 0x3ff;
        let class = u32::from(i as u32 >= srv as u32) + u32::from(i as u32 >= (srv + uav) as u32);
        (slot, slot | (class << CLASS_SHIFT))
    };
    let n = words.len();
    let start = out.len();
    out.reserve(n);
    let spare = &mut out.spare_capacity_mut()[..n];
    let mut highest = 0;
    if WIDTH == 0 {
        for (i, (&word, dest)) in words.iter().zip(spare).enumerate() {
            let (slot, item) = entry(i, word);
            dest.write(item);
            highest = highest.max(slot);
        }
    } else {
        assert!((WIDTH..=2 * WIDTH).contains(&n));
        for base in [0, n - WIDTH] {
            let src = &words[base..][..WIDTH];
            let dst = &mut spare[base..][..WIDTH];
            for i in 0..WIDTH {
                let (slot, item) = entry(base + i, src[i]);
                dst[i].write(item);
                highest = highest.max(slot);
            }
        }
    }
    if highest < count {
        // SAFETY: both slices span n words. For a block of width w the
        // selected range guarantees w <= n <= 2*w. The prefix and suffix
        // therefore cover all n reserved slots. The scalar loop writes all n.
        unsafe { out.set_len(start + n) };
    } else {
        append_valid_entries(words, count, runs, out);
    }
    count
}
