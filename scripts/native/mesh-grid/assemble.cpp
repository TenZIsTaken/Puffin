// CPU-only SDK verifier for the linked synthetic attributes.hlsl PS.
// dxc -T ps_6_6 -E main -Ges -O3 -WX -D LINKED=1 -Fc attribute1.txt -Fo raw1.dxil attributes.hlsl
// cl /std:c++20 /EHsc /O2 /W4 /WX assemble.cpp /link dxcompiler.lib bcrypt.lib
// assemble.exe attribute1.txt   (fresh output names in the current directory)
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <ole2.h>
#include <bcrypt.h>
#include <dxcapi.h>
#include <wrl/client.h>
#include <algorithm>
#include <array>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <sstream>
#include <stdexcept>
#include <string>
#include <string_view>

using Microsoft::WRL::ComPtr;
using Text = std::string_view;

void require(bool valid, const char* what) {
    if (!valid) throw std::runtime_error(what);
}

void ok(HRESULT hr, const char* what) {
    if (FAILED(hr)) {
        std::cerr << what << " HRESULT=0x" << std::hex << unsigned(hr) << '\n';
        throw std::runtime_error(what);
    }
}

std::string digest(Text bytes) {
    std::array<BYTE, 32> hash{};
    BCRYPT_ALG_HANDLE provider{};
    require(bytes.size() <= MAXDWORD, "file size");
    require(BCryptOpenAlgorithmProvider(&provider, BCRYPT_SHA256_ALGORITHM, nullptr, 0) >= 0, "sha256");
    const auto result = BCryptHash(provider, nullptr, 0, reinterpret_cast<BYTE*>(const_cast<char*>(bytes.data())),
                                   DWORD(bytes.size()), hash.data(), DWORD(hash.size()));
    BCryptCloseAlgorithmProvider(provider, 0);
    require(result >= 0, "hash");
    std::ostringstream hex;
    for (BYTE b : hash) hex << std::hex << std::setfill('0') << std::setw(2) << unsigned(b);
    return hex.str();
}

Text bytes(IDxcBlob* blob) {
    require(blob && blob->GetBufferSize(), "missing SDK output");
    return {static_cast<const char*>(blob->GetBufferPointer()), blob->GetBufferSize()};
}

ComPtr<IDxcBlob> checked(IDxcOperationResult* operation, const char* name) {
    require(operation, "missing SDK result");
    HRESULT status{};
    ok(operation->GetStatus(&status), "GetStatus");
    ComPtr<IDxcBlobEncoding> errors;
    ok(operation->GetErrorBuffer(&errors), "GetErrorBuffer");
    if (errors && errors->GetBufferSize()) std::cerr << bytes(errors.Get());
    ok(status, name);
    ComPtr<IDxcBlob> result;
    ok(operation->GetResult(&result), "GetResult");
    require(result && result->GetBufferSize(), "missing blob");
    return result;
}

Text module(Text listing) {
    // Container comments and shader hash are regenerated. Compare every
    // byte of the disassembled module including all instructions and metadata.
    const auto start = listing.find("target datalayout = ");
    require(start != Text::npos, "missing module");
    while (!listing.empty() && listing.back() == '\0') listing.remove_suffix(1);
    return listing.substr(start);
}

void writeNew(const wchar_t* path, Text data) {
    require(data.size() <= MAXDWORD, "output size");
    const auto file = CreateFileW(path, GENERIC_WRITE, 0, nullptr, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, nullptr);
    require(file != INVALID_HANDLE_VALUE, "new output file required");
    DWORD n{};
    const bool written = WriteFile(file, data.data(), DWORD(data.size()), &n, nullptr) &&
                         n == data.size() && FlushFileBuffers(file);
    const bool closed = CloseHandle(file) != FALSE;
    require(written && closed, "incomplete output");
}

int wmain(int argc, wchar_t** argv) try {
    require(argc == 2, "usage: assemble.exe attribute1.txt");
    constexpr auto binary = L"attribute1.dxil", header = L"attribute1.hpp";
    require(!std::filesystem::exists(binary) && !std::filesystem::exists(header), "outputs already exist");
    std::ifstream file(std::filesystem::path(argv[1]), std::ios::binary);
    std::string listing(13906, '\0');
    require(bool(file.read(listing.data(), std::streamsize(listing.size()))) && file.peek() == EOF,
            "wrong listing length");
    require(digest(listing) == "e676f711dfd6c7379fbbc157465e5efa6bb3179d4195f19275ce8c5258b54d72",
            "not the pinned synthetic LINKED=1 listing");

    // Input ID 3 retains its relative column 0 in loadInput. Only its
    // physical position in the signature changes, from 1.w to 2.z.
    constexpr Text oldRow = "\n!19 = !{i32 3, !\"TEXCOORD\", i8 9, i8 0, !20, i8 2, i32 1, i8 1, i32 1, i8 3, !21}\n";
    constexpr Text newRow = "\n!19 = !{i32 3, !\"TEXCOORD\", i8 9, i8 0, !20, i8 2, i32 1, i8 1, i32 2, i8 2, !21}\n";
    const auto at = listing.find(oldRow);
    require(at != Text::npos && at == listing.rfind(oldRow), "expected one TEXCOORD9 row");
    listing.replace(at, oldRow.size(), newRow);

    ComPtr<IDxcUtils> utils;
    ComPtr<IDxcAssembler> assembler;
    ComPtr<IDxcValidator> validator;
    ComPtr<IDxcCompiler3> compiler;
    ok(DxcCreateInstance(CLSID_DxcUtils, IID_PPV_ARGS(&utils)), "DXC utils");
    ok(DxcCreateInstance(CLSID_DxcAssembler, IID_PPV_ARGS(&assembler)), "DXC assembler");
    ok(DxcCreateInstance(CLSID_DxcValidator, IID_PPV_ARGS(&validator)), "DXC validator");
    ok(DxcCreateInstance(CLSID_DxcCompiler, IID_PPV_ARGS(&compiler)), "DXC compiler");
    ComPtr<IDxcBlobEncoding> text;
    ok(utils->CreateBlob(listing.data(), UINT32(listing.size()), DXC_CP_UTF8, &text), "text blob");
    ComPtr<IDxcOperationResult> assembly, validation;
    ok(assembler->AssembleToContainer(text.Get(), &assembly), "AssembleToContainer");
    auto container = checked(assembly.Get(), "assembly");
    ok(validator->Validate(container.Get(), DxcValidatorFlags_Default, &validation), "Validate");
    auto validated = checked(validation.Get(), "validation");
    const auto code = bytes(validated.Get());
    require(code.size() > 32 && code.starts_with("DXBC") &&
                std::any_of(code.begin()+4, code.begin()+20, [](char c) { return c != 0; }),
            "missing validated container signature");

    const DxcBuffer buffer{code.data(), code.size(), 0};
    ComPtr<IDxcResult> disassembly;
    ok(compiler->Disassemble(&buffer, IID_PPV_ARGS(&disassembly)), "Disassemble");
    auto roundtrip = checked(disassembly.Get(), "disassembly");
    const auto result = bytes(roundtrip.Get());
    require(module(result) == module(listing), "round trip changed DXIL");
    require(result.find("; TEXCOORD                 9     z         2     NONE   float     z") != Text::npos,
            "wrong TEXCOORD9 input signature");

    std::ostringstream out;
    out << "const unsigned char attribute1[] = {\n";
    for (size_t i = 0; i < code.size(); ++i)
        out << unsigned(static_cast<unsigned char>(code[i])) << ',' << (i % 24 == 23 ? '\n' : ' ');
    out << "\n};\n";
    writeNew(binary, code);
    writeNew(header, out.str());
    std::cout << "TEXCOORD9=2.z validated=1 exact_module=1 bytes=" << code.size()
              << " sha256=" << digest(code) << '\n';
    return 0;
} catch (const std::exception& error) {
    std::cerr << "error: " << error.what() << '\n';
    return 1;
}
