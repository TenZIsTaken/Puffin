// Adapted from mathiash98/vodka-macos f1fa732 (GPL-3.0). See docs/macos.md.
//! A stand-in title (see `Cargo.toml`). Run by the layer
//! (`./start-macos.sh smoke`) it must print
//! `stand-in title: ok`; each line before says what one part did.
//!
//! 1. AVX masked stores and `vcvtps2ph` into write-watched memory, each
//!    beginning in a page already written and ending in one not yet written:
//!    the write faults Rosetta 2 cannot resume those stores after
//!    (`larp-loader` `masked`). Run without the layer on a Mac, the program
//!    stops here in Rosetta.
//! 2. The console processor's instructions the host may lack, which the
//!    layer does in software from the illegal-instruction exception
//!    (`larp-loader` `console_insn`): `clzero`, alone and in the title's
//!    zeroing loop, and `rdpru`; with the time one such exception takes.

use std::arch::asm;
use std::arch::x86_64::{_mm256_set1_epi32, _mm256_set1_ps};
use std::ffi::c_void;
use std::time::Instant;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(at: *const c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    fn GetWriteWatch(
        flags: u32,
        base: *const c_void,
        size: usize,
        found: *mut *mut c_void,
        count: *mut usize,
        granularity: *mut u32,
    ) -> u32;
}

const PAGE: usize = 4096;
const MEM_COMMIT_RESERVE: u32 = 0x3000;
const MEM_WRITE_WATCH: u32 = 0x0020_0000;
const PAGE_READWRITE: u32 = 4;

/// Four stores, each 12 bytes before a page boundary (the last inside its
/// page: `vcvtps2ph` needs no boundary).
#[inline(never)]
#[target_feature(enable = "avx2,f16c")]
unsafe fn stores(at: *mut u8) {
    // SAFETY: the caller's memory, eight pages from `at`'s page on.
    unsafe {
        asm!(
            "vpcmpeqd ymm1, ymm1, ymm1",
            "vpmaskmovd ymmword ptr [{0}], ymm1, ymm0",
            "vmaskmovps xmmword ptr [{0} + 0x2000], xmm1, xmm0",
            "vpmaskmovq ymmword ptr [{0} + 0x4000], ymm1, ymm0",
            "vmaskmovpd xmmword ptr [{0} + 0x6000], xmm1, xmm0",
            "vcvtps2ph xmmword ptr [{0} + 0x7040], ymm2, 0",
            in(reg) at,
            in("ymm0") _mm256_set1_epi32(0x1234_5678),
            out("ymm1") _,
            in("ymm2") _mm256_set1_ps(1.5),
        );
    }
}

fn watched_stores() -> bool {
    // SAFETY: memory of our own, asked for and checked here.
    unsafe {
        let base = VirtualAlloc(std::ptr::null(), 10 * PAGE, MEM_COMMIT_RESERVE | MEM_WRITE_WATCH, PAGE_READWRITE)
            .cast::<u8>();
        assert!(!base.is_null(), "no write-watched memory");
        // Every second page written, so each store begins in a written page
        // and ends in a watched one; then the watch is reset.
        for page in (0..10).step_by(2) {
            base.add(page * PAGE).write_volatile(1);
        }
        let mut found = [std::ptr::null_mut::<c_void>(); 16];
        let (mut count, mut granularity) = (found.len(), 0u32);
        assert_eq!(GetWriteWatch(1, base.cast(), 10 * PAGE, found.as_mut_ptr(), &mut count, &mut granularity), 0);
        let at = base.add(PAGE - 12);
        stores(at);
        let (mut count, mut granularity) = (found.len(), 0u32);
        GetWriteWatch(0, base.cast(), 10 * PAGE, found.as_mut_ptr(), &mut count, &mut granularity);
        let dword = |offset: usize| at.add(offset).cast::<u32>().read_unaligned();
        let ok = [0usize, 28, 0x2000, 0x2000 + 12, 0x4000, 0x4000 + 28, 0x6000, 0x6000 + 12]
            .iter()
            .all(|&offset| dword(offset) == 0x1234_5678)
            && at.add(0x7040).cast::<u64>().read_unaligned() == 0x3e00_3e00_3e00_3e00
            && at.add(0x7048).cast::<u64>().read_unaligned() == 0x3e00_3e00_3e00_3e00;
        println!(
            "stand-in title: masked stores into watched memory {}, {count} pages written",
            if ok { "stored what they should" } else { "STORED SOMETHING ELSE" }
        );
        ok && count == 9
    }
}

/// One `clzero` of the 64-byte line at `line`.
#[inline(never)]
unsafe fn clzero(line: *mut u8) {
    // SAFETY: the caller's line.
    unsafe { asm!("clzero", in("rax") line) };
}

/// The title's zeroing loop over `[from, to)`: one exception for all of it.
#[inline(never)]
unsafe fn zero_loop(from: *mut u8, to: *mut u8) {
    // SAFETY: the caller's lines.
    unsafe {
        asm!(
            "2:",
            "clzero",
            "add rax, 0x40",
            "cmp rax, {limit}",
            "jb 2b",
            inout("rax") from => _,
            limit = in(reg) to,
        );
    }
}

fn console_instructions() -> bool {
    let mut block = vec![0xa5u8; 64 * 1024 + 64];
    let first = block.as_mut_ptr().wrapping_add(block.as_ptr().align_offset(64));
    // SAFETY: lines inside `block`.
    unsafe {
        clzero(first);
        let one = block[first as usize - block.as_ptr() as usize..][..64].iter().all(|&b| b == 0);
        let lines = 1000;
        let began = Instant::now();
        for i in 0..lines {
            clzero(first.add(64 * (i % 1000)));
        }
        let each = began.elapsed().as_secs_f64() * 1e6 / lines as f64;
        block.fill(0xa5);
        let first = block.as_mut_ptr().wrapping_add(block.as_ptr().align_offset(64));
        let loops = 200;
        let began = Instant::now();
        for _ in 0..loops {
            zero_loop(first, first.add(64 * 1000));
        }
        let each_loop = began.elapsed().as_secs_f64() * 1e6 / f64::from(loops);
        let start = first as usize - block.as_ptr() as usize;
        let all = block[start..start + 64 * 1000].iter().all(|&b| b == 0) && block[start + 64 * 1000] == 0xa5;
        // rdpru with ecx 1 (APERF): a count that goes up.
        let (mut low, mut high): (u32, u32);
        asm!("rdpru", in("ecx") 1u32, out("eax") low, out("edx") high);
        let a = u64::from(high) << 32 | u64::from(low);
        std::thread::sleep(std::time::Duration::from_millis(2));
        asm!("rdpru", in("ecx") 1u32, out("eax") low, out("edx") high);
        let b = u64::from(high) << 32 | u64::from(low);
        println!(
            "stand-in title: clzero {} ({each:.1} us each), its loop over 1000 lines {} ({each_loop:.1} us a loop), rdpru {}",
            if one { "zeroed its line" } else { "LEFT ITS LINE" },
            if all { "zeroed them and no more" } else { "ZEROED SOMETHING ELSE" },
            if b > a { "counts" } else { "DOES NOT COUNT" },
        );
        one && all && b > a
    }
}

fn main() {
    let stores = watched_stores();
    let instructions = console_instructions();
    // A thread of the title's own, as its workers are made.
    let thread = std::thread::spawn(|| 6 * 7).join().ok() == Some(42);
    if stores && instructions && thread {
        println!("stand-in title: ok");
    } else {
        println!("stand-in title: FAILED (stores {stores}, instructions {instructions}, thread {thread})");
        std::process::exit(1);
    }
}
