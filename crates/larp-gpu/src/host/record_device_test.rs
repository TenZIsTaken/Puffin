//! Synthetic GPU address and lifetime check. Run alone on native Windows.
//! The private direct queue never submits title work, uses host queues,
//! or borrows public fences. Only test-owned resources enter its commands.
//! This covers the record writer and root CBV reads. Mesh shader linkage
//! requires a separate check.

use super::{
    Host, HostList, SCRATCH_FIRST, compile, hardware_adapter, offline_host, root_param_descriptor,
    root_signature_from_params, transition,
};
use crate::hostmem::Pool;
use crate::pipeline::host::draw_record::{Publication, test_write};
use std::collections::HashSet;
use std::sync::mpsc;
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, s};

const WORDS: usize = 64;
const STRIDE: usize = WORDS * 4;
const COUNT: usize = 512;
const LIST_LIMIT: usize = (4 << 20) / STRIDE;
const OUTPUT: usize = (COUNT + 2) * WORDS;
const BYTES: u64 = OUTPUT as u64 * 4;
const GUARD: u32 = 0x5a5a_5a5a;

const SHADER: &str = r#"
cbuffer Payload : register(b0) { uint4 words[16]; };
RWByteAddressBuffer result : register(u0);
[numthreads(16,1,1)]
void main(uint i : SV_GroupIndex) { result.Store4(i * 16, words[i]); }
"#;

struct Queue {
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    point: u64,
}

// Terminate the isolated process on an uncertain fence. Never unwind a
// pending list, release a live mapping or close an event still registered
// with D3D12. The watchdog also bounds a hung Signal or driver call.
struct Pending(bool);

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.0 {
            std::process::exit(125);
        }
    }
}

impl Queue {
    fn new(host: &Host) -> Self {
        // SAFETY: fresh private objects on the command lists' own device.
        unsafe {
            Self {
                queue: host
                    .device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                        ..Default::default()
                    })
                    .unwrap(),
                fence: host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap(),
                point: 0,
            }
        }
    }

    fn run(&mut self, host: &Host, list: &HostList) {
        let native: ID3D12CommandList = list.list.cast().unwrap();
        self.point += 1;
        // SAFETY: one private event per fence point, no GPU waits.
        let event = unsafe { CreateEventW(None, false, false, None) }.unwrap();
        let (stop, receiver) = mpsc::channel::<()>();
        let watchdog = std::thread::spawn(move || {
            if receiver.recv_timeout(Duration::from_secs(8)).is_err() {
                std::process::exit(124);
            }
        });
        let mut pending = Pending(false);
        // SAFETY: closed, previously retired direct list. Caller retains
        // list, allocator, pipeline and all resources through this fence.
        unsafe {
            self.queue.ExecuteCommandLists(&[Some(native)]);
            self.queue.Signal(&self.fence, self.point).unwrap();
            self.fence.SetEventOnCompletion(self.point, event).unwrap();
            assert_eq!(WaitForSingleObject(event, 4000), WAIT_OBJECT_0);
            host.device.GetDeviceRemovedReason().unwrap();
            assert_eq!(self.fence.GetCompletedValue(), self.point);
            pending.0 = true;
            CloseHandle(event).unwrap();
        }
        stop.send(()).unwrap();
        watchdog.join().unwrap();
    }
}

struct Oracle {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    out: ID3D12Resource,
    back: ID3D12Resource,
    _source: ID3D12Resource,
    poison: HostList,
}

impl Oracle {
    fn new(host: &Host) -> Self {
        let root = root_signature_from_params(
            &host.device,
            &[
                root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_CBV, 0),
                root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            ],
        )
        .unwrap();
        let cs = compile(SHADER, s!("main"), s!("cs_5_1")).unwrap();
        // SAFETY: borrowed root signature and shader bytes outlive creation.
        let pipeline = unsafe {
            host.device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: cs.as_ptr().cast(),
                        BytecodeLength: cs.len(),
                    },
                    ..Default::default()
                })
                .unwrap()
        };
        let out = host.uav_buffer(Pool::Bind, BYTES).unwrap();
        let back = host.read_back_buffer(Pool::ReadBack, BYTES).unwrap();
        let (source, ptr) = host.upload_buffer(Pool::Upload, BYTES).unwrap();
        assert!(!ptr.is_null());
        let poison = host.new_list().unwrap();
        // SAFETY: initialize the entire private upload once. Restore both
        // output and readback before every pass, including the exact rerun.
        unsafe {
            ptr.write_bytes(0x5a, BYTES as usize);
            poison.list.ResourceBarrier(&[transition(
                &out,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
            poison.list.CopyBufferRegion(&out, 0, &source, 0, BYTES);
            Self::to_cpu(&poison, &out, &back, D3D12_RESOURCE_STATE_COPY_DEST);
        }
        poison.note_gpu_work();
        poison.close();
        Self {
            root,
            pipeline,
            out,
            back,
            _source: source,
            poison,
        }
    }

    unsafe fn to_cpu(
        list: &HostList,
        out: &ID3D12Resource,
        back: &ID3D12Resource,
        before: D3D12_RESOURCE_STATES,
    ) {
        // SAFETY: called on equal-sized test buffers after the indicated
        // output writes. Every pass restores COMMON for the next one.
        unsafe {
            list.list
                .ResourceBarrier(&[transition(out, before, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            list.list.CopyBufferRegion(back, 0, out, 0, BYTES);
            list.list.ResourceBarrier(&[transition(
                out,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            )]);
        }
    }

    fn record(&self, list: &HostList, addresses: &[u64]) {
        assert!((1..=COUNT).contains(&addresses.len()));
        // SAFETY: each b0 points at a complete live 256-byte record. Each
        // dispatch writes a distinct full record, leaving a guard at both
        // ends. No dispatch consumes another dispatch's result.
        unsafe {
            let base = self.out.GetGPUVirtualAddress();
            assert!(base != 0 && base.checked_add(BYTES).is_some());
            list.list.ResourceBarrier(&[transition(
                &self.out,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
            list.list.SetComputeRootSignature(&self.root);
            list.list.SetPipelineState(&self.pipeline);
            for (i, &gpu) in addresses.iter().enumerate() {
                assert!(gpu != 0 && gpu % STRIDE as u64 == 0);
                list.list.SetComputeRootConstantBufferView(0, gpu);
                list.list
                    .SetComputeRootUnorderedAccessView(1, base + ((i + 1) * STRIDE) as u64);
                list.list.Dispatch(1, 1, 1);
            }
            Self::to_cpu(
                list,
                &self.out,
                &self.back,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            );
        }
        list.note_gpu_work();
        list.close();
    }

    fn verify(&self, expected: &[u32]) {
        assert_eq!(expected.len(), OUTPUT);
        // SAFETY: queue fence completed and device removal was checked.
        // Only the readback mapping is inspected, never WC upload memory.
        let bad = unsafe {
            let mut data = std::ptr::null_mut();
            self.back
                .Map(
                    0,
                    Some(&D3D12_RANGE {
                        Begin: 0,
                        End: BYTES as usize,
                    }),
                    Some(&mut data),
                )
                .unwrap();
            assert!(!data.is_null() && data.cast::<u32>().is_aligned());
            let actual = std::slice::from_raw_parts(data.cast::<u32>(), OUTPUT);
            let mismatch = actual.iter().zip(expected).position(|(a, b)| a != b);
            self.back.Unmap(0, Some(&D3D12_RANGE::default()));
            mismatch
        };
        assert_eq!(bad, None, "first bad u32 including guards");
    }

    fn check(&self, host: &Host, queue: &mut Queue, list: &HostList, expected: &[u32]) {
        queue.run(host, &self.poison);
        self.verify(&vec![GUARD; OUTPUT]);
        queue.run(host, list);
        self.verify(expected);
    }
}

fn image(epoch: u32, count: usize) -> Vec<u32> {
    // Odd multiplication permutes the low 24 bits. Every record, every
    // word within one, and every pass that rewrites memory is distinct.
    let mut out = vec![GUARD; OUTPUT];
    for (i, value) in out[WORDS..(count + 1) * WORDS].iter_mut().enumerate() {
        *value = (epoch << 24) | ((i as u32).wrapping_mul(0x009e_3779) & 0x00ff_ffff);
    }
    out
}

fn fill(list: &HostList, expected: &[u32]) -> Vec<u64> {
    let mut addresses = Vec::with_capacity(COUNT);
    assert_eq!(list.scratch_kept(), 0);
    for i in 0..COUNT {
        let words = &expected[(i + 1) * WORDS..(i + 2) * WORDS];
        let gpu = if i % 2 == 0 {
            let (gpu, ptr) = list.record_cut().unwrap();
            assert!(!ptr.is_null() && ptr as usize % STRIDE == 0);
            // SAFETY: one fresh aligned cut, filled entirely before binding.
            unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), ptr.cast(), WORDS) };
            gpu
        } else {
            let split = [4, 16, 32, 60][(i / 2) % 4];
            let mut write = test_write(list, [split as u32, (WORDS - split) as u32]).unwrap();
            assert!(write.append(&words[..split]));
            assert!(write.append(&words[split..]));
            let Publication::Cbv(gpu) = write.finish().unwrap() else {
                panic!("unexpected inline publication");
            };
            gpu
        };
        addresses.push(gpu);
    }
    assert_eq!(
        addresses.iter().copied().collect::<HashSet<_>>().len(),
        COUNT
    );
    // The allocator gives each recording complete, disjoint 64 KiB pages.
    for page in addresses.chunks(256) {
        assert_eq!(page.len(), 256);
        assert!(page.windows(2).all(|p| p[1] == p[0] + STRIDE as u64));
    }
    assert_eq!(list.scratch_kept(), 0);
    addresses
}

// Hold a second recording at its cap across the first list's rerun and
// reset. The last ordinary CBV must still fit the *original* scratch chunk.
fn exhaust(list: &HostList, held: &HashSet<u64>, expected: &[u32]) -> u64 {
    let prefix = SCRATCH_FIRST - STRIDE as u64;
    let (base, data) = list.scratch(prefix).unwrap();
    assert!(base != 0 && !data.is_null());
    let chunk = base..base.checked_add(SCRATCH_FIRST).unwrap();
    assert!(held.iter().all(|gpu| !chunk.contains(gpu)));
    assert_eq!(list.scratch_kept(), SCRATCH_FIRST);
    let mut unique = HashSet::with_capacity(LIST_LIMIT);
    for _ in 0..LIST_LIMIT {
        let (gpu, ptr) = list.record_cut().unwrap();
        assert!(gpu != 0 && gpu % STRIDE as u64 == 0 && !held.contains(&gpu));
        assert!(unique.insert(gpu) && !ptr.is_null() && !chunk.contains(&gpu));
        // SAFETY: only newly reserved private records, never a live CBV.
        unsafe { ptr.write_bytes(0, STRIDE) };
    }
    assert!(list.record_cut().is_none());
    assert!(test_write(list, [32, 32]).is_none());
    let (_, offset, gpu, ptr) = list.scratch_view(STRIDE as u64).unwrap();
    assert_eq!(offset, prefix);
    assert!(gpu == base + prefix && !ptr.is_null() && ptr == data.wrapping_add(prefix as usize));
    assert_eq!(list.scratch_kept(), SCRATCH_FIRST);
    assert!(!held.contains(&gpu) && !unique.contains(&gpu));
    // SAFETY: one full ordinary scratch slice, written once before use.
    unsafe { std::ptr::copy_nonoverlapping(expected[WORDS..].as_ptr(), ptr.cast(), WORDS) };
    gpu
}

#[test]
#[ignore = "isolated native Windows hardware with GPU upload heaps, --exact"]
fn record_cbvs_survive_reexecution_and_refusal() {
    assert!(std::env::args_os().any(|s| s == "--exact"), "run alone");
    assert!(!super::on_wine() && !crate::cardzones::times() && !larp_tracy::ON);
    let host = offline_host().expect("offline D3D12 device");
    assert!(hardware_adapter(&host.nr_adapter().unwrap()));
    assert!(host.card_mapped_supported());
    assert_eq!(crate::cardmem::pressure_level(), 0);
    assert_eq!(super::submissions(), (0, 0));
    println!("adapter={}", super::wait_test_support::adapter_name(host));

    let mut queue = Queue::new(host);
    let oracle = Oracle::new(host);
    let a = host.new_list().unwrap();
    let first = image(1, COUNT);
    let addresses = fill(&a, &first);
    let held = addresses.iter().copied().collect::<HashSet<_>>();
    oracle.record(&a, &addresses);
    oracle.check(host, &mut queue, &a, &first);

    let b = host.new_list().unwrap();
    let scratch = image(2, 1);
    let last = exhaust(&b, &held, &scratch);
    oracle.record(&b, &[last]);
    oracle.check(host, &mut queue, &b, &scratch);
    oracle.check(host, &mut queue, &a, &first);

    // Every execution has a confirmed fence. Only A now gives pages back.
    // Verify the same addresses are usable with completely different data.
    a.reset();
    let next = image(3, COUNT);
    let reused = fill(&a, &next);
    assert!(reused.iter().all(|gpu| held.contains(gpu)));
    oracle.record(&a, &reused);
    oracle.check(host, &mut queue, &a, &next);
    assert_eq!(queue.point, 8);
    a.release();
    b.release();
    oracle.poison.release();
    assert_eq!(super::submissions(), (0, 0));
    println!(
        "records={COUNT} real_writer_per_recording={} data_passes=3 reused={COUNT} cap={LIST_LIMIT} scratch_cbvs=1 confirmed_fences={}",
        COUNT / 2,
        queue.point
    );
}
