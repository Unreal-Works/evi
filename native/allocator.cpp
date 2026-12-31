// Luau makes millions of small allocations, and on several threads at once, which the
// allocators of Windows and Linux are slow at. evi itself uses mimalloc as well, see
// src/main.rs.

#include <cstddef>
#include <new>

extern "C"
{
    void* mi_new(std::size_t size);
    void* mi_new_nothrow(std::size_t size);
    void* mi_new_aligned(std::size_t size, std::size_t alignment);
    void* mi_new_aligned_nothrow(std::size_t size, std::size_t alignment);
    void mi_free(void* pointer);
}

// The variants for arrays and for deleting with a size go through these.
void* operator new(std::size_t size)
{
    return mi_new(size);
}

void* operator new(std::size_t size, const std::nothrow_t&) noexcept
{
    return mi_new_nothrow(size);
}

void* operator new(std::size_t size, std::align_val_t alignment)
{
    return mi_new_aligned(size, static_cast<std::size_t>(alignment));
}

void* operator new(std::size_t size, std::align_val_t alignment, const std::nothrow_t&) noexcept
{
    return mi_new_aligned_nothrow(size, static_cast<std::size_t>(alignment));
}

void operator delete(void* pointer) noexcept
{
    mi_free(pointer);
}

void operator delete(void* pointer, std::align_val_t) noexcept
{
    mi_free(pointer);
}
