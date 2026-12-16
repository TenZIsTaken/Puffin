#pragma once
#include "context.hpp"
#include <algorithm>
#include <cmath>

namespace select_raw {
constexpr U width = 256, height = 128, pixels = width * height;
constexpr U cases = 16, arms = 3, words = 4096;
using Pixel = std::array<U, 4>;
static_assert(sizeof(Pixel) == 16);
constexpr U frame = pixels * sizeof(Pixel);

inline Bytes pinned(const std::filesystem::path& directory, const char* name,
                    size_t length, const char* hash) {
    auto b = read(directory / name, length);
    require(b.size() == length && digest(b) == hash, name);
    return b;
}
template<class T>
T get(const unsigned char* data, size_t i) {
    T value{};
    std::memcpy(&value, data + i * sizeof(T), sizeof(T));
    return value;
}

} // namespace select_raw
