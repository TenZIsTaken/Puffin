// Assemble just the two generated, hash-bound private comparison modules.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <ole2.h>
#include <dxcapi.h>
#include "../select-raw/context.hpp"
using namespace select_raw;

static ComPtr<IDxcBlob> result(IDxcOperationResult* op) {
    HRESULT hr{};
    ok(op->GetStatus(&hr), "DXC status");
    ComPtr<IDxcBlobEncoding> errors;
    ok(op->GetErrorBuffer(&errors), "DXC errors");
    if (errors && errors->GetBufferSize()) {
        std::cerr.write(static_cast<char*>(errors->GetBufferPointer()),
                        std::streamsize(errors->GetBufferSize()));
    }
    ok(hr, "DXC operation");
    ComPtr<IDxcBlob> data;
    ok(op->GetResult(&data), "DXC result");
    require(data && data->GetBufferSize(), "empty container");
    return data;
}

int main(int argc, char** argv) try {
    require(argc == 3, "expected SHA256 of control.ll and folded.ll");
    ComPtr<IDxcUtils> utils;
    ComPtr<IDxcAssembler> assembler;
    ComPtr<IDxcValidator> validator;
    ok(DxcCreateInstance(CLSID_DxcUtils, IID_PPV_ARGS(&utils)), "utils");
    ok(DxcCreateInstance(CLSID_DxcAssembler, IID_PPV_ARGS(&assembler)), "assembler");
    ok(DxcCreateInstance(CLSID_DxcValidator, IID_PPV_ARGS(&validator)), "validator");
    int i = 1;
    for (std::string name : {"control", "folded"}) {
        const auto data = read(name + ".ll", 250000);
        require(digest(data) == argv[i++], "wrong assembly input");
        ComPtr<IDxcBlobEncoding> source;
        ok(utils->CreateBlob(data.data(), UINT32(data.size()), DXC_CP_UTF8, &source), "source");
        ComPtr<IDxcOperationResult> assembly, validation;
        ok(assembler->AssembleToContainer(source.Get(), &assembly), "assemble");
        auto candidate = result(assembly.Get());
        ok(validator->Validate(candidate.Get(), DxcValidatorFlags_Default, &validation), "validate");
        auto valid = result(validation.Get());
        const auto size = valid->GetBufferSize();
        require(size > 32 && size < 100000, "invalid binary size");
        auto b = static_cast<unsigned char*>(valid->GetBufferPointer());
        require(std::memcmp(b, "DXBC", 4) == 0 &&
                std::memcmp(b + 4, std::array<unsigned char,16>{}.data(), 16), "unsigned container");
        auto f = CreateFileA((name + ".dxil").c_str(), GENERIC_WRITE, 0, nullptr,
                             CREATE_NEW, FILE_ATTRIBUTE_NORMAL, nullptr);
        require(f != INVALID_HANDLE_VALUE, "new file required");
        DWORD n{};
        const bool written = WriteFile(f, b, DWORD(size), &n, nullptr) && n == size;
        require(CloseHandle(f) && written, "failed writing validated shader");
        std::cout << name << " validated=1 sha256=" << digest({b, size}) << '\n';
    }
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << '\n';
    return 1;
}
