use super::*;

fn fixture() -> (D3D12_GRAPHICS_PIPELINE_STATE_DESC, D3D12_INPUT_ELEMENT_DESC) {
    let g = GraphicsState::default();
    let mut d = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        BlendState: g.blend,
        SampleMask: 0x8765_4321,
        RasterizerState: g.rasterizer,
        DepthStencilState: g.depth,
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        NumRenderTargets: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    };
    d.InputLayout.NumElements = 1;
    d.RTVFormats[0] = DXGI_FORMAT_R10G10B10A2_UNORM;
    d.DepthStencilState.DepthEnable = false.into();
    let e = D3D12_INPUT_ELEMENT_DESC {
        Format: DXGI_FORMAT_R32G32_FLOAT,
        ..Default::default()
    };
    (d, e)
}

#[test]
fn field_offsets_preserve_disabled_slots_signed_bias_and_float_bits() {
    let (mut d, e) = fixture();
    d.BlendState.IndependentBlendEnable = true.into();
    for (i, t) in d.BlendState.RenderTarget.iter_mut().enumerate() {
        t.SrcBlend = D3D12_BLEND(i as i32 + 1);
        t.LogicOp = D3D12_LOGIC_OP(i as i32);
        t.RenderTargetWriteMask = 15 - i as u8;
    }
    d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    d.RasterizerState.FrontCounterClockwise = true.into();
    d.RasterizerState.DepthBias = -93;
    d.RasterizerState.DepthBiasClamp = -0.0;
    d.RasterizerState.SlopeScaledDepthBias = 0.625;
    d.DepthStencilState.StencilReadMask = 0x96;
    d.DepthStencilState.StencilWriteMask = 0x12;
    d.DepthStencilState.FrontFace.StencilFailOp = D3D12_STENCIL_OP_INCR;
    d.DepthStencilState.BackFace.StencilPassOp = D3D12_STENCIL_OP_DECR;
    d.RTVFormats[7] = DXGI_FORMAT_R16G16_FLOAT;
    d.DSVFormat = DXGI_FORMAT_D32_FLOAT;
    let bytes = state(&d, &e, b"POSITION").unwrap();
    assert_eq!(bytes.len(), 556);
    assert_eq!(&bytes[..8], b"PFPSO001");
    assert_eq!(&bytes[548..], b"POSITION");
    let words: Vec<_> = bytes[8..548]
        .chunks_exact(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
        .collect();
    assert_eq!(&words[..2], &[0, 1]);
    for i in 0..8 {
        let first = 2 + i * 10;
        let i = i as u32;
        assert_eq!(
            &words[first..first + 10],
            &[0, 0, i + 1, 1, 1, 2, 1, 1, i, 15 - i]
        );
    }
    assert_eq!(
        &words[82..94],
        &[
            0x8765_4321,
            3,
            1,
            1,
            (-93i32) as u32,
            0x8000_0000,
            0.625f32.to_bits(),
            1,
            0,
            0,
            0,
            0
        ]
    );
    assert_eq!(
        &words[94..108],
        &[0, 1, 2, 0, 0x96, 0x12, 7, 1, 1, 8, 1, 1, 8, 8]
    );
    assert_eq!(&words[108..119], &[0, 3, 1, 24, 0, 0, 0, 0, 0, 0, 34]);
    assert_eq!(&words[119..127], &[40, 1, 0, 0, 0, 0, 0, 0]);
    assert_eq!(&words[127..], &[1, 0, 16, 0, 0, 0, 0, 8]);
}

#[test]
fn semantic_bytes_are_owned_and_unambiguous() {
    let (mut d, mut e) = fixture();
    let a = CString::new("POSITION").unwrap();
    let b = a.clone();
    e.SemanticName = PCSTR(a.as_ptr().cast());
    d.InputLayout.pInputElementDescs = &e;
    let first = state(&d, &e, a.to_bytes()).unwrap();
    let other = D3D12_INPUT_ELEMENT_DESC {
        SemanticName: PCSTR(b.as_ptr().cast()),
        ..e
    };
    d.InputLayout.pInputElementDescs = &other;
    assert_eq!(state(&d, &other, b.to_bytes()).unwrap(), first);
    for name in [b"Position".as_slice(), b"POSITION0", b"POSITION\0", b""] {
        assert!(state(&d, &other, name).is_none());
    }
    e.InstanceDataStepRate = 1;
    assert!(state(&d, &e, POSITION).is_none());
    e.InstanceDataStepRate = 0;
    e.AlignedByteOffset = u32::MAX;
    assert!(state(&d, &e, POSITION).is_none());
    e.AlignedByteOffset = 0;
    e.Format = DXGI_FORMAT_R32G32_TYPELESS;
    assert!(state(&d, &e, POSITION).is_none());
}

#[test]
fn unsupported_hidden_state_has_no_archive() {
    let mutations: &[fn(&mut D3D12_GRAPHICS_PIPELINE_STATE_DESC)] = &[
        |d| d.RTVFormats[0] = DXGI_FORMAT_R10G10B10A2_TYPELESS,
        |d| d.RTVFormats[7] = DXGI_FORMAT_R32_TYPELESS,
        |d| d.DSVFormat = DXGI_FORMAT_R32_FLOAT,
        |d| d.RasterizerState.SlopeScaledDepthBias = f32::NAN,
        |d| d.RasterizerState.DepthBiasClamp = f32::INFINITY,
        |d| d.InputLayout.NumElements = 2,
        |d| d.StreamOutput.NumStrides = 1,
        |d| d.StreamOutput.RasterizedStream = 1,
        |d| d.CachedPSO.CachedBlobSizeInBytes = 1,
        |d| d.GS.BytecodeLength = 4,
        |d| d.HS.BytecodeLength = 4,
        |d| d.DS.BytecodeLength = 4,
        |d| d.BlendState.RenderTarget[4].DestBlend = D3D12_BLEND(12),
        |d| d.BlendState.RenderTarget[7].LogicOp = D3D12_LOGIC_OP(-1),
        |d| d.DepthStencilState.BackFace.StencilFunc = D3D12_COMPARISON_FUNC(9),
        |d| d.NodeMask = 1,
        |d| d.Flags = D3D12_PIPELINE_STATE_FLAGS(1),
    ];
    for change in mutations {
        let (mut d, e) = fixture();
        change(&mut d);
        assert!(state(&d, &e, POSITION).is_none());
    }
}

// A synthetic DXBC envelope with one constants parameter and one sampler.
// The production blob itself comes directly from the accepted serializer.
fn root() -> Vec<u8> {
    let mut out = b"DXBC".to_vec();
    out.extend([0u8; 16]);
    for word in [1u32, 144, 1, 36] {
        out.extend(word.to_le_bytes());
    }
    out.extend(b"RTS0");
    for word in [100u32, 2, 1, 24, 1, 48, 1, 1, 1, 36, 0, 1, 4] {
        out.extend(word.to_le_bytes());
    }
    out.extend([0u8; 52]);
    out
}

#[test]
fn cache_placement_suffix_and_trial_root_are_not_the_original() {
    let flags = D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
    let bytes = root();
    let ok = |b: &[u8]| root_matches(b, 1, 1, flags);
    assert!(ok(&bytes));
    for n in 0..bytes.len() {
        assert!(!ok(&bytes[..n]));
    }
    assert!(!root_matches(&bytes, 4, 1, flags));
    assert!(!root_matches(&bytes, 1, 0, flags));
    assert!(!root_matches(&bytes, 1, 1, D3D12_ROOT_SIGNATURE_FLAG_NONE));
    for index in [0, 20, 24, 28, 32, 36, 40, 44, 48, 52, 56, 60, 64] {
        let mut wrong = bytes.clone();
        wrong[index] ^= 1;
        assert!(!ok(&wrong), "offset {index}");
    }
    let mut appended = bytes;
    appended.extend([9, 8, 7, 6]);
    assert!(!ok(&appended));
}

#[test]
fn reports_only_one_complete_immutable_set_in_canonical_order() {
    let original = Original {
        root: Arc::from(root()),
        vs: vec![10; 9].into(),
        ps: vec![20; 7].into(),
        state: vec![30; 556].into(),
    };
    let mut emitted = Vec::new();
    let mut report = "earlier\n".to_string();
    original
        .emit(&mut report, |name, data| {
            emitted.push((name.to_owned(), data.to_vec()));
            Ok(())
        })
        .unwrap();
    let lines: Vec<_> = report.lines().collect();
    assert_eq!(lines.len(), 5);
    assert_eq!(lines[0], "earlier");
    assert_eq!(emitted.len(), 4);
    for (i, name) in [
        "pso_root.bin",
        "pso_vs.dxil",
        "pso_ps.dxil",
        "pso_state.bin",
    ]
    .iter()
    .enumerate()
    {
        let (path, data) = &emitted[i];
        assert_eq!(path, name);
        let key = name.split_once('.').unwrap().0;
        assert_eq!(
            lines[i + 1],
            format!("{key}={},{}", data.len(), blake3::hash(data))
        );
    }
    for refused in 0..4 {
        let mut seen = 0;
        let mut refused_report = String::new();
        let result = original.emit(&mut refused_report, |_, _| {
            if seen == refused {
                return Err(io::Error::other("full"));
            }
            seen += 1;
            Ok(())
        });
        assert!(result.is_err() && refused_report.is_empty());
    }
}
