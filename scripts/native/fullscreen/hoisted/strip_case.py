"""Synthetic IA variant of the observed single-triangle strip invocation."""

import struct

from adapter import once


# Slot zero contains six R32G32_FLOAT UV pairs with no padding. The first
# three define a smaller triangle with the same handedness and mapping.
VERTICES = struct.pack("<12f", 0, 0, 1, 0, 0, 1, 0, 0, 2, 0, 0, 2)
DRAW = [3, 1, 3, 0]
WRONG_DRAW = [3, 1, 0, 0]


def vertex(code):
    return once(code, """main(uint id : SV_VertexID) {
    float2 uv = float2((id << 1u) & 2u, id & 2u);""", "main(float2 uv : POSITION) {")


def source(text):
    """Adapt only the generated FSH1 source. All substitutions are mandatory."""
    text = text.replace("FSH1", "FST1")
    text = once(text, "std::array<Span, 4> shaders;", """std::array<Span, 4> shaders;
    Span vertices;""")
    text = once(text, "        for (U32 i = 0; i < count; ++i) {\n            require(in.word()",
                """        constexpr float expectedVertices[]{0,0,1,0,0,1, 0,0,2,0,0,2};
        static_assert(sizeof(expectedVertices) == 48);
        require(in.word() == sizeof(expectedVertices), "strip vertex byte count");
        vertices = in.take(sizeof(expectedVertices));
        require(std::memcmp(vertices.data(), expectedVertices, sizeof(expectedVertices)) == 0,
            "strip vertex data or offset");
        for (U32 i = 0; i < count; ++i) {
            require(in.word()""")
    text = once(text, "    Bytes expected;", """    Bytes expected;
    Resource vertexBuffer;
    Bytes wrongExpected;
    Hash wrongHash{};
    U64 wrongPixels = 0;""")
    text = once(text, "    void initialize() {", """    void initialize() {
        vertexBuffer = gpuBuffer(p.vertices);""")

    # A uses the original bindless PS. Both arms use the same two-component
    # slot and the original UV-to-position transform. The rasterizer exposes
    # an accidental winding reversal even though the FSR1 list has no culling.
    text = once(text, "const bool nativeLayout = !p.variant;", "const bool nativeLayout = fixed && !p.variant;")
    text = once(text, "        if (!p.variant) {", "        if (fixed && !p.variant) {")
    text = once(text, "        ComPtr<ID3DBlob> code, errors;", """        layout.Flags |= D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
        ComPtr<ID3DBlob> code, errors;""")
    text = once(text, "        d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;", """        D3D12_INPUT_ELEMENT_DESC position{"POSITION",0,DXGI_FORMAT_R32G32_FLOAT,
            0,0,D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,0};
        d.InputLayout = {&position, 1};
        d.RasterizerState.CullMode = D3D12_CULL_MODE_BACK;
        d.RasterizerState.FrontCounterClockwise = FALSE;""")
    text = once(text, "list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);",
                """list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        const D3D12_VERTEX_BUFFER_VIEW vb{vertexBuffer->GetGPUVirtualAddress(), U32(p.vertices.size()), 8};
        list->IASetVertexBuffers(0,1,&vb);""")
    text = once(text, "const bool fixed = arm != 'A';", "const bool fixed = arm != 'A' && arm != 'X';")
    text = once(text, "        list->DrawInstanced(3,1,0,0);", """        if (arm == 'X' || arm == 'Y') list->DrawInstanced(3,1,0,0);
        else list->DrawInstanced(3,1,3,0);""")
    # X is the original strip PSO and Y the hoisted strip PSO. Each
    # changes only StartVertexLocation to zero. Keep this outside timing.
    text = once(text, '        block("ABDA");', """        block("ABDA");
        block("XYAB");""")
    text = once(text, "            } else if (order[i] == 'C'", """            } else if (order[i] == 'X' || order[i] == 'Y') {
                require(actual != expected, "offset control matched original");
                const U64 pixels = U64(p.width) * p.height;
                U64 covered = 0;
                for (size_t j = 0; j < actual.size(); j += 8) {
                    U64 value{};
                    std::memcpy(&value, actual.data() + j, 8);
                    // Pixel centers on the diagonal may depend on the edge
                    // inclusion rule. Everywhere else the answer is exact.
                    const U64 x = (j/8) % p.width, y = (j/8) / p.width;
                    const U64 side = (2*x+1)*p.height + (2*y+1)*p.width;
                    if (value == 0xcc00cc00cc00cc00ull) {
                        require(side >= 2*pixels, "hole in wrong-offset strip");
                        continue;
                    }
                    require(side <= 2*pixels, "wrong-offset strip leaked");
                    for (U32 channel = 0; channel < 4; ++channel) {
                        const auto bits = U32(value >> (16*channel)) & 0xffff;
                        require((bits & 0x7c00) != 0x7c00 && bits != 0xcc00, "invalid wrong-offset pixel");
                    }
                    ++covered;
                }
                require(covered == pixels/2 || covered == (pixels+1)/2, "wrong-offset strip coverage");
                if (order[i] == 'X') {
                    wrongPixels = covered;
                    wrongExpected = actual;
                    wrongHash = digest(actual);
                } else {
                    require(covered == wrongPixels && actual == wrongExpected, "wrong-offset strips diverged");
                    Bytes{}.swap(wrongExpected);
                }
            } else if (order[i] == 'C'""")
    text = once(text, "fixed_ps_sha256", "replacement_sha256")
    text = once(text, "fixed_vs_sha256", "original_strip_vs_sha256")
    text = once(text, r'"\",\"gradient_control_rejected\":true,', r'''"\",\"topology\":5,\"draw\":[3,1,3,0],\"vertex_stride\":8,\"vertex_data_sha256\":\"" <<
            hex(digest(p.vertices)) << "\",\"wrong_offset_draw\":[3,1,0,0],\"wrong_offset_pixels\":" << wrongPixels <<
            ",\"wrong_offset_sha256\":\"" << hex(wrongHash) <<
            "\",\"gradient_control_rejected\":true,''')
    return text
