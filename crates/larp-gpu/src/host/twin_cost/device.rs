//! Compare two stencil producers with their complete depth/stencil restores.
//! A writes an R8 texture and copies it through the title path's staging buffer.
//! B writes the D3D12 copy footprint directly via a typed R8 buffer UAV.
//! Both use Puffin's depth shader, respond to changing seeds and restore the
//! selected subresource. Neither path starts a game or host singleton.

use crate::host::{self, transition};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::{
    D3D_FEATURE_LEVEL_12_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, Result, s};

const COMMON: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COMMON;
const SRC: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COPY_SOURCE;
const DST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COPY_DEST;
const DEPTH: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_DEPTH_WRITE;
const UAV: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;

const PRODUCER: &str = r#"
cbuffer Grid : register(b0) { uint width; uint height; uint pitch; uint seed; };
#if DIRECT
RWBuffer<uint> masks : register(u0);
#else
RWTexture2DArray<uint> masks : register(u0);
#endif
[numthreads(8, 8, 1)]
void produce(uint3 id : SV_DispatchThreadID) {
    if (id.x >= width || id.y >= height) return;
    uint value = (((id.y * width + id.x) * 31 + 27) ^ seed) & 255;
#if DIRECT
    masks[id.y * pitch + id.x] = value;
#else
    masks[id] = value;
#endif
}
"#;

fn producer(direct: bool) -> Result<Vec<u8>> {
    let source = format!("#define DIRECT {}\n{PRODUCER}", u8::from(direct));
    host::compile(&source, s!("produce"), s!("cs_5_1"))
}

fn root(device: &ID3D12Device, compute: bool) -> Result<ID3D12RootSignature> {
    let range = D3D12_DESCRIPTOR_RANGE {
        RangeType: if compute {
            D3D12_DESCRIPTOR_RANGE_TYPE_UAV
        } else {
            D3D12_DESCRIPTOR_RANGE_TYPE_SRV
        },
        NumDescriptors: 1,
        ..Default::default()
    };
    let params = [
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: 1,
                    pDescriptorRanges: &range,
                },
            },
            ShaderVisibility: if compute {
                D3D12_SHADER_VISIBILITY_ALL
            } else {
                D3D12_SHADER_VISIBILITY_PIXEL
            },
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    Num32BitValues: 4,
                    ..Default::default()
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    host::root_signature_from_params(device, &params[..1 + usize::from(compute)])
}

fn pipeline(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    format: DXGI_FORMAT,
    steps: bool,
) -> Result<ID3D12PipelineState> {
    let ps = if steps {
        host::PLANE_STEPS
    } else {
        host::PLANE_FLOATS
    };
    let vertex = host::compile(host::PLANE_CORNERS, s!("corner"), s!("vs_5_1"))?;
    let pixel = host::compile(ps, s!("plane"), s!("ps_5_1"))?;
    let code = |shader: &[u8]| D3D12_SHADER_BYTECODE {
        pShaderBytecode: shader.as_ptr().cast(),
        BytecodeLength: shader.len(),
    };
    // SAFETY: the descriptors borrow the root and shader bytecode only during creation.
    unsafe {
        device.CreateGraphicsPipelineState(&D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(root),
            VS: code(&vertex),
            PS: code(&pixel),
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                DepthEnable: true.into(),
                DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ALL,
                DepthFunc: D3D12_COMPARISON_FUNC_ALWAYS,
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            DSVFormat: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        })
    }
}

fn resource(
    device: &ID3D12Device,
    heap: D3D12_HEAP_TYPE,
    desc: &D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource> {
    let mut out = None;
    // SAFETY: the D3D12 device validates the descriptor and initial state.
    unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES {
                Type: heap,
                ..Default::default()
            },
            D3D12_HEAP_FLAG_NONE,
            desc,
            state,
            None,
            &mut out,
        )?;
    }
    Ok(out.unwrap())
}

fn buffer(device: &ID3D12Device, heap: D3D12_HEAP_TYPE, bytes: u64) -> Result<ID3D12Resource> {
    let state = match heap {
        D3D12_HEAP_TYPE_UPLOAD => D3D12_RESOURCE_STATE_GENERIC_READ,
        D3D12_HEAP_TYPE_READBACK => DST,
        _ => COMMON,
    };
    resource(
        device,
        heap,
        &D3D12_RESOURCE_DESC {
            Flags: D3D12_RESOURCE_FLAG_NONE,
            ..crate::poolheap::buffer_desc(bytes)
        },
        state,
    )
}

fn submit(
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    record: impl FnOnce(&ID3D12GraphicsCommandList),
) -> Result<()> {
    // SAFETY: all referenced resources stay alive until the blocking fence wait returns.
    unsafe {
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, kind, &allocator, None)?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        record(&list);
        list.Close()?;
        queue.ExecuteCommandLists(&[Some(list.cast()?)]);
        queue.Signal(&fence, 1)?;
        fence.SetEventOnCompletion(1, Default::default())?;
        assert_eq!(fence.GetCompletedValue(), 1, "device removed");
    }
    Ok(())
}

fn location(
    resource: &ID3D12Resource,
    index: u32,
    row: Option<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
) -> D3D12_TEXTURE_COPY_LOCATION {
    let (kind, data) = match row {
        Some(row) => (
            D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: row,
            },
        ),
        None => (
            D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: index,
            },
        ),
    };
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: borrowed for one command. The location never releases the resource.
        pResource: unsafe { std::mem::transmute_copy(resource) },
        Type: kind,
        Anonymous: data,
    }
}

fn footprint(
    device: &ID3D12Device,
    resource: &ID3D12Resource,
    index: u32,
) -> D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
    let mut row = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    // SAFETY: one footprint in the texture's supported range.
    unsafe {
        device.GetCopyableFootprints(
            &resource.GetDesc(),
            index,
            1,
            0,
            Some(&mut row),
            None,
            None,
            None,
        )
    };
    assert_eq!(row.Offset, 0);
    row
}

fn size(row: D3D12_PLACED_SUBRESOURCE_FOOTPRINT) -> u64 {
    u64::from(row.Footprint.RowPitch) * u64::from(row.Footprint.Height)
}

fn mask(i: u32) -> u8 {
    i.wrapping_mul(31).wrapping_add(27) as u8
}

fn depth(i: u32, steps: bool) -> f32 {
    if steps {
        f32::from(i as u16) * f32::from_bits(0x37800080)
    } else {
        match i {
            0 => 0.0,
            1 => 1.0,
            2 => f32::MIN_POSITIVE,
            3 => f32::from_bits(1.0_f32.to_bits() - 1),
            4 => 0.5,
            _ => (i.wrapping_mul(0x9e37_79b9) >> 8) as f32 / 16777216.0,
        }
    }
}

fn upload(
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    texture: &ID3D12Resource,
    index: u32,
    stride: usize,
    value: impl Fn(u32) -> u32,
) -> Result<()> {
    let layout = footprint(device, texture, index);
    let buffer = buffer(device, D3D12_HEAP_TYPE_UPLOAD, size(layout))?;
    let row = layout.Footprint;
    let pitch = row.RowPitch as usize;
    assert!(pitch >= row.Width as usize * stride);
    // SAFETY: write each selected texel to its mapped row, then submit after Unmap.
    unsafe {
        let mut at = std::ptr::null_mut();
        buffer.Map(0, None, Some(&mut at))?;
        let bytes = std::slice::from_raw_parts_mut(at.cast::<u8>(), size(layout) as usize);
        for (y, row_data) in bytes.chunks_exact_mut(pitch).enumerate() {
            for (x, pixel) in row_data
                .chunks_exact_mut(stride)
                .take(row.Width as usize)
                .enumerate()
            {
                pixel.copy_from_slice(
                    &value(y as u32 * row.Width + x as u32).to_le_bytes()[..stride],
                );
            }
        }
        buffer.Unmap(0, None);
        submit(device, queue, |list| {
            list.CopyTextureRegion(
                &location(texture, index, None),
                0,
                0,
                0,
                &location(&buffer, 0, Some(layout)),
                None,
            );
            list.ResourceBarrier(&[transition(texture, DST, UAV)]);
        })?;
    }
    Ok(())
}

struct Output {
    z: ID3D12Resource,
    s: ID3D12Resource,
}

impl Output {
    /// Compare the two outputs pixel by pixel, also checking the first against
    /// independent CPU values. D24 can round by a unit at a quantization tie.
    fn verify(
        &self,
        layout: [D3D12_PLACED_SUBRESOURCE_FOOTPRINT; 2],
        steps: bool,
        d24: bool,
        seed: u8,
        reference: &mut Vec<u32>,
    ) -> Result<()> {
        let [z, s] = layout.map(|l| l.Footprint);
        let w = z.Width as usize;
        let h = z.Height as usize;
        assert!(z.RowPitch as usize >= w * 4 && s.RowPitch as usize >= w);
        assert_eq!((z.Width, z.Height), (s.Width, s.Height));
        let initial = reference.is_empty();
        // SAFETY: both buffers were resolved in a completed submission. Each
        // row uses the device pitch. Padding bytes are excluded.
        unsafe {
            let (mut zp, mut sp) = (std::ptr::null_mut(), std::ptr::null_mut());
            self.z.Map(0, None, Some(&mut zp))?;
            self.s.Map(0, None, Some(&mut sp))?;
            for y in 0..h {
                let depths = std::slice::from_raw_parts(
                    zp.cast::<u8>().add(y * z.RowPitch as usize).cast::<u32>(),
                    w,
                );
                let masks =
                    std::slice::from_raw_parts(sp.cast::<u8>().add(y * s.RowPitch as usize), w);
                for x in 0..w {
                    let i = y * w + x;
                    let bits = if d24 {
                        depths[x] & 0xff_ffff
                    } else {
                        depths[x]
                    };
                    assert_eq!(masks[x], mask(i as u32) ^ seed, "stencil at ({x},{y})");
                    if initial {
                        let expected = depth(i as u32, steps);
                        if d24 {
                            let code = (f64::from(expected) * 16_777_215.0).round() as u32;
                            assert!(bits.abs_diff(code) <= 1, "D24 at ({x},{y})");
                        } else {
                            assert_eq!(bits, expected.to_bits(), "D32 at ({x},{y})");
                        }
                        reference.push(bits);
                    } else {
                        assert_eq!(bits, reference[i], "depth at ({x},{y})");
                    }
                }
            }
            self.z.Unmap(0, None);
            self.s.Unmap(0, None);
        }
        Ok(())
    }
}

fn run_case(
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    (steps, d24): (bool, bool),
    width: u32,
    height: u32,
    second: bool,
    blocks: u32,
) -> Result<()> {
    let mip = u32::from(second);
    let slice = u32::from(second);
    let levels = mip + 1;
    let slices = slice + 1;
    let index = slice * levels + mip;
    let stencil_index = levels * slices + index;
    let dsv_format = if d24 {
        DXGI_FORMAT_D24_UNORM_S8_UINT
    } else {
        DXGI_FORMAT_D32_FLOAT_S8X24_UINT
    };
    let depth_view = if steps {
        DXGI_FORMAT_R16_UINT
    } else {
        DXGI_FORMAT_R32_FLOAT
    };
    let texture = |format, flags, state| {
        resource(
            device,
            D3D12_HEAP_TYPE_DEFAULT,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(width << mip),
                Height: height << mip,
                DepthOrArraySize: slices as u16,
                MipLevels: levels as u16,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Flags: flags,
                ..Default::default()
            },
            state,
        )
    };
    let input = texture(
        if steps {
            DXGI_FORMAT_R16_TYPELESS
        } else {
            DXGI_FORMAT_R32_TYPELESS
        },
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        DST,
    )?;
    let stencil = texture(
        DXGI_FORMAT_R8_TYPELESS,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        UAV,
    )?;
    upload(
        device,
        queue,
        &input,
        index,
        if steps { 2 } else { 4 },
        |i| if steps { i } else { depth(i, false).to_bits() },
    )?;
    let target = texture(dsv_format, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, COMMON)?;
    let z = footprint(device, &target, index);
    let s = footprint(device, &target, stencil_index);
    assert_eq!((z.Footprint.Width, z.Footprint.Height), (width, height));
    assert_eq!((s.Footprint.Width, s.Footprint.Height), (width, height));
    let row_store = resource(
        device,
        D3D12_HEAP_TYPE_DEFAULT,
        &D3D12_RESOURCE_DESC {
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..crate::poolheap::buffer_desc(size(s))
        },
        UAV,
    )?;
    let scratch = buffer(device, D3D12_HEAP_TYPE_DEFAULT, size(s))?;
    let output = (0..4)
        .map(|_| {
            Ok(Output {
                z: buffer(device, D3D12_HEAP_TYPE_READBACK, size(z))?,
                s: buffer(device, D3D12_HEAP_TYPE_READBACK, size(s))?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let times = buffer(device, D3D12_HEAP_TYPE_READBACK, 8 * 8)?;
    let mut reference = Vec::with_capacity((width * height) as usize);

    // SAFETY: one immutable set of views per case. The command allocator,
    // resources, upload and readback storage live through each fence wait.
    unsafe {
        let hz = queue.GetTimestampFrequency()?;
        let mut stamps = None;
        device.CreateQueryHeap(
            &D3D12_QUERY_HEAP_DESC {
                Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                Count: 8,
                NodeMask: 0,
            },
            &mut stamps,
        )?;
        let stamps: ID3D12QueryHeap = stamps.unwrap();
        let views: ID3D12DescriptorHeap =
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 3,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                ..Default::default()
            })?;
        let depth_heap: ID3D12DescriptorHeap =
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV,
                NumDescriptors: 1,
                ..Default::default()
            })?;
        let dsv = depth_heap.GetCPUDescriptorHandleForHeapStart();
        device.CreateDepthStencilView(
            &target,
            Some(&D3D12_DEPTH_STENCIL_VIEW_DESC {
                Format: dsv_format,
                ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2DARRAY,
                Anonymous: D3D12_DEPTH_STENCIL_VIEW_DESC_0 {
                    Texture2DArray: D3D12_TEX2D_ARRAY_DSV {
                        MipSlice: mip,
                        FirstArraySlice: slice,
                        ArraySize: 1,
                    },
                },
                ..Default::default()
            }),
            dsv,
        );
        let gpu = views.GetGPUDescriptorHandleForHeapStart();
        let mut cpu = views.GetCPUDescriptorHandleForHeapStart();
        let stride =
            device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        device.CreateShaderResourceView(
            &input,
            Some(&D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: depth_view,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2DARRAY,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2DArray: D3D12_TEX2D_ARRAY_SRV {
                        MostDetailedMip: mip,
                        MipLevels: 1,
                        FirstArraySlice: slice,
                        ArraySize: 1,
                        ..Default::default()
                    },
                },
            }),
            cpu,
        );
        cpu.ptr += stride as usize;
        device.CreateUnorderedAccessView(
            &stencil,
            None,
            Some(&D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R8_UINT,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2DARRAY,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Texture2DArray: D3D12_TEX2D_ARRAY_UAV {
                        MipSlice: mip,
                        FirstArraySlice: slice,
                        ArraySize: 1,
                        ..Default::default()
                    },
                },
            }),
            cpu,
        );
        cpu.ptr += stride as usize;
        device.CreateUnorderedAccessView(
            &row_store,
            None,
            Some(&D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R8_UINT,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV {
                        NumElements: u32::try_from(size(s)).unwrap(),
                        ..Default::default()
                    },
                },
            }),
            cpu,
        );
        let draw_root = root(device, false)?;
        let draw = pipeline(device, &draw_root, dsv_format, steps)?;
        let compute_root = root(device, true)?;
        let producers = [false, true]
            .into_iter()
            .map(|direct| {
                let code = producer(direct)?;
                device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&compute_root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: code.as_ptr().cast(),
                        BytecodeLength: code.len(),
                    },
                    ..Default::default()
                })
            })
            .collect::<Result<Vec<ID3D12PipelineState>>>()?;

        let trial = |list: &ID3D12GraphicsCommandList, direct: bool, seed: u8| {
            list.SetDescriptorHeaps(&[Some(views.clone())]);
            list.SetComputeRootSignature(&compute_root);
            list.SetPipelineState(&producers[usize::from(direct)]);
            let dst = D3D12_GPU_DESCRIPTOR_HANDLE {
                ptr: gpu.ptr + u64::from(stride) * (1 + u64::from(direct)),
            };
            list.SetComputeRootDescriptorTable(0, dst);
            let constants = [width, height, s.Footprint.RowPitch, u32::from(seed)];
            list.SetComputeRoot32BitConstants(1, 4, constants.as_ptr().cast(), 0);
            list.Dispatch(width.div_ceil(8), height.div_ceil(8), 1);
            let (source, previous) = if direct {
                (&row_store, UAV)
            } else {
                list.ResourceBarrier(&[
                    transition(&stencil, UAV, SRC),
                    transition(&scratch, COMMON, DST),
                ]);
                list.CopyTextureRegion(
                    &location(&scratch, 0, Some(s)),
                    0,
                    0,
                    0,
                    &location(&stencil, index, None),
                    None,
                );
                (&scratch, DST)
            };
            list.ResourceBarrier(&[
                transition(source, previous, SRC),
                transition(&target, COMMON, DST),
            ]);
            list.CopyTextureRegion(
                &location(&target, stencil_index, None),
                0,
                0,
                0,
                &location(source, 0, Some(s)),
                None,
            );
            // Restore each producer's external UAV state. Scratch is private to A.
            let done = if direct { UAV } else { COMMON };
            list.ResourceBarrier(&[
                transition(source, SRC, done),
                transition(&target, DST, COMMON),
            ]);
            if !direct {
                list.ResourceBarrier(&[transition(&stencil, SRC, UAV)]);
            }
            list.ResourceBarrier(&[
                transition(&input, UAV, READ),
                transition(&target, COMMON, DEPTH),
            ]);
            list.SetGraphicsRootSignature(&draw_root);
            list.SetPipelineState(&draw);
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            list.SetGraphicsRootDescriptorTable(0, gpu);
            list.OMSetRenderTargets(0, None, false, Some(&dsv));
            list.RSSetViewports(&[D3D12_VIEWPORT {
                Width: width as f32,
                Height: height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]);
            list.RSSetScissorRects(&[RECT {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            }]);
            list.DrawInstanced(3, 1, 0, 0);
            list.ResourceBarrier(&[
                transition(&input, READ, UAV),
                transition(&target, DEPTH, COMMON),
            ]);
        };

        // An ABBA preflight, then optional A/A and A/B blocks alternating
        // ABBA and BAAB. The timestamp pair excludes reset and validation.
        let mut run = |phase: &str, block: u32, compare: bool| -> Result<()> {
            let order = if block % 2 == 0 {
                [false, true, true, false]
            } else {
                [true, false, false, true]
            };
            // Vary stencil from one block to the next so reusing old output fails.
            let seed = (block as u8).wrapping_mul(79)
                ^ match phase {
                    "aa" => 0x51,
                    "ab" => 0xab,
                    "warm" => 0xf3,
                    _ => 0,
                };
            submit(device, queue, |list| {
                for (slot, b) in order.into_iter().enumerate() {
                    let out = &output[slot];
                    list.ResourceBarrier(&[transition(&target, COMMON, DEPTH)]);
                    list.ClearDepthStencilView(
                        dsv,
                        D3D12_CLEAR_FLAG_DEPTH | D3D12_CLEAR_FLAG_STENCIL,
                        if b { 0.25 } else { 0.75 },
                        if b { 0xaa } else { 0x55 },
                        None,
                    );
                    list.ResourceBarrier(&[transition(&target, DEPTH, COMMON)]);
                    list.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 2 * slot as u32);
                    trial(list, b && compare, seed);
                    list.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 2 * slot as u32 + 1);
                    list.ResourceBarrier(&[transition(&target, COMMON, SRC)]);
                    for (buffer, id, layout) in [(&out.z, index, z), (&out.s, stencil_index, s)] {
                        list.CopyTextureRegion(
                            &location(buffer, 0, Some(layout)),
                            0,
                            0,
                            0,
                            &location(&target, id, None),
                            None,
                        );
                    }
                    list.ResourceBarrier(&[transition(&target, SRC, COMMON)]);
                }
                list.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 8, &times, 0);
            })?;
            for out in &output {
                out.verify([z, s], steps, d24, seed, &mut reference)?;
            }
            let mut ptr = std::ptr::null_mut();
            times.Map(0, None, Some(&mut ptr))?;
            let stamps = ptr.cast::<[u64; 8]>().read();
            times.Unmap(0, None);
            assert!(stamps.windows(2).all(|pair| pair[0] <= pair[1]));
            let ticks: [u64; 4] = std::array::from_fn(|i| stamps[2 * i + 1] - stamps[2 * i]);
            eprintln!(
                "steps={steps} d24={d24} width={width} height={height} mip={mip} slice={slice} phase={phase} block={block} hz={hz} ticks={ticks:?}"
            );
            Ok(())
        };
        run("preflight", 0, true)?;
        if blocks != 0 {
            for block in 0..4 {
                run("warm", block, true)?;
            }
            for block in 0..blocks {
                run("aa", block, false)?;
                run("ab", block, true)?;
            }
        }
    }
    Ok(())
}

#[test]
fn stencil_producers_compile() -> Result<()> {
    producer(false)?;
    producer(true)?;
    Ok(())
}

#[test]
#[ignore = "requires a hardware D3D12 adapter"]
fn paired_depth_stencil_matches_native() -> Result<()> {
    let blocks = std::env::var("PUFFIN_TWIN_BLOCKS").map_or(0, |n| n.parse::<u32>().unwrap());
    assert!(blocks == 0 || blocks >= 8 && blocks % 2 == 0);
    // SAFETY: use DXGI's preferred hardware adapter, no game session or
    // application-level device initialization.
    unsafe {
        let factory = CreateDXGIFactory2::<IDXGIFactory6>(DXGI_CREATE_FACTORY_FLAGS(0))?;
        let adapter: IDXGIAdapter1 =
            factory.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)?;
        let desc = adapter.GetDesc1()?;
        assert_eq!(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32, 0);
        eprintln!(
            "adapter={}",
            String::from_utf16_lossy(&desc.Description).trim_end_matches('\0')
        );
        let mut device = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device)?;
        let device: ID3D12Device = device.unwrap();
        let mut features = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut features).cast(),
            size_of_val(&features) as u32,
        )?;
        eprintln!(
            "PS-specified stencil reference supported={}",
            features.PSSpecifiedStencilRefSupported.as_bool()
        );
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        })?;
        // Console-only formats 118–120 use R16 steps and D24. Native
        // depth/stencil families use R32 floats for both D24 and D32.
        for mode in [(true, true), (false, true), (false, false)] {
            run_case(&device, &queue, mode, 257, 257, true, 0)?;
            run_case(&device, &queue, mode, 1712, 960, false, blocks)?;
        }
    }
    Ok(())
}
