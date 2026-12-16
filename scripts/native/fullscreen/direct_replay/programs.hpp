// Included after the frozen original reader in replay.cpp.
#pragma once

namespace direct_replay {
namespace fs = std::filesystem;
namespace pd = original::pipeline_detail;
using original::Pipeline;
using original::device_detail::success;
using Microsoft::WRL::ComPtr;
using DataView = std::span<const uint8_t>;

constexpr U views = 23, arms = 3;
constexpr U normal = 0, direct = 1, bundle = 2;
constexpr U all = 7;
constexpr U nativeBoth = (1u << direct) | (1u << bundle);
constexpr U originalBundle = (1u << normal) | (1u << bundle);
constexpr U shiftBytes = 4 * 2097152;
constexpr U cbOffsets[] = {0, 1536, 1792};
constexpr U cbBytes = 2048;
constexpr U minimum[] = {4, 1524, 56};
constexpr U nativeSlot = 1, bundleSlot = nativeSlot + views;
static_assert(bundleSlot + views <= fed);

inline U labelArm(char label) {
    require(label >= 'A' && label <= 'D', "arm");
    return label == 'D' ? normal : U(label - 'A');
}

inline L qpc() {
    LARGE_INTEGER v{};
    require(QueryPerformanceCounter(&v) && v.QuadPart > 0, "QPC unavailable");
    return L(v.QuadPart);
}

// The stream is exactly the unmodified PFGOR001 or PFFIX001. Check its
// hash while parsing, with no second full-size copy of private inputs.
class CheckedStream final : public std::streambuf {
    std::streambuf* previous{};
    BCRYPT_HASH_HANDLE hash{};
    std::array<char, 32768> bytes{};
    int_type underflow() override {
        auto n = previous->sgetn(bytes.data(), std::streamsize(bytes.size()));
        if (!n) return traits_type::eof();
        require(n > 0 && BCryptHashData(hash, reinterpret_cast<PUCHAR>(bytes.data()),
                                      static_cast<ULONG>(n), 0) == 0, "stream digest");
        setg(bytes.data(), bytes.data(), bytes.data() + n);
        return traits_type::to_int_type(*gptr());
    }
public:
    CheckedStream() {
        require(BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &hash, nullptr, 0, nullptr, 0, 0) == 0,
                "stream SHA-256");
        previous = std::cin.rdbuf(this);
    }
    CheckedStream(const CheckedStream&) = delete;
    CheckedStream& operator=(const CheckedStream&) = delete;
    ~CheckedStream() override {
        std::cin.rdbuf(previous);
        BCryptDestroyHash(hash);
    }
    void verify(std::wstring_view expected) {
        uint8_t sum[32]{};
        require(std::cin.eof() && !std::cin.bad() && expected.size() == 64 &&
                BCryptFinishHash(hash, sum, sizeof(sum), 0) == 0, "stream EOF or hash");
        constexpr wchar_t digits[] = L"0123456789abcdef";
        for (size_t i = 0; i < sizeof(sum); ++i) {
            require(digits[sum[i] >> 4] == expected[2*i] && digits[sum[i] & 15] == expected[2*i+1],
                    "original stream changed");
        }
    }
};

inline std::string sha(DataView bytes) {
    uint8_t sum[32]{};
    require(!bytes.empty() && bytes.size() <= UINT32_MAX &&
            BCryptHash(BCRYPT_SHA256_ALG_HANDLE, nullptr, 0, const_cast<PUCHAR>(bytes.data()),
                       static_cast<ULONG>(bytes.size()), sum, sizeof(sum)) == 0, "image SHA-256");
    constexpr char digits[] = "0123456789abcdef";
    std::string out;
    for (uint8_t value : sum) {
        out.push_back(digits[value >> 4]);
        out.push_back(digits[value & 15]);
    }
    return out;
}

struct Sources {
    Bytes vs, state, signature;
    std::array<Bytes, arms> pixel;
    Sources(const fs::path& archive, const fs::path& programs) {
        for (const auto& path : {archive, programs}) {
            const DWORD attr = GetFileAttributesW(path.c_str());
            require(path.is_absolute() && attr != INVALID_FILE_ATTRIBUTES &&
                    (attr & FILE_ATTRIBUTE_DIRECTORY) && !(attr & FILE_ATTRIBUTE_REPARSE_POINT),
                    "unverified input directory");
        }
        vs = pd::load(archive / "pso_vs.dxil", 3641);
        state = pd::load(archive / "pso_state.bin", 556);
        signature = pd::load(archive / "pso_root.bin", 364);
        pixel[normal] = pd::load(archive / "pso_ps.dxil", 16960);
        pixel[direct] = pd::load(programs / "native.dxil", 15744);
        pixel[bundle] = pd::load(programs / "bundle.dxil", 15984);
        pd::shader(vs, false, true);
        pd::shader(pixel[normal], true, true);
        pd::pin(signature, "01e8331c26fd36797350c8ee609ae4ab345945c29145320d4ce37cb66ccf081a");
        pd::pin(state, "b3beb9d75307ab25c3d7483d9b5d7b25381dfb2ceb573e18b3d39d9a2fa39ea2");
        pd::pin(pixel[direct], "9f2c42f524c9eee3ae5b75c292049670e3f9171520c95c4c3ec47570006f01f8");
        pd::pin(pixel[bundle], "021e3cfb92a1ee65b73f7962cdf96b3cd9b61be1d8fd32b8124c3568aa2e803b");
        D3D12_INPUT_ELEMENT_DESC layout{};
        (void)pd::decode(state, layout);
    }

    // Preserve the exact VS prefix, root flags and static sampler
    // definitions. Distinct stage visibility is mandatory for both b0
    // (direct) and b128,space1 (bundle), which overlap VS registers.
    Bytes candidate(U arm) const {
        require(arm == direct || arm == bundle, "candidate arm");
        ComPtr<ID3D12VersionedRootSignatureDeserializer> reader;
        success(D3D12CreateVersionedRootSignatureDeserializer(signature.data(), signature.size(),
                IID_PPV_ARGS(&reader)), "root deserialization");
        const auto* source = reader->GetUnconvertedRootSignatureDesc();
        require(source && source->Version == D3D_ROOT_SIGNATURE_VERSION_1_1 &&
                source->Desc_1_1.NumParameters == 5 && source->Desc_1_1.NumStaticSamplers == 3,
                "source root contract");
        auto desc = *source;
        auto& d = desc.Desc_1_1;
        D3D12_ROOT_PARAMETER1 params[7]{};
        params[0] = d.pParameters[0];
        params[1] = d.pParameters[1];
        for (U i = 0; i < 3; ++i) {
            auto& p = params[2+i];
            p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV;
            p.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
            p.Descriptor = {arm == direct ? i : 128u+i, arm == direct ? 0u : 1u,
                            D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE};
        }
        const D3D12_DESCRIPTOR_RANGE1 range{
            D3D12_DESCRIPTOR_RANGE_TYPE_SRV, views, 0, arm == direct ? 0u : 2u,
            D3D12_DESCRIPTOR_RANGE_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE, 0};
        params[5].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[5].ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        params[5].DescriptorTable = {1, &range};
        if (arm == bundle) {
            params[6].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
            params[6].ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
            params[6].Constants = {131, 1, 1};
        }
        d.NumParameters = arm == bundle ? 7u : 6u;
        d.pParameters = params;
        ComPtr<ID3DBlob> blob;
        success(D3D12SerializeVersionedRootSignature(&desc, blob.GetAddressOf(), nullptr),
                "candidate root signature");
        const auto* start = static_cast<const uint8_t*>(blob->GetBufferPointer());
        return Bytes(start, start + blob->GetBufferSize());
    }

    Pipeline make(ID3D12Device* device, U arm) const {
        require(arm < arms, "pipeline arm");
        const auto root = arm == normal ? signature : candidate(arm);
        Pipeline p{};
        p.indexed = true;
        success(device->CreateRootSignature(0, root.data(), root.size(), IID_PPV_ARGS(&p.root)),
                "root creation");
        D3D12_INPUT_ELEMENT_DESC layout{};
        auto desc = pd::decode(state, layout);
        desc.pRootSignature = p.root.Get();
        desc.VS = {vs.data(), vs.size()};
        desc.PS = {pixel[arm].data(), pixel[arm].size()};
        success(device->CreateGraphicsPipelineState(&desc, IID_PPV_ARGS(&p.state)), "grading pipeline");
        return p;
    }
};

struct Projection {
    std::array<DataView, 3> suffix;
    U bias = 0;
    bool filmic = false;
    bool tone = false;
    explicit Projection(const Inputs& in, bool fixture) {
        require(in.indexed == 1 && (in.flags == 1 || in.flags == 5) &&
                (!fixture || (in.width == 257 && in.height == 193 && in.flags == 5)),
                "only reviewed indexed grading strip");
        require(in.tableBytes && in.tableBytes <= (4u << 20) && in.fedBytes <= 0x7fff0000u,
                "table or fed capacity");
        for (U i = 0; i < views; ++i) {
            const U slot = in.table[3+i];
            const auto& item = in.slots.at(slot);
            require(slot > fed && slot < nullSlot && slot == item.resource[0] && !item.texel &&
                    item.view[1] == dimensions[i] && item.resource[3] == (i < 3 ? in.shifts[i] : 0),
                    "descriptor projection");
            if (i >= 3) continue;
            const auto shift = in.shifts[i];
            const DataView raw(item.parts.front());
            require(shift <= 12 && !(shift % 4) && raw.size() >= minimum[i] + shift &&
                    raw.size() % 4 == 0, "unsafe logical raw rebase");
            suffix[i] = raw.subspan(shift);
            bias |= shift << (8*i);
        }
        filmic = pd::word(in.constants[0], 1300) != 0;
        tone = filmic && std::bit_cast<int32_t>(pd::word(suffix[2], 0)) > 0;
    }
};
} // namespace direct_replay
