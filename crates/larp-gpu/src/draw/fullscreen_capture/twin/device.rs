//! Exercise both private draws, reseeding, a changed CBV, and restoration.
//! No title inputs. The border outside the scissor must retain the clear.
use super::*;
use crate::host;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::core::s;

mod fixed;

fn bytecode(data: &[u8]) -> D3D12_SHADER_BYTECODE {
    D3D12_SHADER_BYTECODE {
        pShaderBytecode: data.as_ptr().cast(),
        BytecodeLength: data.len(),
    }
}

#[test]
#[ignore = "single offscreen device check, no timing"]
fn hardware_grade_twin_restores_original() {
    let h = host::offline_host().expect("hardware device");
    for variant in [grade::Variant::Constants, grade::Variant::Compact, grade::Variant::Bundle] {
        exercise(h, variant);
    }
}

fn exercise(h: &host::Host, variant: grade::Variant) {
    let d = &h.device;
    let format = DXGI_FORMAT_R8G8B8A8_UNORM;
    let c = D3D12_ROOT_CONSTANTS {
        Num32BitValues: 4,
        ..Default::default()
    };
    let vis = D3D12_SHADER_VISIBILITY_PIXEL;
    let root = host::root_signature_from_params(
        d,
        &[D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            ShaderVisibility: vis,
            Anonymous: D3D12_ROOT_PARAMETER_0 { Constants: c },
        }],
    )
    .unwrap();
    let vs = host::compile(
        "float4 main(uint i:SV_VertexID):SV_Position {return float4(i==1?3:-1,i==2?3:-1,0,1);}",
        s!("main"),
        s!("vs_5_1"),
    )
    .unwrap();
    let ps = host::compile(
        "cbuffer C:register(b0){uint4 v;} float4 main():SV_Target0 { return float4(v)/255; }",
        s!("main"),
        s!("ps_5_1"),
    )
    .unwrap();
    let alt = host::compile(
        if variant == grade::Variant::Bundle {
            fixed::SHADER
        } else if variant == grade::Variant::Compact {
            "cbuffer D:register(b131,space1){uint4 indices[6];} cbuffer R:register(b128,space1){uint red;}
            cbuffer G:register(b129,space1){uint green;} cbuffer B:register(b130,space1){uint blue;}
            float4 main():SV_Target0 { return float4(red,green,blue,indices[5].z)/255; }"
        } else {
            "cbuffer C:register(b0){uint4 v;} cbuffer R:register(b128,space1){uint red;}
        cbuffer G:register(b129,space1){uint green;} cbuffer B:register(b130,space1){uint blue;}
        float4 main():SV_Target0 { return float4(red,green,blue,v.w)/255; }"
        },
        s!("main"),
        s!("ps_5_1"),
    )
    .unwrap();
    let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        // SAFETY: root lives through PSO creation and execution.
        pRootSignature: unsafe { std::mem::transmute_copy(&root) },
        VS: bytecode(&vs),
        PS: bytecode(&ps),
        SampleMask: u32::MAX,
        RasterizerState: D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: D3D12_CULL_MODE_NONE,
            DepthClipEnable: true.into(),
            ..Default::default()
        },
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        NumRenderTargets: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    };
    desc.RTVFormats[0] = format;
    desc.BlendState.RenderTarget[0].RenderTargetWriteMask = 15;
    // SAFETY: all descriptor pointers reference live data.
    let pso: ID3D12PipelineState = unsafe { d.CreateGraphicsPipelineState(&desc).unwrap() };
    let twin = grade::test_variant(
        d,
        &desc,
        &[D3D12_ROOT_PARAMETER1 {
            ShaderVisibility: vis,
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER1_0 { Constants: c },
        }],
        &alt,
        variant,
    );
    let texture = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 19,
        Height: 13,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: desc.SampleDesc,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let shape = shape(texture).unwrap();
    let (upload, map) = h
        .upload_buffer(crate::hostmem::Pool::Diagnostics, 1024)
        .unwrap();
    let words = [31u32, 63, 95, 127];
    let mut args = RootArgs::default();
    args.begin();
    args.changed_words(0, &words);
    let stable = snapshot(&twin.parameters, &args).unwrap();
    let list = h.new_list().unwrap();
    let mut real: Option<ID3D12Resource> = None;
    // SAFETY: private 1 KiB mapping contains four aligned constant blocks.
    // The test retains upload and all other resources until the fence.
    let base = unsafe {
        map.write_bytes(0, 1024);
        for (i, value) in [31u32, 63, 95, 191].into_iter().enumerate() {
            map.add(i * 256).cast::<u32>().write(value);
        }
        for (i, shift) in [4u32, 8, 12].into_iter().enumerate() {
            map.cast::<u32>().add(4 + i).write(shift);
        }
        d.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            },
            D3D12_HEAP_FLAG_NONE,
            &texture,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            None,
            &mut real,
        )
        .unwrap();
        upload.GetGPUVirtualAddress()
    };
    let real = real.unwrap();
    let targets = Pair::allocate(&real, None, &twin).unwrap();
    let l = &list.list;
    // SAFETY: this fresh list owns all state, and uses matching RTV formats.
    unsafe {
        l.RSSetViewports(&[D3D12_VIEWPORT {
            Width: 19.,
            Height: 13.,
            MaxDepth: 1.,
            ..Default::default()
        }]);
        l.RSSetScissorRects(&[RECT {
            left: 2,
            top: 1,
            right: 17,
            bottom: 12,
        }]);
        l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        l.OMSetRenderTargets(1, Some(&targets.original), false, None);
        l.ClearRenderTargetView(targets.original, &[1.; 4], None);
    }
    list.note_gpu_work();
    let views = (variant == grade::Variant::Bundle).then(|| fixed::Views::new(h, l));
    apply(l, &root, &pso, &stable, &[]);
    let draw = Draw::Direct([3, 1, 0, 0]);
    targets.draw(&list, &real, draw);
    let mut results = vec![copy(&list, &targets.texture, shape).unwrap()];
    let mut checked = Vec::new();
    let compact = variant == grade::Variant::Compact;
    // Fixed includes a wrong table of the correct SRV shapes, then the
    // original immutable run again before restoring the control.
    let trials = if views.is_some() { 4 } else if compact { 3 } else { 2 };
    for (red, alpha) in [(base, 127), (base + 768, 127), (base, 79), (base, 127)]
        .into_iter().take(trials)
    {
        let mut extra = vec![red, base + 256, base + 512];
        if compact {
            let proof = compact::Packet::test_slots(alpha).stage(&list, &upload).unwrap();
            extra.push(proof.gpu);
            checked.push(proof);
        }
        apply(
            l,
            &twin.root,
            &twin.pso,
            &stable,
            &extra,
        );
        if let Some(views) = &views {
            apply_bundle(l, stable.len() as u32, views.lease(alpha == 79));
        }
        targets.draw(&list, &real, draw);
        apply(l, &root, &pso, &stable, &[]);
        results.push(copy(&list, &targets.texture, shape).unwrap());
    }
    results.push(copy(&list, &real, shape).unwrap());
    // SAFETY: relies on the actual restored render target, PSO and roots.
    unsafe { l.DrawInstanced(3, 1, 0, 0) };
    results.push(copy(&list, &real, shape).unwrap());
    list.close();
    h.execute(&[&list]);
    list.release();
    // SAFETY: synchronous completion precedes reading all images and CBVs.
    unsafe { d.GetDeviceRemovedReason().unwrap() };
    drop(views);
    for proof in checked {
        let mut data = String::new();
        proof.save(&mut data).unwrap();
        assert!(data.contains("raw_shift_slots=[4, 5, 6]"));
        assert!(data.contains("raw_shift_bytes=[4, 8, 12]"));
    }
    let clear = results.len() - 2;
    for (i, image) in results.into_iter().enumerate() {
        let mut data = Vec::new();
        image.write(&mut data).unwrap();
        assert_eq!(data.len(), 19 * 13 * 4);
        for (n, pixel) in data.chunks_exact(4).enumerate() {
            let inside = (2..17).contains(&(n % 19)) && (1..12).contains(&(n / 19));
            let color = if !inside || i == clear {
                [255; 4]
            } else {
                [if i == 2 { 191 } else { 31 }, 63, 95, if i == 3 { 79 } else { 127 }]
            };
            assert_eq!(pixel, color, "image={i} pixel={n}");
        }
    }
}
