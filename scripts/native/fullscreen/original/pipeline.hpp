#pragma once
// Original grading PSO only. The caller must also verify the sealed inventory,
// single submission and physical payloads. No draw or candidate PSO here.
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <bcrypt.h>
#include <d3d12.h>
#include <wrl/client.h>
#include <array>
#include <bit>
#include <cstdint>
#include <cstring>
#include <filesystem>
#include <memory>
#include <span>
#include <sstream>
#include <stdexcept>
#include <string_view>
#include <vector>

#pragma comment(lib, "bcrypt.lib")

namespace original {

struct Pipeline {
    Microsoft::WRL::ComPtr<ID3D12RootSignature> root;
    Microsoft::WRL::ComPtr<ID3D12PipelineState> state;
    bool indexed;
};

namespace pipeline_detail {
using Data = std::vector<unsigned char>;
using View = std::span<const unsigned char>;
using Word = std::uint32_t;

inline void check(bool ok, const char* why) {
    if (!ok) throw std::runtime_error(why);
}

inline void success(HRESULT hr, const char* where) {
    if (hr != S_OK) {
        std::ostringstream out;
        out << where << " failed 0x" << std::hex << static_cast<Word>(hr);
        throw std::runtime_error(out.str());
    }
}

inline Data load(const std::filesystem::path& path, DWORD limit) {
    const HANDLE file = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr,
        OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN, nullptr);
    check(file != INVALID_HANDLE_VALUE, "cannot open original PSO input");
    const std::unique_ptr<void, decltype(&CloseHandle)> owner(file, CloseHandle);
    BY_HANDLE_FILE_INFORMATION info{};
    check(GetFileType(file) == FILE_TYPE_DISK && GetFileInformationByHandle(file, &info) &&
          !(info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) &&
          info.nNumberOfLinks == 1 && info.nFileSizeHigh == 0 &&
          info.nFileSizeLow > 0 && info.nFileSizeLow <= limit, "unsafe original PSO input");
    Data bytes(info.nFileSizeLow);
    DWORD got = 0;
    check(ReadFile(file, bytes.data(), info.nFileSizeLow, &got, nullptr) &&
          got == info.nFileSizeLow, "short original PSO input");
    return bytes;
}

// The packed VS container has unaligned DXBC parts. Do not cast them to
// native structs. All of these formats are little endian Windows records.
inline Word word(View data, size_t offset) {
    Word result;
    check(offset <= data.size() && data.size() - offset >= sizeof(result), "truncated PSO word");
    std::memcpy(&result, data.data() + offset, sizeof(result));
    return result;
}

template<size_t N>
inline std::array<View, N> parts(View data, const char* const (&names)[N]) {
    size_t cursor = 32 + 4 * N;
    check(data.size() >= cursor && std::memcmp(data.data(), "DXBC", 4) == 0 &&
          word(data, 20) == 1 && word(data, 24) == data.size() && word(data, 28) == N,
          "invalid original DXBC");
    std::array<View, N> result{};
    for (size_t i = 0; i < N; ++i) {
        check(word(data, 32 + 4 * i) == cursor && data.size() - cursor >= 8 &&
              std::memcmp(data.data() + cursor, names[i], 4) == 0, "DXBC part type or offset");
        const Word n = word(data, cursor + 4);
        cursor += 8;
        check(n > 0 && n <= data.size() - cursor, "DXBC part size");
        result[i] = data.subspan(cursor, n);
        cursor += n;
    }
    check(cursor == data.size(), "unaccounted DXBC bytes");
    return result;
}

// A PSV declaration cannot prove the absence of stores or constrain an
// arbitrary heap index. Pin the actual bytes going to the driver, even
// after the independent Python BLAKE3 verification.
inline void pin(View data, std::string_view expected) {
    unsigned char digest[32]{};
    check(expected.size() == 64 && data.size() <= 16960 &&
          BCryptHash(BCRYPT_SHA256_ALG_HANDLE, nullptr, 0, const_cast<PUCHAR>(data.data()),
                     static_cast<ULONG>(data.size()), digest, sizeof(digest)) == 0,
          "original shader SHA-256");
    constexpr char hex[] = "0123456789abcdef";
    for (size_t i = 0; i < sizeof(digest); ++i) {
        check(expected[2 * i] == hex[digest[i] >> 4] &&
              expected[2 * i + 1] == hex[digest[i] & 15], "unreviewed original shader");
    }
}

inline void shader(View data, bool pixel, bool indexed) {
    check(data.size() == (pixel ? 16960u : indexed ? 3641u : 3697u), "original shader size");
    constexpr const char* names[] = {"SFI0", "ISG1", "OSG1", "PSV0", "HASH", "DXIL"};
    const auto chunks = parts(data, names);
    const auto features = chunks[0], psv = chunks[3], dx = chunks[5];
    check(features.size() == 8 && word(features, 0) == ((pixel || indexed) ? 1u << 25 : 0u) &&
          word(features, 4) == 0 && chunks[4].size() == 20, "shader indexing declaration");
    check(dx.size() >= 28 && dx.size() % 4 == 0 && word(dx, 0) == (pixel ? 0x66u : 0x10066u) &&
          word(dx, 4) == dx.size() / 4 && std::memcmp(dx.data() + 8, "DXIL", 4) == 0 &&
          word(dx, 12) == 0x106 && word(dx, 16) == 16 && word(dx, 20) == dx.size() - 24 &&
          word(dx, 24) == 0xdec04342, "original stage or bitcode envelope");

    const Word header = pixel ? 52u : 48u;
    const Word count = pixel ? 6u : indexed ? 2u : 3u;
    check(word(psv, 0) == header && word(psv, 4 + header) == count &&
          word(psv, 8 + header) == 24, "original shader resource count");
    size_t cursor = header + 12;
    auto binding = [&](Word type, Word space, Word reg, Word kind) {
        check(word(psv, cursor) == type && word(psv, cursor + 4) == space &&
              word(psv, cursor + 8) == reg && word(psv, cursor + 12) == reg &&
              word(psv, cursor + 16) == kind && word(psv, cursor + 20) == 0,
              "original shader resource mismatch");
        cursor += 24;
    };
    binding(2, 0, 0, 13);  // b0
    if (pixel) {
        for (Word s = 0; s < 3; ++s) binding(1, 0, s, 14);
        binding(4, 1, 252, 11);
        binding(4, 1, 253, 11);
        pin(data, "3f8f6d98b5080bb337212e0bde2cf40dd069fbb05be940c1905b0864f3c0258c");
    } else {
        binding(2, 1, 128, 13);
        if (!indexed) binding(3, 2, 0, 2);
        pin(data, indexed ? "62b16c2b97dce8822a690e5900743ee484154da422c060e76d4b8041e0380ae7"
                          : "c1bd9d7b275ccd4b2128b1d34d4f3487e76e890cc0336ba0adbbf7c7db6dc37a");
    }
}

// Build an independent expected signature and require the canonical v1.1
// serialization, including the DXBC checksum, to match in full. Never
// substitute these bytes for the actual archived root.
inline void root_signature(View data, bool indexed) {
    constexpr const char* names[] = {"RTS0"};
    const View raw = parts(data, names)[0];
    const UINT n = indexed ? 5u : 6u;
    const Word flags = word(raw, 20);
    check(raw.size() == (indexed ? 320u : 364u) && word(raw, 0) == 2 &&
          word(raw, 4) == n && word(raw, 12) == 3 && (flags == 0xc1d || flags == 0xf1d),
          "original root header, flags or size");
    // IA, deny HS/DS/GS, both heap-indexing flags. Mesh hosts also deny AS/MS.
    D3D12_ROOT_PARAMETER1 parameters[6]{};
    const D3D12_DESCRIPTOR_RANGE1 texture{
        D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 0, 2, D3D12_DESCRIPTOR_RANGE_FLAG_DATA_VOLATILE, 0};
    const D3D12_DESCRIPTOR_RANGE1 lists{
        D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 252, 1,
        D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE, 0};
    parameters[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
    parameters[0].Constants = {0, 0, indexed ? 4u : 12u};
    parameters[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_VERTEX;
    parameters[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV;
    parameters[1].Descriptor = {128, 1, D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE};
    parameters[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_VERTEX;
    if (!indexed) {
        parameters[2].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        parameters[2].DescriptorTable = {1, &texture};
        parameters[2].ShaderVisibility = D3D12_SHADER_VISIBILITY_VERTEX;
    }
    const UINT ps = n - 3;
    parameters[ps].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
    parameters[ps].Constants = {0, 0, 12};
    parameters[ps + 1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
    parameters[ps + 1].DescriptorTable = {1, &lists};
    parameters[ps + 2].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
    parameters[ps + 2].Descriptor = {253, 1, D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE};
    for (UINT i = ps; i < n; ++i) parameters[i].ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;

    constexpr D3D12_FILTER filters[] = {D3D12_FILTER_MIN_MAG_MIP_POINT,
        D3D12_FILTER_MIN_MAG_LINEAR_MIP_POINT, D3D12_FILTER_MIN_MAG_MIP_LINEAR};
    D3D12_STATIC_SAMPLER_DESC samplers[3]{};
    for (UINT i = 0; i < 3; ++i) {
        samplers[i] = {filters[i], D3D12_TEXTURE_ADDRESS_MODE_CLAMP, D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            D3D12_TEXTURE_ADDRESS_MODE_CLAMP, 0.0f, 1, D3D12_COMPARISON_FUNC_NEVER,
            D3D12_STATIC_BORDER_COLOR_TRANSPARENT_BLACK, 0.0f, 12.0f, i, 0, D3D12_SHADER_VISIBILITY_PIXEL};
    }
    D3D12_VERSIONED_ROOT_SIGNATURE_DESC desc{};
    desc.Version = D3D_ROOT_SIGNATURE_VERSION_1_1;
    desc.Desc_1_1 = {n, parameters, 3, samplers, static_cast<D3D12_ROOT_SIGNATURE_FLAGS>(flags)};
    Microsoft::WRL::ComPtr<ID3DBlob> canonical;
    success(D3D12SerializeVersionedRootSignature(&desc, canonical.GetAddressOf(), nullptr),
            "original root proof");
    check(canonical.Get() != nullptr && canonical->GetBufferSize() == data.size() &&
          std::memcmp(canonical->GetBufferPointer(), data.data(), data.size()) == 0,
          "original root arguments, flags, samplers or serialization changed");
}

inline bool color(Word f) {
    return f == 0 || (f >= 2 && f <= 4) || (f >= 6 && f <= 8) || (f >= 10 && f <= 14) ||
           (f >= 16 && f <= 18) || (f >= 24 && f <= 26) || (f >= 28 && f <= 32) ||
           (f >= 34 && f <= 38) || (f >= 41 && f <= 43) || (f >= 49 && f <= 52) ||
           f == 54 || (f >= 56 && f <= 59) || (f >= 61 && f <= 65) ||
           f == 87 || f == 88 || f == 91 || f == 93;
}

// PFPSO001 uses one DWORD per scalar regardless of native struct padding.
// Preserve even inactive target slots, stencil faces and signed zeroes.
inline D3D12_GRAPHICS_PIPELINE_STATE_DESC decode(View data, D3D12_INPUT_ELEMENT_DESC& input) {
    check(data.size() == 556 && std::memcmp(data.data(), "PFPSO001", 8) == 0 &&
          std::memcmp(data.data() + 548, "POSITION", 8) == 0, "original PSO schema");
    Word w[135];
    std::memcpy(w, data.data() + 8, sizeof(w));
    D3D12_GRAPHICS_PIPELINE_STATE_DESC d{};
    auto boolean = [](Word v) {
        check(v <= 1, "invalid original PSO boolean");
        return static_cast<BOOL>(v);
    };
    auto scalar = [](Word v) {
        check((v & 0x7f800000u) != 0x7f800000u, "nonfinite rasterizer setting");
        return std::bit_cast<float>(v);
    };
    check(w[0] == 0 && w[2] == 0 && w[3] == 0 && w[11] == 15 && (w[82] & 1),
          "original color output");
    d.BlendState.AlphaToCoverageEnable = boolean(w[0]);
    d.BlendState.IndependentBlendEnable = boolean(w[1]);
    for (size_t i = 0; i < 8; ++i) {
        const Word* t = w + 2 + 10 * i;
        auto factor = [t](Word v) {
            check((v == 0 && t[0] == 0) || (v >= 1 && v <= 11) || (v >= 14 && v <= 21),
                  "original blend factor");
            return static_cast<D3D12_BLEND>(v);
        };
        auto operation = [t](Word v) {
            check((v == 0 && t[0] == 0) || (v >= 1 && v <= 5), "original blend operation");
            return static_cast<D3D12_BLEND_OP>(v);
        };
        check(t[8] < 16 && t[9] <= 15, "original logic operation or write mask");
        d.BlendState.RenderTarget[i] = {boolean(t[0]), boolean(t[1]), factor(t[2]), factor(t[3]),
            operation(t[4]), factor(t[5]), factor(t[6]), operation(t[7]),
            static_cast<D3D12_LOGIC_OP>(t[8]), static_cast<UINT8>(t[9])};
    }
    d.SampleMask = w[82];
    check((w[83] == 2 || w[83] == 3) && w[84] >= 1 && w[84] <= 3 &&
          (w[92] == 0 || (w[92] <= 16 && std::has_single_bit(w[92]))) && w[93] <= 1,
          "original rasterizer settings");
    d.RasterizerState = {static_cast<D3D12_FILL_MODE>(w[83]), static_cast<D3D12_CULL_MODE>(w[84]),
        boolean(w[85]), std::bit_cast<INT>(w[86]), scalar(w[87]), scalar(w[88]), boolean(w[89]),
        boolean(w[90]), boolean(w[91]), w[92], static_cast<D3D12_CONSERVATIVE_RASTERIZATION_MODE>(w[93])};
    check(w[94] == 0 && w[95] <= 1 && w[96] <= 8 && w[97] == 0 && w[98] <= 255 && w[99] <= 255,
          "original depth or stencil settings");
    auto face = [](const Word* f) -> D3D12_DEPTH_STENCILOP_DESC {
        check(f[0] <= 8 && f[1] <= 8 && f[2] <= 8 && f[3] <= 8, "original stencil face");
        return {static_cast<D3D12_STENCIL_OP>(f[0]), static_cast<D3D12_STENCIL_OP>(f[1]),
                static_cast<D3D12_STENCIL_OP>(f[2]), static_cast<D3D12_COMPARISON_FUNC>(f[3])};
    };
    d.DepthStencilState = {boolean(w[94]), static_cast<D3D12_DEPTH_WRITE_MASK>(w[95]),
        static_cast<D3D12_COMPARISON_FUNC>(w[96]), boolean(w[97]), static_cast<UINT8>(w[98]),
        static_cast<UINT8>(w[99]), face(w + 100), face(w + 104)};
    check(w[108] <= 2 && w[109] == 3 && w[110] == 1 && w[111] == 24,
          "original topology or color attachment");
    d.IBStripCutValue = static_cast<D3D12_INDEX_BUFFER_STRIP_CUT_VALUE>(w[108]);
    d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    d.NumRenderTargets = 1;
    for (size_t i = 0; i < 8; ++i) {
        check(color(w[111 + i]), "original RTV format");
        d.RTVFormats[i] = static_cast<DXGI_FORMAT>(w[111 + i]);
    }
    check(w[119] == 0 || w[119] == 20 || w[119] == 40 || w[119] == 45 || w[119] == 55,
          "original DSV format");
    d.DSVFormat = static_cast<DXGI_FORMAT>(w[119]);
    check(w[120] == 1 && w[121] == 0 && w[122] == 0 && w[123] == 0 &&
          w[124] == 0 && w[125] == 0 && w[126] == 0, "samples, nodes, flags or stream output");
    d.SampleDesc = {1, 0};
    check(w[127] == 1 && w[128] == 0 && w[129] == 16 && w[130] == 0 &&
          w[131] == 0 && w[132] == 0 && w[133] == 0 && w[134] == 8, "original vertex input");
    input = {"POSITION", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 0, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0};
    d.InputLayout = {&input, 1};
    return d;
}
} // namespace pipeline_detail

inline Pipeline make(ID3D12Device* device, const std::filesystem::path& dir) {
    namespace detail = pipeline_detail;
    detail::check(device != nullptr, "missing original PSO device");
    const DWORD attributes = GetFileAttributesW(dir.c_str());
    detail::check(attributes != INVALID_FILE_ATTRIBUTES && (attributes & FILE_ATTRIBUTE_DIRECTORY) &&
                  !(attributes & FILE_ATTRIBUTE_REPARSE_POINT), "unsafe original PSO directory");
    const auto root = detail::load(dir / L"pso_root.bin", 408);
    const auto vs = detail::load(dir / L"pso_vs.dxil", 3697);
    const auto ps = detail::load(dir / L"pso_ps.dxil", 16960);
    const auto state = detail::load(dir / L"pso_state.bin", 556);
    Pipeline result{};
    result.indexed = vs.size() == 3641;
    detail::shader(vs, false, result.indexed);
    detail::shader(ps, true, result.indexed);
    D3D12_INPUT_ELEMENT_DESC input{};
    auto desc = detail::decode(state, input);
    detail::root_signature(root, result.indexed);
    detail::success(device->CreateRootSignature(0, root.data(), root.size(), IID_PPV_ARGS(&result.root)),
                    "CreateRootSignature(original)");
    detail::check(result.root.Get() != nullptr, "null original root");
    desc.pRootSignature = result.root.Get();
    desc.VS = {vs.data(), vs.size()};
    desc.PS = {ps.data(), ps.size()};
    detail::success(device->CreateGraphicsPipelineState(&desc, IID_PPV_ARGS(&result.state)),
                    "CreateGraphicsPipelineState(original)");
    detail::check(result.state.Get() != nullptr, "null original PSO");
    return result;
}

} // namespace original
