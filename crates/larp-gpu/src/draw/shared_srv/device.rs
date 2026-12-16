//! Isolated native device differential. All guest addresses are private
//! synthetic buffers. Exercise real placement, shadow refresh, staged
//! ownership, descriptor publication, binding and queue retirement. No PSO
//! from a title, no swap chain, no writes to the environment or filesystem.

use super::{BUDGET, Heap, HostHeap, HostList, Run, State, stage};
use crate::descriptor::{self, DecodedRecord, Record};
use crate::host::{
    self, Host, compile, root_param_constants, root_param_descriptor, root_signature_from_params,
    transition,
};
use crate::hostmem::Pool;
use crate::pipeline::host::BundlePlan;
use larp_shader::ResourceType;
use std::sync::{Arc, Weak, atomic::Ordering::Relaxed, mpsc};
use std::time::Duration;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{
    Common::DXGI_FORMAT_R32_TYPELESS, DXGI_ADAPTER_FLAG_SOFTWARE,
};
use windows::core::{Interface, s};

const ORDER: [usize; 8] = [0, 1, 2, 3, 3, 2, 0, 1];
const N: u32 = ORDER.len() as u32;
const WIDTH: usize = 8;
const SECTION: usize = WIDTH * ORDER.len();
const GUARD: usize = 4;
const WORDS: usize = 3 * GUARD + 2 * SECTION;
const BYTES: u64 = 4 * WORDS as u64;
const POISON: u32 = 0xdeadcafe;

#[repr(align(256))]
struct Data([u32; 256]);

// Four disjoint logical 20-byte ranges with each possible packed bias.
fn start(i: usize) -> usize {
    16 + i * 17
}

struct Registered(u64);
impl Drop for Registered {
    fn drop(&mut self) {
        crate::shadow::unregister(self.0 as usize, self.0);
    }
}

fn write_records(data: &Data, slots: &mut [[u64; 4]; 32]) -> (Registered, [Record; 4]) {
    let base = data.0.as_ptr() as u64;
    let size = std::mem::size_of_val(&data.0);
    crate::shadow::register(base as usize, base, size as u64);
    let registered = Registered(base);
    let mut desc = [0u32; 14];
    desc[0] = D3D12_RESOURCE_DIMENSION_BUFFER.0 as u32;
    desc[4] = size as u32;
    let records = std::array::from_fn(|i| {
        let mut view = [0u32; 16];
        view[0] = DXGI_FORMAT_R32_TYPELESS.0 as u32;
        view[1] = D3D12_SRV_DIMENSION_BUFFER.0 as u32;
        view[2] = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
        view[4] = start(i) as u32;
        view[6] = 5;
        view[8] = D3D12_BUFFER_SRV_FLAG_RAW.0 as u32;
        view[10] = base as u32;
        view[11] = (base >> 32) as u32;
        descriptor::create_placed_srv(std::ptr::null(), &desc, &view, slots[i].as_mut_ptr() as u64);
        let Some(DecodedRecord::Staged(record)) = descriptor::record_from_words(slots[i]) else {
            panic!("private record {i} was not staged")
        };
        record
    });
    (registered, records)
}

struct Oracle {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    poison: ID3D12Resource,
}

impl Oracle {
    fn new(host: &Host) -> windows::core::Result<Self> {
        let cs = compile(
            "ByteAddressBuffer src[8] : register(t0);
             ByteAddressBuffer shifts : register(t8);
             RWByteAddressBuffer dst : register(u0);
             cbuffer Selection : register(b0) { uint first; uint tag; }
             [numthreads(1,1,1)] void main() {
                 [unroll] for (uint i = 0; i < 8; ++i) {
                     uint at = shifts.Load(4 * (first + i));
                     uint size;
                     src[i].GetDimensions(size);
                     dst.Store4(i*32, uint4(at, size, src[i].Load(at), src[i].Load(at + 4)));
                     dst.Store4(i*32+16, uint4(src[i].Load(at+8), src[i].Load(at+16),
                                              src[i].Load(at+20), tag ^ i));
                 }
             }",
            s!("main"),
            s!("cs_5_1"),
        )?;
        let range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: N,
            ..Default::default()
        };
        let table = D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: 1,
                    pDescriptorRanges: &range,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let root = root_signature_from_params(
            &host.device,
            &[
                table,
                root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, N),
                root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
                root_param_constants(0, 2),
            ],
        )?;
        let (poison, ptr) = host.upload_buffer(Pool::Upload, BYTES).unwrap();
        assert!(!ptr.is_null());
        // SAFETY: the private mapping covers every word. The root and
        // bytecode remain live through the synchronous pipeline creation.
        let pso = unsafe {
            ptr.cast::<[u32; WORDS]>().write_unaligned([POISON; WORDS]);
            host.device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: cs.as_ptr().cast(),
                        BytecodeLength: cs.len(),
                    },
                    ..Default::default()
                })?
        };
        Ok(Self { root, pso, poison })
    }
}

fn offset(section: usize) -> usize {
    GUARD + (GUARD + SECTION) * section
}

struct Consumer {
    state: State,
    list: HostList,
    run: Weak<Run>,
    stamps: [u64; 4],
    control: u32,
    _output: ID3D12Resource,
    back: ID3D12Resource,
    tag: u32,
}

impl Consumer {
    fn record(host: &Host, title: &Heap, records: &[Record; 4], oracle: &Oracle, tag: u32) -> Self {
        let heap = title.host().unwrap();
        let list = host.new_list().unwrap();
        let mut state = State::default();
        let key = std::ptr::from_ref(title) as usize;
        state.set_heaps(&[std::ptr::from_ref(title).cast()]);
        state.set_table_noted(true, 0, title.start, None);
        // Same setup as bind_impl on a fresh compute binding, without
        // constructing a title pipeline or a translator-generated shader.
        list.keep(&heap.heap);
        // SAFETY: an open direct list and a live shader-visible view heap.
        unsafe { list.list.SetDescriptorHeaps(&[Some(heap.heap.clone())]) };
        state.record_view_heap = heap.heap.as_raw() as usize;
        state.host_heaps = state.heaps;
        state.seen.begin(&list, state.live.begin());
        state.seen.refreshes_now(&list);
        state.seen.textures_now(&list);
        state.seen.objects_now();
        state.prepare_table_srv_cache(list.refresh_key(), stage::seq(), stage::moved());
        let plan = BundlePlan {
            param: 0,
            count: N as u8,
            entries: ORDER
                .iter()
                .enumerate()
                .map(|(i, &slot)| (i as u8, i as u8, 0, slot as u32, 11))
                .collect(),
        };
        let mut packed = 0;
        let first = state
            .promoted_bundle_slot(
                &list,
                heap,
                title,
                key,
                true,
                true,
                &plan,
                ResourceType::Srv,
                &mut packed,
                &mut true,
            )
            .unwrap();
        let runs = &state.shared.0.as_ref()
            .expect("no shared run: need confirmed Device15 raw buffer SRVs and LARP_SHARED_SRV_BUNDLES=1")
            .runs;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].first, first);
        let run = Arc::downgrade(&runs[0]);
        // Resolve reverse provenance from the actual staged records, without
        // consulting the draw's bundle cache or the shared run's slot key.
        let unique = records.map(|r| {
            stage::find(&r, &state.live)
                .expect("live staged source")
                .index()
        });
        let stamps = unique.map(|s| {
            stage::shared_srv::stamp(s, stage::numbered(s).unwrap(), &state.live).unwrap()
        });
        let sources = ORDER.map(|k| unique[k]);
        assert_eq!(runs[0].stamps.as_slice(), ORDER.map(|k| stamps[k]));
        let control = heap.dynamic(N).unwrap();
        assert!(first + N <= control || control + N <= first);
        heap.publish_bundle(control, &sources);
        for (i, &k) in ORDER.iter().enumerate() {
            assert_eq!((packed >> (2 * i)) & 3, k as u32);
            for index in [sources[i], first + i as u32, control + i as u32] {
                assert_eq!(heap.slot_shape(index), 11);
                assert_eq!(heap.slot_shift(index), (4 * k) as u8);
            }
        }
        let out = host.uav_buffer(Pool::Bind, BYTES).unwrap();
        let back = host.read_back_buffer(Pool::ReadBack, BYTES).unwrap();
        list.note_gpu_work();
        let common = D3D12_RESOURCE_STATE_COMMON;
        let dest = D3D12_RESOURCE_STATE_COPY_DEST;
        let uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let copy = D3D12_RESOURCE_STATE_COPY_SOURCE;
        // SAFETY: two non-overlapping, 16-byte aligned output sections.
        // Every source and both descriptor runs are held until the host
        // confirms completion. The last barrier also permits reexecution.
        unsafe {
            let l = &list.list;
            l.ResourceBarrier(&[transition(&out, common, dest)]);
            l.CopyBufferRegion(&out, 0, &oracle.poison, 0, BYTES);
            l.ResourceBarrier(&[transition(&out, dest, uav)]);
            l.SetComputeRootSignature(&oracle.root);
            l.SetPipelineState(&oracle.pso);
            l.SetComputeRootShaderResourceView(1, heap.shifts_gpu().unwrap());
            for (j, base) in [control, first].into_iter().enumerate() {
                l.SetComputeRootDescriptorTable(0, heap.gpu_handle(base));
                l.SetComputeRootUnorderedAccessView(
                    2,
                    out.GetGPUVirtualAddress() + 4 * offset(j) as u64,
                );
                l.SetComputeRoot32BitConstant(3, base, 0);
                l.SetComputeRoot32BitConstant(3, tag ^ (j as u32) << 20, 1);
                l.Dispatch(1, 1, 1);
            }
            l.ResourceBarrier(&[transition(&out, uav, copy)]);
            l.CopyBufferRegion(&back, 0, &out, 0, BYTES);
            l.ResourceBarrier(&[transition(&out, copy, common)]);
        }
        list.close();
        Self {
            state,
            list,
            run,
            stamps,
            control,
            _output: out,
            back,
            tag,
        }
    }

    fn verify(&self, host: &Host, data: &Data) {
        // execute waits through submission and the actual refresh prelude.
        // Never unwind past a potentially live native list in this fixture.
        struct Pending;
        impl Drop for Pending {
            fn drop(&mut self) {
                std::process::exit(125)
            }
        }
        let (finish, rx) = mpsc::channel();
        let guard = std::thread::spawn(move || {
            if rx.recv_timeout(Duration::from_secs(15)).is_err() {
                std::process::exit(124);
            }
        });
        let pending = Pending;
        let (before, _) = host::submissions();
        host.execute(&[&self.list]);
        let (sent, completed) = host::submissions();
        // SAFETY: stable device, no queue work remains in this process.
        unsafe { host.device.GetDeviceRemovedReason().unwrap() };
        assert!(sent > before && completed == sent);
        std::mem::forget(pending);
        finish.send(()).unwrap();
        guard.join().unwrap();
        let mut ptr = std::ptr::null_mut();
        // SAFETY: private readback buffer, exact allocated extent.
        let got = unsafe {
            self.back.Map(0, None, Some(&mut ptr)).unwrap();
            assert!(!ptr.is_null());
            let words = ptr.cast::<[u32; WORDS]>().read_unaligned();
            self.back.Unmap(0, Some(&D3D12_RANGE::default()));
            words
        };
        let mut want = [POISON; WORDS];
        for j in 0..2 {
            for (i, &k) in ORDER.iter().enumerate() {
                let first = start(k);
                let bias = 4 * k as u32;
                let at = offset(j) + i * WIDTH;
                want[at..at + WIDTH].copy_from_slice(&[
                    bias,
                    bias + 20,
                    data.0[first],
                    data.0[first + 1],
                    data.0[first + 2],
                    data.0[first + 4],
                    0,
                    self.tag ^ (j as u32) << 20 ^ i as u32,
                ]);
            }
        }
        for (i, (actual, expected)) in got.into_iter().zip(want).enumerate() {
            assert_eq!(actual, expected, "readback DWORD {i} tag {}", self.tag);
        }
    }

    fn release(self, heap: &HostHeap) {
        self.list.release();
        heap.release(self.control, N);
    }
}

#[test]
#[ignore = "isolated Windows hardware, replay, Device15 OPTIONS22, LARP_SHARED_SRV_BUNDLES=1, --exact"]
fn shared_srv_promoted_staged_readback() -> windows::core::Result<()> {
    assert!(std::env::args_os().any(|s| s == "--exact"), "run alone");
    assert!(
        stage::shared_srv::enabled(),
        "require native late submission and explicit opt-in"
    );
    assert!(!crate::cardzones::times() && !larp_tracy::ON);
    assert!(!host::hardware_host_attempted(), "need a fresh host");
    let host = host::offline_host().expect("offline D3D12 hardware");
    let adapter = host.nr_adapter().unwrap();
    assert_eq!(adapter.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32, 0);
    assert_ne!((adapter.VendorId, adapter.DeviceId), (0x1414, 0x8c));
    assert_eq!(host::submissions(), (0, 0));
    let oracle = Oracle::new(host)?;
    let mut data = Box::new(Data([0; 256]));
    let mut slots = Box::new([[0u64; 4]; 32]);
    let mut title = descriptor::test_view_heap();
    title.start = slots.as_mut_ptr() as u64;
    let heap = title.host().expect("view heap");
    assert!(stage::region_in(&heap.heap));
    assert_eq!(BUDGET.live.load(Relaxed), 0);
    let mut old = [0u64; 4];
    for round in 0..3u32 {
        for (i, word) in data.0.iter_mut().enumerate() {
            *word = 0xa501_0000 ^ round << 16 ^ i as u32;
        }
        let (_registered, records) = write_records(&data, &mut slots);
        if round == 2 {
            // The previous registration displaced the first four Kept
            // views. Their slots became available only when the second
            // pair retired. An empty worker-local cache now takes those
            // actual freed slots before any unused block.
            std::thread::spawn(move || {
                let mut live = stage::Live::default();
                live.begin();
                for record in records.iter().rev() {
                    assert!(matches!(stage::take(record, &live), stage::Got::Staged(_)));
                }
            })
            .join()
            .unwrap();
        }
        let mut a = Consumer::record(host, &title, &records, &oracle, 0xf100 + 2 * round);
        let mut b = Consumer::record(host, &title, &records, &oracle, 0xf101 + 2 * round);
        assert_eq!(a.stamps, b.stamps);
        assert!(Weak::ptr_eq(&a.run, &b.run));
        assert_eq!(a.run.strong_count(), 2);
        assert_eq!(BUDGET.live.load(Relaxed), N);
        if round == 0 {
            old = a.stamps;
        } else if round == 2 {
            for original in old {
                let current = a
                    .stamps
                    .iter()
                    .find(|&&s| s as u32 == original as u32)
                    .expect("staged slot must be reused in the isolated fixture");
                assert_ne!(*current, original, "physical source version must advance");
            }
        }

        // One State leaves early. Its physical part retains its ticket.
        // The other owner survives completion and executes twice.
        a.state.clear();
        assert_eq!(a.run.strong_count(), 2);
        a.verify(host, &data);
        a.release(heap);
        assert_eq!(b.run.strong_count(), 1);
        b.verify(host, &data);
        b.state.tables_done();
        assert!(b.state.holds_shared_srvs());
        b.verify(host, &data);
        b.state.clear();
        let retired = b.run.clone();
        assert_eq!(retired.strong_count(), 1);
        b.release(heap);
        assert!(retired.upgrade().is_none());
        assert_eq!(BUDGET.live.load(Relaxed), 0);
    }
    println!(
        "shared_srv adapter={:04x}:{:04x} rounds=3 owners=6 executions=9 dispatches=18 checked_words={} reused_slots=4",
        adapter.VendorId,
        adapter.DeviceId,
        9 * WORDS
    );
    Ok(())
}
