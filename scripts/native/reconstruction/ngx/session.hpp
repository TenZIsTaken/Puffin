// Windows-only adapter for the same installed driver and pinned model
// directory used by the private replay. NGX can independently select an
// installed override. Prove which module it actually chose before evaluation.
// Use with the two public NGX headers pinned in the build receipt.
#pragma once
#include <windows.h>
#include <d3d12.h>
#include <nvsdk_ngx_params.h>
#include <array>
#include <atomic>
#include <bit>
#include <cstdio>
#include <cstdint>
#include <filesystem>
#include <stdexcept>
#include <string>
#include <string_view>
#include "../sequence.hpp"
#include "../device/passes.hpp"

namespace rrseq::ngx {
using Params = NVSDK_NGX_Parameter;
using Handle = NVSDK_NGX_Handle;
using Result = NVSDK_NGX_Result;
using List = ID3D12GraphicsCommandList;
namespace fs = std::filesystem;
static_assert(sizeof(void*) == 8 && NVSDK_NGX_Version_API == 0x15);
static_assert(NVSDK_NGX_Feature_RayReconstruction == 13);

inline void ok(Result r, const char* where) {
    if (r != NVSDK_NGX_Result_Success)
        throw std::runtime_error(std::string(where) + " NGX " + std::to_string(static_cast<unsigned>(r)));
}

inline void need(bool good, const char* what) {
    if (!good) throw std::runtime_error(what);
}

inline constexpr wchar_t installed_rr[] =
    LR"(C:\ProgramData\NVIDIA\NGX\models\dlssd\versions\20318480\files\160_E658700.bin)";
inline std::atomic_bool rr_loaded{}, quality_f{}, different_rr{};
inline void NVSDK_CONV driver_log(const char* text, NVSDK_NGX_Logging_Level, NVSDK_NGX_Feature) {
    if (!text) return;
    const std::string_view line(text);
    if (line.find("Loaded from path ") != line.npos && line.find("\\dlssd\\") != line.npos) {
        if (line.find(R"LOG(Loaded from path "C:\ProgramData\NVIDIA\NGX\models\dlssd\versions\20318480\files/160_E658700.bin")LOG") != line.npos)
            rr_loaded = true;
        else different_rr = true;
    }
    if (line.find("(Quality) Using DRS Overridden Preset Preset_F") != line.npos) quality_f = true;
    std::fprintf(stderr, "NGX %s\n", text);
}

template<class T> T api(HMODULE core, const char* name) {
    const auto address = GetProcAddress(core, name);
    need(address != nullptr, name);
    return std::bit_cast<T>(address);
}

inline void module_at(const wchar_t* name, const fs::path& file) {
    std::array<wchar_t,32768> buf{};
    auto dll = GetModuleHandleW(name);
    need(dll != nullptr, "required model or core was not loaded");
    auto length = GetModuleFileNameW(dll, buf.data(), static_cast<DWORD>(buf.size()));
    need(length && length < buf.size() && fs::equivalent(fs::path(buf.data()), file),
         "different loaded model or core");
}

// The owner holds the device and all command resources to a completed
// fence before releasing a feature or destroying the NGX context.
class Core {
    using Start = Result(__cdecl*)(const char*, NVSDK_NGX_EngineType, const char*, const wchar_t*,
                                    ID3D12Device*, NVSDK_NGX_Version, const NVSDK_NGX_FeatureCommonInfo*);
    using NewParams = Result(__cdecl*)(Params**);
    using Dispose = Result(__cdecl*)(Params*);
    using NewFeature = Result(__cdecl*)(List*, NVSDK_NGX_Feature, const Params*, Handle**);
    using Eval = Result(__cdecl*)(List*, const Handle*, const Params*, void*);
    using Drop = Result(__cdecl*)(Handle*);
    using Stop = Result(__cdecl*)(ID3D12Device*);
    fs::path core_, model_, logs_;
    ID3D12Device* device_;
    HMODULE library_{};
    const wchar_t* model_chars_{};
    NVSDK_NGX_FeatureCommonInfo info_{};
    NewParams allocate_{};
    Dispose destroy_{};
    NewFeature create_{};
    Eval evaluate_{};
    Drop release_{};
    Stop shutdown_{};
    bool started_ = false;
    friend class Session;
public:
    Core(const Core&) = delete;
    Core& operator=(const Core&) = delete;
    Core(ID3D12Device* device, fs::path core, fs::path model, fs::path logs)
        : core_(std::move(core)), model_(std::move(model)), logs_(std::move(logs)), device_(device) {
        need(device && core_.is_absolute() && model_.is_absolute() && logs_.is_absolute()
             && core_.filename()==L"_nvngx.dll" && fs::is_regular_file(core_)
             && fs::is_regular_file(model_/L"nvngx_dlssd.dll") && fs::is_directory(logs_)
             && fs::is_empty(logs_), "expected pinned driver, model and fresh private log directory");
        need(!GetModuleHandleW(L"_nvngx.dll") && !GetModuleHandleW(L"nvngx_dlssd.dll"),
             "expected an isolated process");
        library_ = LoadLibraryExW(core_.c_str(), nullptr,
                                  LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
        need(library_ != nullptr, "driver load failed");
        module_at(L"_nvngx.dll",core_);
        const auto init = api<Start>(library_,"NVSDK_NGX_D3D12_Init_ProjectID");
        const auto caps = api<NewParams>(library_,"NVSDK_NGX_D3D12_GetCapabilityParameters");
        allocate_ = api<NewParams>(library_,"NVSDK_NGX_D3D12_AllocateParameters");
        destroy_ = api<Dispose>(library_,"NVSDK_NGX_D3D12_DestroyParameters");
        create_ = api<NewFeature>(library_,"NVSDK_NGX_D3D12_CreateFeature");
        evaluate_ = api<Eval>(library_,"NVSDK_NGX_D3D12_EvaluateFeature");
        release_ = api<Drop>(library_,"NVSDK_NGX_D3D12_ReleaseFeature");
        shutdown_ = api<Stop>(library_,"NVSDK_NGX_D3D12_Shutdown1");
        model_chars_ = model_.c_str();
        info_.PathListInfo = { &model_chars_, 1 };
        info_.LoggingInfo = {driver_log, NVSDK_NGX_LOGGING_LEVEL_ON, true};
        // Same project, engine and hints as crates/larp-gpu/src/dlss.rs.
        ok(init("6e0c1f52-5b0a-4c1e-9d63-2f1a7c9b4d10", NVSDK_NGX_ENGINE_TYPE_CUSTOM, "1.0",
                logs_.c_str(), device_, NVSDK_NGX_Version_API, &info_), "initialize");
        started_ = true;
        Params* features = nullptr;
        ok(caps(&features), "query capability parameters");
        need(features != nullptr, "missing capability parameters");
        int supported=0, rr=0, stale=0;
        const auto a = features->Get("SuperSampling.Available", &supported);
        const auto b = features->Get("SuperSamplingDenoising.Available", &rr);
        const auto c = features->Get("SuperSampling.NeedsUpdatedDriver", &stale);
        ok(destroy_(features),"release capabilities");
        ok(a,"SR availability"); ok(b,"RR availability"); ok(c,"driver version");
        need(supported==1 && rr==1 && !stale,"unsupported RR environment");
    }
    void verify() const {
        module_at(L"_nvngx.dll",core_);
        need(rr_loaded && quality_f && !different_rr, "unconfirmed NGX selection or preset");
        // Several unrelated NGX features share the same basename.
        module_at(installed_rr, installed_rr);
    }
    void close() {
        need(started_,"core already closed");
        started_ = false;
        ok(shutdown_(device_),"shutdown");
    }
    ~Core() {
        if (started_) shutdown_(device_);
        // The process owns the driver module until exit, like Puffin.
    }
};

// Keep one handle and parameter map across two distinct submissions. The
// second submission is forbidden until the first one's fence has completed.
class Session {
    Core& core_;
    Params* p_{};
    Handle* handle_{};
    unsigned frames_ = 0;
    bool ready_ = false;
    std::array<float,16> world_{}, clip_{};
public:
    Session(const Session&) = delete;
    Session& operator=(const Session&) = delete;
    Session(Core& core, List* list) : core_(core) {
        need(core.started_ && list,"no open NGX context or list");
        ok(core_.allocate_(&p_),"allocate");
        need(p_ != nullptr,"no NGX parameter map");
        p_->Set("CreationNodeMask",1u);
        p_->Set("VisibilityNodeMask",1u);
        p_->Set("Width",1712u);
        p_->Set("Height",960u);
        p_->Set("OutWidth",2560u);
        p_->Set("OutHeight",1440u);
        p_->Set("PerfQualityValue",2);
        p_->Set("DLSS.Feature.Create.Flags",0x4b);
        p_->Set("DLSS.Enable.Output.Subrects",0);
        p_->Set("FreeMemOnReleaseFeature",1);
        p_->Set("DLSS.Denoise.Mode",1);
        p_->Set("DLSS.Roughness.Mode",1);
        p_->Set("DLSS.Use.HW.Depth",1);
        for (const auto* name : {"RayReconstruction.Hint.Render.Preset.DLAA",
                                 "RayReconstruction.Hint.Render.Preset.Quality",
                                 "RayReconstruction.Hint.Render.Preset.Balanced",
                                 "RayReconstruction.Hint.Render.Preset.Performance",
                                 "RayReconstruction.Hint.Render.Preset.UltraPerformance",
                                 "RayReconstruction.Hint.Render.Preset.UltraQuality"}) {
            p_->Set(name,6u);
        }
        ok(core_.create_(list,NVSDK_NGX_Feature_RayReconstruction,p_,&handle_),"create RR");
        need(handle_ != nullptr,"null feature");
        core.verify();
    }

    void landed(ID3D12Fence* fence, UINT64 value) {
        need(fence && !ready_ && value && handle_,"invalid completion");
        auto current = fence->GetCompletedValue();
        need(current >= value && current != UINT64_MAX,"absent feature fence or device removed");
        ready_ = true;
    }

    bool record(List* list, const Frame& f, const Bindings& b) {
        need(ready_ && list && handle_ && frames_ < 2 && (frames_ || f.reset),"unexpected RR history");
        ready_ = false;
        // Preserve actual float bit patterns. Matrix pointers must stay live
        // until the submission completes, even if a backend defers the read.
        world_ = std::bit_cast<decltype(world_)>(f.world_to_view);
        clip_ = std::bit_cast<decltype(clip_)>(f.view_to_clip);
        auto* absent = static_cast<ID3D12Resource*>(nullptr);
        p_->Set("Color",b.color);
        p_->Set("Output",b.output);
        p_->Set("Depth",b.depth);
        p_->Set("MotionVectors",b.motion);
        p_->Set("ExposureTexture",absent);
        p_->Set("Jitter.Offset.X",f.jitter[0]);
        p_->Set("Jitter.Offset.Y",f.jitter[1]);
        p_->Set("MV.Scale.X",f.motion_scale[0]);
        p_->Set("MV.Scale.Y",f.motion_scale[1]);
        p_->Set("Reset",static_cast<int>(f.reset));
        p_->Set("Sharpness",0.0f);
        p_->Set("DLSS.Render.Subrect.Dimensions.Width",1712u);
        p_->Set("DLSS.Render.Subrect.Dimensions.Height",960u);
        p_->Set("DLSS.Pre.Exposure",f.pre_exposure);
        p_->Set("DLSS.Exposure.Scale",f.exposure_scale);
        p_->Set("FrameTimeDeltaInMsec",f.frame_ms);
        p_->Set("DLSS.Input.DiffuseAlbedo",b.diffuse);
        p_->Set("DLSS.Input.SpecularAlbedo",b.specular);
        p_->Set("GBuffer.Normals",b.normals);
        p_->Set("GBuffer.Roughness",absent);
        p_->Set("DLSSD.SpecularHitDistance",b.hit);
        p_->Set("DLSS.Input.Bias.Current.Color.Mask",b.mask);
        p_->Set("GBuffer.SpecularMvec",absent);
        p_->Set("WorldToViewMatrix",static_cast<void*>(world_.data()));
        p_->Set("ViewToClipMatrix",static_cast<void*>(clip_.data()));
        ok(core_.evaluate_(list,handle_,p_,nullptr),"evaluate RR");
        ++frames_;
        return true;
    }
    void close() {
        need(ready_ && frames_==2 && handle_,"incomplete reconstruction sequence");
        core_.verify();
        auto* handle = handle_;
        handle_ = nullptr;
        ok(core_.release_(handle),"release RR");
        auto* p = p_;
        p_ = nullptr;
        ok(core_.destroy_(p),"destroy RR parameters");
    }
    ~Session() {
        // On a failed GPU wait, process teardown owns pending objects.
        if (ready_ && handle_) core_.release_(handle_);
        if (ready_ && p_) core_.destroy_(p_);
    }
};
} // namespace rrseq::ngx
