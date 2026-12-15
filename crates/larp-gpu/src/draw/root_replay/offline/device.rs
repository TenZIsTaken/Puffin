//! Windows D3D12 hardware fixture for graphics root replay.

use super::{Arg, DRAWS, Native, Sent, Slot, Trace};
use crate::host::{self, Host, HostList, transition};
use crate::hostmem::Pool;
use std::fmt::Write;
use std::io::Read;
use std::path::PathBuf;
use std::time::Instant;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_POINTLIST;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32_TYPELESS, DXGI_SAMPLE_DESC};
use windows::core::s;

const TAG: u32 = 0xca110000;
// Each checkpoint owns a separate aligned UAV address. Never infer a
// destination row from the vertex ID of a one-vertex draw.
const ROW_BYTES: usize = 256;

/// One point per bind. The vertex shader stores its index and the value of
/// every argument in disjoint rows. Tables name one raw SRV each. A view
/// reads a marker at its synthetic address. Constants remain bit-exact.
fn pipeline(device: &ID3D12Device, t: &Trace) -> (ID3D12RootSignature, ID3D12PipelineState) {
    let mut params = vec![D3D12_ROOT_PARAMETER::default(); t.slots.len() + 1];
    let mut ranges = vec![D3D12_DESCRIPTOR_RANGE::default(); t.slots.len()];
    let mut source = String::from("RWByteAddressBuffer sink : register(u0, space63);\n");
    let mut body = format!(
        "float4 main() : SV_Position {{ uint base = 0; sink.Store(base, {TAG}u + sink.Load(base));\n"
    );
    let mut offset = 4;
    for slot in &t.slots {
        let i = slot.param as usize;
        let descriptor = D3D12_ROOT_DESCRIPTOR {
            ShaderRegister: 0,
            RegisterSpace: i as u32,
        };
        let p = &mut params[i];
        p.ShaderVisibility = D3D12_SHADER_VISIBILITY_VERTEX;
        p.Anonymous.Descriptor = descriptor;
        match slot.kind {
            Arg::Cbv | Arg::Constants => {
                if slot.kind == Arg::Constants {
                    p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
                    p.Anonymous.Constants = D3D12_ROOT_CONSTANTS {
                        ShaderRegister: 0,
                        RegisterSpace: i as u32,
                        Num32BitValues: slot.width as u32,
                    };
                } else {
                    p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV;
                }
                writeln!(source, "cbuffer C{i} : register(b0, space{i}) {{").unwrap();
                for w in 0..slot.width {
                    writeln!(source, "uint c{i}_{w};").unwrap();
                    writeln!(body, "sink.Store(base + {offset}u, c{i}_{w});").unwrap();
                    offset += 4;
                }
                source.push_str("};\n");
            }
            Arg::Srv | Arg::Uav | Arg::Table => {
                if slot.kind == Arg::Table {
                    ranges[i] = D3D12_DESCRIPTOR_RANGE {
                        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                        NumDescriptors: 1,
                        RegisterSpace: i as u32,
                        ..Default::default()
                    };
                    p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
                    p.Anonymous.DescriptorTable = D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: &ranges[i],
                    };
                } else if slot.kind == Arg::Srv {
                    p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
                } else {
                    p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
                }
                let (prefix, reg) = if slot.kind == Arg::Uav {
                    ("RW", "u")
                } else {
                    ("", "t")
                };
                writeln!(
                    source,
                    "{prefix}ByteAddressBuffer v{i} : register({reg}0, space{i});"
                )
                .unwrap();
                writeln!(body, "sink.Store(base + {offset}u, v{i}.Load(0));").unwrap();
                offset += 4;
            }
        }
    }
    source.push_str(&body);
    source.push_str("return float4(0,0,0,1); }");
    *params.last_mut().unwrap() = D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_VERTEX,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR {
                ShaderRegister: 0,
                RegisterSpace: 63,
            },
        },
    };
    let root = host::root_signature_from_params(device, &params).expect("verifier root signature");
    let shader = host::compile(&source, s!("main"), s!("vs_5_1"))
        .unwrap_or_else(|e| panic!("verifier shader: {e}\n{source}"));
    let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
        VS: D3D12_SHADER_BYTECODE {
            pShaderBytecode: shader.as_ptr().cast(),
            BytecodeLength: shader.len(),
        },
        SampleMask: u32::MAX,
        RasterizerState: D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: D3D12_CULL_MODE_NONE,
            DepthClipEnable: true.into(),
            ..Default::default()
        },
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_POINT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    };
    // SAFETY: root, shader and all descriptor storage are live through the call.
    let pipeline = unsafe { device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&desc) };
    drop(std::mem::ManuallyDrop::into_inner(desc.pRootSignature));
    (root, pipeline.expect("verifier graphics pipeline"))
}

struct Field {
    slot: Slot,
    base: usize,
    value: u64,
}

struct Fixture {
    host: &'static Host,
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    heap: ID3D12DescriptorHeap,
    upload: ID3D12Resource,
    writable: ID3D12Resource,
    output: ID3D12Resource,
    back: ID3D12Resource,
    input_len: u64,
    output_len: u64,
    fields: Vec<Field>,
}

impl Fixture {
    fn new(t: &Trace) -> Self {
        let host = host::offline_host().expect("offline D3D12 device");
        let device = &host.device;
        let (root, pipeline) = pipeline(device, t);
        let input_len = (t.names as u64 + 1) * 256;
        assert!((t.stride + 1) * 4 <= ROW_BYTES);
        let output_len = (DRAWS * ROW_BYTES) as u64;
        let (upload, map) = host
            .upload_buffer(Pool::Upload, input_len + output_len)
            .unwrap();
        let writable = host.uav_buffer(Pool::Copies, input_len).unwrap();
        let output = host.uav_buffer(Pool::Copies, output_len).unwrap();
        let back = host.read_back_buffer(Pool::ReadBack, output_len).unwrap();
        let mut fields = Vec::with_capacity(t.deltas.len());
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        // SAFETY: one 256-byte record per validated token followed by the
        // output initialization region. All descriptors live in heap.
        let heap = unsafe {
            map.write_bytes(0, (input_len + output_len) as usize);
            for row in 0..DRAWS {
                map.add(input_len as usize + row * ROW_BYTES)
                    .cast::<u32>()
                    .write(row as u32);
            }
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: t.names as u32,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .unwrap();
            let step = device.GetDescriptorHandleIncrementSize(kind);
            let cpu = heap.GetCPUDescriptorHandleForHeapStart().ptr;
            let gpu = heap.GetGPUDescriptorHandleForHeapStart().ptr;
            for id in 1..=t.names {
                map.add(256 * id).cast::<u32>().write(id as u32);
                let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_TYPELESS,
                    ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_SRV {
                            FirstElement: 64 * id as u64,
                            NumElements: 1,
                            Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                            ..Default::default()
                        },
                    },
                };
                let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: cpu + (id - 1) * step as usize,
                };
                device.CreateShaderResourceView(&upload, Some(&desc), handle);
            }
            for row in t.rows.chunks_exact(t.stride) {
                let mut base = 0;
                for &slot in &t.slots {
                    let id = row[base] as u64;
                    let value = match slot.kind {
                        Arg::Constants => 0,
                        Arg::Table => gpu + (id - 1) * u64::from(step),
                        Arg::Uav => writable.GetGPUVirtualAddress() + id * 256,
                        _ => upload.GetGPUVirtualAddress() + id * 256,
                    };
                    fields.push(Field { slot, base, value });
                    base += slot.width as usize;
                }
            }
            heap
        };
        Self {
            host,
            root,
            pipeline,
            heap,
            upload,
            writable,
            output,
            back,
            input_len,
            output_len,
            fields,
        }
    }

    fn setup(&self, list: &HostList) {
        let l = &list.list;
        // SAFETY: an open graphics list. Both buffers start in COMMON.
        // The verification execution restores these states before release.
        unsafe {
            l.ResourceBarrier(&[
                transition(
                    &self.writable,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                ),
                transition(
                    &self.output,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                ),
            ]);
            l.CopyBufferRegion(&self.writable, 0, &self.upload, 0, self.input_len);
            l.CopyBufferRegion(
                &self.output,
                0,
                &self.upload,
                self.input_len,
                self.output_len,
            );
            l.ResourceBarrier(&[
                transition(
                    &self.writable,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                ),
                transition(
                    &self.output,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                ),
            ]);
            l.SetPipelineState(&self.pipeline);
            l.SetDescriptorHeaps(&[Some(self.heap.clone())]);
            l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_POINTLIST);
            l.RSSetViewports(&[D3D12_VIEWPORT {
                Width: 1.,
                Height: 1.,
                MaxDepth: 1.,
                ..Default::default()
            }]);
            l.RSSetScissorRects(&[RECT {
                left: 0,
                top: 0,
                right: 1,
                bottom: 1,
            }]);
        }
    }

    fn record<const NATIVE: bool>(
        &self,
        list: &HostList,
        t: &Trace,
        sent: &mut Sent,
        native: &mut Native,
    ) {
        let l = &list.list;
        if NATIVE {
            native.known = 0;
        } else {
            sent.begin(false);
        }
        // SAFETY: setup bound this fixture's pipeline and heap. The trace
        // parser checked every parameter, length and token. The fixture
        // outlives the recording and any associated GPU execution.
        unsafe {
            l.SetGraphicsRootSignature(&self.root);
            let output = self.output.GetGPUVirtualAddress();
            for (draw, fields) in self.fields.chunks_exact(t.slots.len()).enumerate() {
                l.SetGraphicsRootUnorderedAccessView(
                    t.slots.len() as u32,
                    output + (draw * ROW_BYTES) as u64,
                );
                let row = &t.rows[draw * t.stride..][..t.stride];
                for f in fields {
                    let param = u32::from(f.slot.param);
                    if f.slot.kind == Arg::Constants {
                        let words = &row[f.base..][..f.slot.width as usize];
                        if NATIVE {
                            if let Some(r) = native.words(param as usize, f.base, words) {
                                l.SetGraphicsRoot32BitConstants(
                                    param,
                                    r.len() as u32,
                                    words[r.clone()].as_ptr().cast(),
                                    r.start as u32,
                                );
                            }
                        } else {
                            sent.constants(list, false, param, words);
                        }
                    } else if !NATIVE {
                        sent.set(list, false, param, f.slot.kind, f.value);
                    } else if native.view(param as usize, f.value) {
                        match f.slot.kind {
                            Arg::Cbv => l.SetGraphicsRootConstantBufferView(param, f.value),
                            Arg::Srv => l.SetGraphicsRootShaderResourceView(param, f.value),
                            Arg::Uav => l.SetGraphicsRootUnorderedAccessView(param, f.value),
                            Arg::Table => l.SetGraphicsRootDescriptorTable(
                                param,
                                D3D12_GPU_DESCRIPTOR_HANDLE { ptr: f.value },
                            ),
                            Arg::Constants => unreachable!(),
                        }
                    }
                }
                l.DrawInstanced(1, 1, 0, 0);
            }
        }
    }

    fn verify<const NATIVE: bool>(&self, t: &Trace) {
        let list = self.host.new_list().unwrap();
        self.setup(&list);
        self.record::<NATIVE>(&list, t, &mut Sent::default(), &mut Native::new());
        // SAFETY: command order and the UAV transition make all checkpoint
        // stores visible to the copy. execute waits before the CPU maps it.
        unsafe {
            list.list.ResourceBarrier(&[
                transition(
                    &self.writable,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COMMON,
                ),
                transition(
                    &self.output,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                ),
            ]);
            list.list
                .CopyBufferRegion(&self.back, 0, &self.output, 0, self.output_len);
            list.list.ResourceBarrier(&[transition(
                &self.output,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            )]);
            list.note_gpu_work();
            list.close();
            self.host.execute(&[&list]);
            list.release();
            self.host
                .device
                .GetDeviceRemovedReason()
                .expect("graphics replay device lost");
            let range = D3D12_RANGE {
                Begin: 0,
                End: self.output_len as usize,
            };
            let mut map = std::ptr::null_mut();
            self.back.Map(0, Some(&range), Some(&mut map)).unwrap();
            assert!(!map.is_null());
            let got = std::slice::from_raw_parts(map.cast::<u32>(), range.End / 4).to_vec();
            self.back.Unmap(0, Some(&D3D12_RANGE::default()));
            for (i, (row, expected)) in got
                .chunks_exact(ROW_BYTES / 4)
                .zip(t.rows.chunks_exact(t.stride))
                .enumerate()
            {
                assert_eq!(row[0], TAG + i as u32, "missing bind {i}, native={NATIVE}");
                assert_eq!(
                    &row[1..=t.stride],
                    expected,
                    "GPU mismatch on bind {i}, native={NATIVE}"
                );
                assert!(
                    row[1 + t.stride..].iter().all(|&word| word == 0),
                    "overrun on bind {i}"
                );
            }
        }
    }
}

fn cycles() -> u64 {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::GetCurrentThread;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
    }
    let mut n = 0;
    // SAFETY: synchronous query of the calling thread with a live out pointer.
    assert_ne!(
        unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut n) },
        0
    );
    n
}

const REPEATS: usize = 48;

fn measure<const NATIVE: bool>(
    fixture: &Fixture,
    t: &Trace,
    list: &HostList,
    sent: &mut Sent,
    native: &mut Native,
) -> (u128, u64) {
    list.open();
    fixture.setup(list);
    let c = cycles();
    let begin = Instant::now();
    for _ in 0..REPEATS {
        fixture.record::<NATIVE>(list, t, sent, native);
    }
    let ns = begin.elapsed().as_nanos();
    let elapsed = cycles().checked_sub(c).unwrap();
    // These repeated recordings are never submitted. The single-sequence
    // validation above runs before and after the paired samples.
    list.close();
    list.release();
    assert!(elapsed > 0 && ns > 0);
    (ns, elapsed)
}

#[test]
#[ignore = "requires an isolated Windows D3D12 device"]
fn smoke() {
    let t = super::parse(&super::sample()).unwrap();
    let f = Fixture::new(&t);
    f.verify::<false>(&t);
    f.verify::<true>(&t);
    let list = f.host.new_closed_list_for(false).unwrap();
    let (mut sent, mut native) = (Sent::default(), Native::new());
    measure::<false>(&f, &t, &list, &mut sent, &mut native);
    measure::<true>(&f, &t, &list, &mut sent, &mut native);
    f.verify::<false>(&t);
    f.verify::<true>(&t);
}

#[test]
#[ignore = "requires a private .vkb trace, a release build and isolated D3D12 device"]
fn compare() {
    assert!(!cfg!(debug_assertions), "use --release for the timing run");
    assert!(
        !cfg!(feature = "diagnostics"),
        "disable diagnostics in timing runs"
    );
    for name in [
        "LARP_CARD_TIMES",
        "LARP_SUBMIT_TIMINGS",
        "LARP_ROOT_REPLAY_CAPTURE",
    ] {
        assert!(
            std::env::var_os(name).is_none(),
            "unset {name} in the replay process"
        );
    }
    let path = PathBuf::from(std::env::var_os("LARP_ROOT_REPLAY_INPUT").unwrap());
    let out = PathBuf::from(std::env::var_os("LARP_ROOT_REPLAY_OUTPUT").unwrap());
    assert!(path.is_absolute() && path.extension().and_then(|e| e.to_str()) == Some("vkb"));
    assert!(out.is_absolute() && out.extension().and_then(|e| e.to_str()) == Some("csv"));
    assert!(!out.try_exists().unwrap());
    let mut data = Vec::new();
    std::fs::File::open(path)
        .unwrap()
        .take(super::MAX_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .unwrap();
    let t = super::parse(&data).expect("invalid graphics root data");
    let hash = blake3::hash(&data);
    let mut binary = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
    let binary = blake3::Hasher::new()
        .update_reader(&mut binary)
        .unwrap()
        .finalize();
    let f = Fixture::new(&t);
    f.verify::<false>(&t);
    f.verify::<true>(&t);
    let list = f.host.new_closed_list_for(false).unwrap();
    let (mut sent, mut native) = (Sent::default(), Native::new());
    let mut batch = |reference| {
        if reference {
            measure::<true>(&f, &t, &list, &mut sent, &mut native)
        } else {
            measure::<false>(&f, &t, &list, &mut sent, &mut native)
        }
    };
    for reference in [false, true, true, false] {
        batch(reference);
    }
    let calls = t.deltas.iter().filter(|s| s[1] != 0).count();
    let mut report = String::from(
        "trace,binary,skip,first,draws,params,words,calls,repeats,phase,block,position,arm,implementation,ns,cycles\n",
    );
    for block in 0..24 {
        for (position, arm) in [false, true, true, false].into_iter().enumerate() {
            let compare = block % 2 == 1;
            let phase = if compare { "AB" } else { "AA" };
            let b = arm ^ (block / 2 % 2 == 1);
            let reference = !(compare && b);
            let (ns, cycles) = batch(reference);
            let implementation = if reference { "native" } else { "puffin" };
            let arm = if b { "B" } else { "A" };
            writeln!(report, "{hash},{binary},{},{},{DRAWS},{},{},{calls},{REPEATS},{phase},{},{position},{arm},{implementation},{ns},{cycles}",
                t.skip, t.first, t.slots.len(), t.stride, block / 2).unwrap();
        }
    }
    f.verify::<false>(&t);
    f.verify::<true>(&t);
    super::super::publish(&out, report.as_bytes()).unwrap();
}
