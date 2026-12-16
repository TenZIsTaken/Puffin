"""Derive a scratch-only FSH1 comparator from the reviewed FSR1 implementation."""

from hashlib import sha256
from pathlib import Path


SOURCE = "570fd96c91bcca89eb967e8e57e4f549e46a229058ddfc602f8616da66a8ebdc"


def once(text, old, new):
    if text.count(old) != 1:
        raise ValueError(f"review the changed comparator near {old!r}")
    return text.replace(old, new)


def source():
    text = (Path(__file__).resolve().parents[1] / "replay.cpp").read_text(encoding="utf-8")
    if sha256(text.encode()).hexdigest() != SOURCE:
        raise ValueError("review the modified FSR1 comparator before adapting it")
    # Only accept our four-container envelope. The original synthetic
    # dimensions, lengths, checksum, offsets and constant checks still apply.
    text = once(text, "std::array<Span, 3> shaders;", "std::array<Span, 4> shaders;")
    text = once(text, text[text.index("        const bool promoted"):text.index("        filmic = in.word();")],
                '        require(std::memcmp(header.data(), "FSH1", 4) == 0, "expected FSH1");\n')
    text = once(text, text[text.index("        if (promoted)"):text.index("        require(filmic <= 1")], "")
    text = once(text, 'require(digest(shaders[1]) != digest(shaders[2]), "identical arms");',
                'require(digest(shaders[1]) != digest(shaders[2]) && digest(shaders[0]) != digest(shaders[3]), '
                '"identical stages");')

    # Identical fixed resources, barriers, root visibility and binding calls
    # in both arms. A and B retain separate PSOs and root objects.
    text = once(text, "const bool nativeLayout = fixed && !p.variant;", "const bool nativeLayout = !p.variant;")
    text = once(text, "if (fixed && !p.variant) {", "if (!p.variant) {")
    text = once(text, "if (nativeLayout) {", """if (nativeLayout) {
            params[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
            params[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;""")
    text = once(text, "D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER",
                "D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE | "
                "D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER")
    text = once(text, "barrier(out, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);",
                """barrier(out, D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);""")
    text = once(text, "d.VS = {p.shaders[0].data(),p.shaders[0].size()};", """const auto vs = p.shaders[fixed ? 3 : 0];
        d.VS = {vs.data(),vs.size()};""")

    # Keep C's wrong scene. D changes only cb320, used exclusively to
    # construct the six stops in the new vertex stage. Both must diverge.
    text = once(text, "        shift = gpuBuffer(", """        Bytes changed(p.payload[0].begin(), p.payload[0].end());
        const float floorValue = 1.75f;
        std::memcpy(changed.data() + 800, &floorValue, sizeof(floorValue));
        changed.resize((changed.size() + 255) & ~size_t(255));
        alteredCb[0] = gpuBuffer(changed);
        shift = gpuBuffer(""")
    text = once(text, "for (U32 i=0; i<3; ++i) list->SetGraphicsRootConstantBufferView(i+1, inputs[i]->GetGPUVirtualAddress());",
                """for (U32 i=0; i<3; ++i) {
                const auto& data = arm == 'D' && i == 0 ? alteredCb[0] : inputs[i];
                list->SetGraphicsRootConstantBufferView(i+1, data->GetGPUVirtualAddress());
            }""")
    text = once(text, 'if (p.variant) block("DEFG");', 'block("ABDA");')

    # Refuse a result path where the old validator could mislabel a fixed
    # control as a translated shader or ignore the new vertex stage.
    for obj in ("pack", "p"):
        text = once(text, f'({obj}.variant ? "FSP1" : "FSR1")', '"FSH1"')
    text = once(text, "replacement_sha256", "fixed_ps_sha256")
    text = once(text, "native_sha256", "hoisted_ps_sha256")
    text = once(text, r'"\",\"negative_control_rejected\":true,',
                r'''"\",\"fixed_vs_sha256\":\"" << hex(digest(p.shaders[0])) <<
            "\",\"hoisted_vs_sha256\":\"" << hex(digest(p.shaders[3])) <<
            "\",\"gradient_control_rejected\":true,\"negative_control_rejected\":true,''')
    text = text.replace("file.fsr", "file.fsh")
    return text
