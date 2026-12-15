//! A native engine can bake the ordered binding list into each immutable
//! layout. Compare the cost of materializing an editable list from that
//! representation with decoding it from the title layout on each build.
//! Both paths see the same compact stream of layout IDs. Never use captured
//! outputs to identify, compile or materialize a plan.

use super::{CALLS, Call, Layout, Trace, decode, paired, percentile};
use std::collections::HashMap;
use std::hint::black_box;
use std::time::Instant;

struct Plan {
    header: Layout,
    source: Box<[[u8; 4]]>,
    baked: Box<[u32]>,
}

impl Plan {
    fn compile(header: Layout, words: &[[u8; 4]]) -> Self {
        // Independent implementation of the wire contract. Bytes 2 and 3
        // contain the little-endian 10-bit slot. The first two fields are
        // SRV counts, the next two UAV counts, and the final field CBVs.
        let [a, b, c, d, _] = header.sizes.map(usize::from);
        let mut baked = Vec::with_capacity(words.len());
        for (i, &[_, _, lo, hi]) in words.iter().enumerate() {
            let slot = u16::from_le_bytes([lo, hi & 3]);
            if slot < header.count {
                let class = u32::from(i >= a + b) + u32::from(i >= a + b + c + d);
                baked.push((class << 16) | u32::from(slot));
            }
        }
        Self {
            header,
            source: words.into(),
            baked: baked.into_boxed_slice(),
        }
    }

    #[inline]
    fn materialize<const NATIVE: bool>(&self, out: &mut Vec<u32>) -> u32 {
        out.clear();
        if NATIVE {
            out.extend_from_slice(&self.baked);
            u32::from(self.header.count)
        } else {
            decode(self.header, &self.source, out)
        }
    }
}

struct Workload {
    plans: Vec<Plan>,
    ids: Vec<usize>,
    // Number of calls with 0, 1, 2, 3, 4, 5..8, 9..16, or 17+ input words.
    lengths: [usize; 8],
}

impl Workload {
    fn new(calls: &[Call<'_>]) -> Self {
        let mut plans = Vec::new();
        let mut ids = Vec::with_capacity(calls.len());
        let mut lengths = [0; 8];
        let mut index = HashMap::new();
        for call in calls {
            let key = (call.header.count, call.header.sizes, call.words);
            ids.push(*index.entry(key).or_insert_with(|| {
                plans.push(Plan::compile(call.header, call.words));
                plans.len() - 1
            }));
            lengths[match call.words.len() {
                n @ 0..=4 => n,
                5..=8 => 5,
                9..=16 => 6,
                _ => 7,
            }] += 1;
        }
        Self {
            plans,
            ids,
            lengths,
        }
    }

    fn verify(&self, calls: &[Call<'_>], scratch: &mut Vec<u32>) -> Result<(), String> {
        if self.ids.len() != calls.len() {
            return Err("incomplete table workload".into());
        }
        for (i, (&id, call)) in self.ids.iter().zip(calls).enumerate() {
            let plan = &self.plans[id];
            for (label, materialize) in [
                (
                    "native",
                    Plan::materialize::<true> as fn(&Plan, &mut Vec<u32>) -> u32,
                ),
                ("Puffin", Plan::materialize::<false>),
            ] {
                let count = materialize(plan, scratch);
                if count != u32::from(call.header.count)
                    || !scratch.iter().map(|v| v.to_le_bytes()).eq(call
                        .expected
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .copied())
                {
                    return Err(format!("{label} output mismatch at call {i}"));
                }
            }
        }
        Ok(())
    }

    // Keep the variant branch outside the timed loop. The live consumer
    // mutates the entries, so each call must produce its own writable list.
    fn batch<const NATIVE: bool>(&self, scratch: &mut Vec<u32>) {
        for &id in &self.ids {
            black_box(self.plans[id].materialize::<NATIVE>(scratch));
            black_box(scratch.as_slice());
        }
    }

    fn phase(
        &self,
        blocks: usize,
        passes: usize,
        ab: bool,
        scratch: &mut Vec<u32>,
    ) -> Result<Phase, String> {
        let capacity = scratch.capacity();
        let mut wall_ns = Vec::with_capacity(blocks * 4);
        let mut cycles = Vec::with_capacity(blocks * 4);
        for block in 0..blocks {
            for slot in 0..4 {
                let native = !ab || (block % 2 == 0) == matches!(slot, 0 | 3);
                let before = thread_cycles();
                let start = Instant::now();
                if native {
                    for _ in 0..passes {
                        self.batch::<true>(scratch);
                    }
                } else {
                    for _ in 0..passes {
                        self.batch::<false>(scratch);
                    }
                }
                let ns = start.elapsed().as_nanos() as u64;
                let after = thread_cycles();
                if ns == 0 || scratch.capacity() != capacity {
                    return Err("invalid timing or scratch grew after warmup".into());
                }
                wall_ns.push(ns);
                if let Some(delta) = before
                    .and_then(|v| after?.checked_sub(v))
                    .filter(|n| *n > 0)
                {
                    cycles.push(delta);
                }
            }
        }
        Ok(Phase { wall_ns, cycles })
    }
}

#[cfg(windows)]
fn thread_cycles() -> Option<u64> {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::GetCurrentThread;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
    }
    let mut cycles = 0;
    // SAFETY: the synchronous query uses this thread and a writable output.
    let ok = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) };
    (ok != 0).then_some(cycles)
}

#[cfg(not(windows))]
fn thread_cycles() -> Option<u64> {
    None
}

struct Phase {
    wall_ns: Vec<u64>,
    cycles: Vec<u64>,
}

impl Phase {
    fn report(&self) -> String {
        let changes = paired(&self.wall_ns);
        let mut abs: Vec<_> = changes.iter().map(|n| n.abs()).collect();
        abs.sort_by(f64::total_cmp);
        let p95 = abs[(95 * abs.len()).div_ceil(100) - 1];
        let cycles = if self.cycles.len() == self.wall_ns.len() {
            format!("{:?}", self.cycles)
        } else {
            "null".into()
        };
        format!(
            r#"{{"wall_ns":{:?}, "thread_cycles":{cycles}, "paired_change_pct":{changes:?}, "p95_abs_change_pct":{p95}}}"#,
            self.wall_ns,
        )
    }
}

fn quantiles(samples: &mut [u64]) -> [u64; 3] {
    samples.sort_unstable();
    [50, 95, 99].map(|pct| percentile(samples, pct))
}

pub(super) fn compare(trace: &Trace<'_>, blocks: usize, passes: usize) -> Result<String, String> {
    let decoder = super::decoder_label()?;
    if !(1..=32).contains(&passes) {
        return Err("use 1..=32 trace passes per batch".into());
    }
    let [calls] = trace.groups.as_slice() else {
        return Err("use --workers 1 for the native comparison".into());
    };
    let start = Instant::now();
    let workload = Workload::new(calls);
    let setup_ns = start.elapsed().as_nanos();
    let mut scratch = Vec::new();
    workload.verify(calls, &mut scratch)?;
    for _ in 0..8 {
        workload.batch::<true>(&mut scratch);
        workload.batch::<false>(&mut scratch);
    }
    let aa = workload.phase(blocks, passes, false, &mut scratch)?;
    let ab = workload.phase(blocks, passes, true, &mut scratch)?;
    workload.verify(calls, &mut scratch)?;
    let exe = std::env::current_exe()
        .and_then(std::fs::File::open)
        .map_err(|e| e.to_string())?;
    let binary = blake3::Hasher::new()
        .update_reader(exe)
        .map_err(|e| e.to_string())?
        .finalize();
    let mut native = Vec::new();
    let mut puffin = Vec::new();
    for (i, b) in ab.wall_ns.chunks_exact(4).enumerate() {
        let (outer, inner) = if i % 2 == 0 {
            (&mut native, &mut puffin)
        } else {
            (&mut puffin, &mut native)
        };
        outer.extend([b[0], b[3]]);
        inner.extend([b[1], b[2]]);
    }
    let entries: usize = workload.plans.iter().map(|p| p.baked.len()).sum();
    Ok(format!(
        r#"{{
  "scope":"Single-thread editable binding list materialization only. No title, GPU or FPS inference.",
  "binary_blake3":"{binary}",
  "decoder":"{decoder}",
  "capture_hash":"{}", "skipped_calls":{}, "passes_per_batch":{passes}, "calls_per_batch":{}, "persistent_calls":{},
  "entries_per_batch":{}, "captured_threads":{}, "workers":1,
  "unique_input_layouts":{}, "baked_entry_bytes":{}, "setup_ns":{setup_ns},
  "input_word_bins":["0","1","2","3","4","5-8","9-16","17+"], "calls_by_input_words":{:?},
  "exact_preflight_and_postflight":true, "scratch_growths_timed":0,
  "a":"native baked layout", "b":"Puffin decode", "order":"alternating ABBA BAAB", "blocks_per_phase":{blocks},
  "aa":{},
  "ab":{},
  "ab_native_batch_p50_p95_p99_ns":{:?}, "ab_puffin_batch_p50_p95_p99_ns":{:?}
}}
"#,
        trace.hash,
        trace.after,
        CALLS as usize * passes,
        trace.persistent * passes,
        trace.entries * passes,
        trace.lanes,
        workload.plans.len(),
        entries * 4,
        workload.lengths.map(|n| n * passes),
        aa.report(),
        ab.report(),
        quantiles(&mut native),
        quantiles(&mut puffin),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_decoder_preserves_order_values_and_prefix_across_widths() {
        use super::super::blocks;
        let mut out = vec![0xabcdef];
        for n in 0..=33u8 {
            for pattern in 0..4 {
                let words: Vec<_> = (0..u32::from(n))
                    .map(|i| {
                        let slot = match pattern {
                            0 => i,
                            1 => {
                                if i == u32::from(n / 2) {
                                    i + 1
                                } else {
                                    i
                                }
                            }
                            2 => i % 3,
                            _ => i * 73 + 123,
                        };
                        ((slot << 16) | 0xfc00_aaaa).to_le_bytes()
                    })
                    .collect();
                for a in 0..=n {
                    for b in 0..=n - a {
                        for count in [0, u16::from(n), 1024] {
                            let sizes = [a / 2, a - a / 2, b / 2, b - b / 2, n - a - b];
                            let header = Layout { count, sizes };
                            let plan = Plan::compile(header, &words);
                            out.truncate(1);
                            assert_eq!(blocks::decode(header, &words, &mut out), u32::from(count));
                            assert_eq!(out[0], 0xabcdef);
                            assert_eq!(&out[1..], &*plan.baked);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn compiler_handles_classes_duplicates_and_invalid_indices() {
        let header = Layout {
            count: 513,
            sizes: [1, 1, 1, 1, 2],
        };
        let words = [512_u32, 512, 1, 513, 1023, 0].map(|v| (v << 16).to_le_bytes());
        let plan = Plan::compile(header, &words);
        assert_eq!(*plan.baked, [512, 512, 0x10001, 0x20000]);
        for n in [0, 1, 3, 512, 513, 1023, 1024, u16::MAX] {
            let plan = Plan::compile(Layout { count: n, ..header }, &words);
            let mut from_source = vec![u32::MAX];
            let mut baked = vec![u32::MAX];
            assert_eq!(plan.materialize::<false>(&mut from_source), u32::from(n));
            assert_eq!(plan.materialize::<true>(&mut baked), u32::from(n));
            assert_eq!(from_source, baked);
        }
    }

    #[test]
    fn identity_depends_only_on_inputs_and_checks_every_reference() {
        let header = Layout {
            count: 7,
            sizes: [0, 1, 0, 0, 0],
        };
        let words = [0x0002_0000u32.to_le_bytes()];
        let expected = 2_u32.to_le_bytes();
        let srv = || Call {
            header,
            words: &words,
            expected: &expected,
        };
        let uav = 0x10002_u32.to_le_bytes();
        let mut calls = [
            srv(),
            Call {
                header: Layout {
                    sizes: [0, 0, 0, 1, 0],
                    ..header
                },
                expected: &uav,
                ..srv()
            },
            Call {
                header: Layout { count: 6, ..header },
                ..srv()
            },
            srv(),
        ];
        let workload = Workload::new(&calls);
        assert_eq!(workload.ids, [0, 1, 2, 0]);
        assert!(workload.verify(&calls, &mut Vec::new()).is_ok());
        calls[3].expected = &uav;
        let wrong = Workload::new(&calls);
        assert_eq!(wrong.ids, workload.ids);
        assert_eq!(
            wrong.verify(&calls, &mut Vec::new()).unwrap_err(),
            "native output mismatch at call 3"
        );
        assert!(workload.verify(&calls[..3], &mut Vec::new()).is_err());
    }
}
