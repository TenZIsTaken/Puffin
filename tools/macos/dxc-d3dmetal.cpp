// Adapted from mathiash98/vodka-macos f1fa732 (GPL-3.0). See docs/macos.md.
// A DXC command line over the libdxcompiler.dylib that Apple's D3DMetal ships, for the macOS
// build (docs/macos.md): `apps/larp/build.rs` compiles the replacement shaders with the compiler
// `DXC` names, and neither Homebrew nor Microsoft has a dxc for macOS. Building with D3DMetal's
// own compiler also gives containers its Metal shader converter is sure to take.
//
//   dxc-d3dmetal [dxc options] -Fo OUTPUT INPUT
//   dxc-d3dmetal -dumpbin CONTAINER          (its disassembly, to standard output)
//
// Every option but `-Fo` and `-nologo` goes to the compiler as given, so this takes what
// build.rs passes (`-T`, `-E`, `-HV`, `-O3`, `-Qstrip_reflect`, `-D`). Includes are read from
// the folder of the including file, then from each `-I` folder.
//
// The library is x86_64 only, so this is built for x86_64 and runs under Rosetta
// (`tools/macos/build.sh` builds it). `DXC_LIB` names the library.
//
// The declarations follow DXC's public dxcapi.h. Wide strings are wchar_t (32 bits here, as in
// DXC's own builds off Windows). Unlike DXC's WinAdapter.h, D3DMetal's build has no virtual
// destructor in IUnknown.
#include <dlfcn.h>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>

typedef int32_t HRESULT;
typedef uint32_t ULONG;
struct GUID {
    uint32_t a;
    uint16_t b, c;
    uint8_t d[8];
};
static bool same(const GUID &x, const GUID &y) { return memcmp(&x, &y, sizeof(GUID)) == 0; }

static const HRESULT S_OK = 0;
static const HRESULT E_NOINTERFACE = static_cast<HRESULT>(0x80004002u);
static const HRESULT E_FAIL = static_cast<HRESULT>(0x80004005u);

struct IUnknown {
    virtual HRESULT QueryInterface(const GUID &iid, void **out) = 0;
    virtual ULONG AddRef() = 0;
    virtual ULONG Release() = 0;
};
struct IDxcBlob : IUnknown {
    virtual void *GetBufferPointer() = 0;
    virtual size_t GetBufferSize() = 0;
};
struct IDxcBlobEncoding : IDxcBlob {
    virtual HRESULT GetEncoding(int32_t *known, uint32_t *code_page) = 0;
};
struct IDxcIncludeHandler : IUnknown {
    virtual HRESULT LoadSource(const wchar_t *name, IDxcBlob **source) = 0;
};
struct DxcBuffer {
    const void *Ptr;
    size_t Size;
    uint32_t Encoding;
};
struct IDxcOperationResult : IUnknown {
    virtual HRESULT GetStatus(HRESULT *status) = 0;
    virtual HRESULT GetResult(IDxcBlob **result) = 0;
    virtual HRESULT GetErrorBuffer(IDxcBlob **errors) = 0;
};
struct IDxcCompiler3 : IUnknown {
    virtual HRESULT Compile(const DxcBuffer *source, const wchar_t **args, uint32_t count,
                            IDxcIncludeHandler *include, const GUID &iid, void **result) = 0;
    virtual HRESULT Disassemble(const DxcBuffer *object, const GUID &iid, void **result) = 0;
};
struct IDxcResult : IDxcOperationResult {
    virtual int32_t HasOutput(uint32_t kind) = 0;
    virtual HRESULT GetOutput(uint32_t kind, const GUID &iid, void **object, void **name) = 0;
};

static const GUID IID_IUnknown = {0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
// {8BA5FB08-5195-40e2-AC58-0D989C3A0102}
static const GUID IID_IDxcBlob = {0x8ba5fb08, 0x5195, 0x40e2, {0xac, 0x58, 0x0d, 0x98, 0x9c, 0x3a, 0x01, 0x02}};
// {7241d424-2646-4191-97c0-98e96e42fc68}
static const GUID IID_IDxcBlobEncoding = {0x7241d424, 0x2646, 0x4191, {0x97, 0xc0, 0x98, 0xe9, 0x6e, 0x42, 0xfc, 0x68}};
// {7f61fc7d-950d-467f-b3e3-3c02fb49187c}
static const GUID IID_IDxcIncludeHandler = {0x7f61fc7d, 0x950d, 0x467f, {0xb3, 0xe3, 0x3c, 0x02, 0xfb, 0x49, 0x18, 0x7c}};
// {73e22d93-e6ce-47f3-b5bf-f0664f39c1b0}
static const GUID CLSID_DxcCompiler = {0x73e22d93, 0xe6ce, 0x47f3, {0xb5, 0xbf, 0xf0, 0x66, 0x4f, 0x39, 0xc1, 0xb0}};
// {228B4687-5A6A-4730-900C-9702B2203F54}
static const GUID IID_IDxcCompiler3 = {0x228b4687, 0x5a6a, 0x4730, {0x90, 0x0c, 0x97, 0x02, 0xb2, 0x20, 0x3f, 0x54}};
// {CEDB484A-D4E9-445A-B991-CA21CA157DC2}
static const GUID IID_IDxcOperationResult = {0xcedb484a, 0xd4e9, 0x445a, {0xb9, 0x91, 0xca, 0x21, 0xca, 0x15, 0x7d, 0xc2}};

// {58346CDA-DDE7-4497-9461-6F87AF5E0659}
static const GUID IID_IDxcResult = {0x58346cda, 0xdde7, 0x4497, {0x94, 0x61, 0x6f, 0x87, 0xaf, 0x5e, 0x06, 0x59}};

typedef HRESULT (*CreateInstance)(const GUID &clsid, const GUID &iid, void **out);

static std::wstring wide(const char *s) {
    std::wstring w;
    while (*s) w.push_back(static_cast<wchar_t>(static_cast<unsigned char>(*s++)));
    return w;
}

// File names here are ASCII: anything else is given up as not found.
static bool narrow(const wchar_t *w, std::string &out) {
    out.clear();
    for (; *w; ++w) {
        if (*w < 0x20 || *w > 0x7e) return false;
        out.push_back(*w == L'\\' ? '/' : static_cast<char>(*w));
    }
    return true;
}

static bool read_file(const char *path, std::vector<char> &text) {
    FILE *in = fopen(path, "rb");
    if (!in) return false;
    char chunk[65536];
    for (size_t n; (n = fread(chunk, 1, sizeof chunk, in)) > 0;) text.insert(text.end(), chunk, chunk + n);
    fclose(in);
    return true;
}

// An include's text, UTF-8.
struct Text : IDxcBlobEncoding {
    std::vector<char> bytes;
    ULONG count = 1;
    HRESULT QueryInterface(const GUID &iid, void **out) override {
        if (same(iid, IID_IUnknown) || same(iid, IID_IDxcBlob) || same(iid, IID_IDxcBlobEncoding)) {
            ++count;
            *out = static_cast<IDxcBlobEncoding *>(this);
            return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
    }
    ULONG AddRef() override { return ++count; }
    ULONG Release() override {
        ULONG left = --count;
        if (!left) delete this;
        return left;
    }
    void *GetBufferPointer() override { return bytes.data(); }
    size_t GetBufferSize() override { return bytes.size(); }
    HRESULT GetEncoding(int32_t *known, uint32_t *code_page) override {
        *known = 1;
        *code_page = 65001;
        return S_OK;
    }
};

// The compiler asks for each place an include may be at (the including file's folder, then the
// `-I` folders), by the path it made for it.
struct Includes : IDxcIncludeHandler {
    HRESULT QueryInterface(const GUID &iid, void **out) override {
        if (same(iid, IID_IUnknown) || same(iid, IID_IDxcIncludeHandler)) {
            *out = this;
            return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
    }
    ULONG AddRef() override { return 2; }
    ULONG Release() override { return 1; }
    HRESULT LoadSource(const wchar_t *name, IDxcBlob **source) override {
        *source = nullptr;
        std::string path;
        if (!name || !narrow(name, path)) return E_FAIL;
        Text *text = new Text;
        if (!read_file(path.c_str(), text->bytes)) {
            delete text;
            return E_FAIL;
        }
        *source = text;
        return S_OK;
    }
};

// Options whose value is the next argument.
static bool takes_value(const char *a) {
    static const char *const with[] = {"-T", "-E", "-HV", "-I", "-D", "-Fo", "-validator-version", "-fvk-bind-register"};
    for (const char *w : with)
        if (!strcmp(a, w)) return true;
    return false;
}

int main(int argc, char **argv) {
    const char *input = nullptr;
    const char *output = nullptr;
    bool dump = false;
    std::vector<std::wstring> passed;
    for (int i = 1; i < argc; ++i) {
        const char *a = argv[i];
        if (!strcmp(a, "-nologo")) continue;
        if (!strcmp(a, "-dumpbin")) {
            dump = true;
            continue;
        }
        if (!strcmp(a, "-Fo")) {
            if (++i >= argc) break;
            output = argv[i];
        } else if (a[0] == '-') {
            passed.push_back(wide(a));
            if (takes_value(a) && i + 1 < argc) passed.push_back(wide(argv[++i]));
        } else if (!input) {
            input = a;
        } else {
            fprintf(stderr, "dxc-d3dmetal: two inputs: %s and %s\n", input, a);
            return 2;
        }
    }
    if (!input || (!output && !dump)) {
        fprintf(stderr, "usage: dxc-d3dmetal [dxc options] -Fo OUTPUT INPUT | dxc-d3dmetal -dumpbin CONTAINER\n");
        return 2;
    }
    const char *lib = getenv("DXC_LIB");
    if (!lib || !*lib) {
        fprintf(stderr, "dxc-d3dmetal: set DXC_LIB to D3DMetal's libdxcompiler.dylib\n");
        return 2;
    }
    void *dll = dlopen(lib, RTLD_NOW | RTLD_LOCAL);
    if (!dll) {
        fprintf(stderr, "dxc-d3dmetal: cannot load %s: %s\n", lib, dlerror());
        return 1;
    }
    auto create = reinterpret_cast<CreateInstance>(dlsym(dll, "DxcCreateInstance"));
    if (!create) {
        fprintf(stderr, "dxc-d3dmetal: %s has no DxcCreateInstance\n", lib);
        return 1;
    }
    std::vector<char> text;
    if (!read_file(input, text)) {
        perror(input);
        return 1;
    }
    IDxcCompiler3 *compiler = nullptr;
    HRESULT hr = create(CLSID_DxcCompiler, IID_IDxcCompiler3, reinterpret_cast<void **>(&compiler));
    if (hr < 0 || !compiler) {
        fprintf(stderr, "dxc-d3dmetal: DxcCreateInstance failed: 0x%08x\n", static_cast<unsigned>(hr));
        return 1;
    }
    if (dump) {
        DxcBuffer object = {text.data(), text.size(), 0};
        IDxcResult *listing = nullptr;
        hr = compiler->Disassemble(&object, IID_IDxcResult, reinterpret_cast<void **>(&listing));
        IDxcBlob *out = nullptr;
        if (hr < 0 || !listing || listing->GetResult(&out) < 0 || !out) {
            fprintf(stderr, "%s: not disassembled: 0x%08x\n", input, static_cast<unsigned>(hr));
            return 1;
        }
        fwrite(out->GetBufferPointer(), 1, out->GetBufferSize(), stdout);
        return 0;
    }
    std::wstring name = wide(input);
    std::vector<const wchar_t *> args;
    args.push_back(name.c_str());
    for (const std::wstring &p : passed) args.push_back(p.c_str());
    DxcBuffer source = {text.data(), text.size(), 65001 /* UTF-8 */};
    Includes includes;
    IDxcOperationResult *result = nullptr;
    hr = compiler->Compile(&source, args.data(), static_cast<uint32_t>(args.size()), &includes,
                           IID_IDxcOperationResult, reinterpret_cast<void **>(&result));
    if (hr < 0 || !result) {
        fprintf(stderr, "dxc-d3dmetal: Compile failed: 0x%08x\n", static_cast<unsigned>(hr));
        return 1;
    }
    HRESULT status = 0;
    result->GetStatus(&status);
    IDxcBlob *errors = nullptr;
    if (result->GetErrorBuffer(&errors) >= 0 && errors && errors->GetBufferSize() > 0) {
        fwrite(errors->GetBufferPointer(), 1, errors->GetBufferSize(), stderr);
    }
    if (status < 0) {
        fprintf(stderr, "%s: compilation failed: 0x%08x\n", input, static_cast<unsigned>(status));
        return 1;
    }
    IDxcBlob *object = nullptr;
    if (result->GetResult(&object) < 0 || !object || object->GetBufferSize() == 0) {
        fprintf(stderr, "%s: no compiled object\n", input);
        return 1;
    }
    FILE *out = fopen(output, "wb");
    if (!out) {
        perror(output);
        return 1;
    }
    size_t wrote = fwrite(object->GetBufferPointer(), 1, object->GetBufferSize(), out);
    if (fclose(out) != 0 || wrote != object->GetBufferSize()) {
        fprintf(stderr, "%s: short write\n", output);
        return 1;
    }
    return 0;
}
