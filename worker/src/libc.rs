//! The C libraries are built for wasm32-unknown-unknown, which has no C library. Pure functions
//! (snprintf, strtod, qsort, ...) are linked from Emscripten's libc.a by build.sh; the allocator
//! comes from here so C and Rust share one heap.

use std::alloc::{alloc, dealloc, realloc as grow, Layout};
use std::ptr;

/// Every block starts with a 16-byte header that holds the size the caller asked for.
const HEADER: usize = 16;

unsafe fn layout(size: usize) -> Layout {
    Layout::from_size_align_unchecked(size + HEADER, HEADER)
}

#[no_mangle]
pub unsafe extern "C" fn malloc(size: usize) -> *mut u8 {
    if size > isize::MAX as usize - HEADER {
        return ptr::null_mut();
    }
    let block = alloc(layout(size));
    if block.is_null() {
        return block;
    }
    *(block as *mut usize) = size;
    block.add(HEADER)
}

#[no_mangle]
pub unsafe extern "C" fn calloc(count: usize, size: usize) -> *mut u8 {
    let Some(total) = count.checked_mul(size) else { return ptr::null_mut() };
    let p = malloc(total);
    if !p.is_null() {
        ptr::write_bytes(p, 0, total);
    }
    p
}

#[no_mangle]
pub unsafe extern "C" fn realloc(p: *mut u8, size: usize) -> *mut u8 {
    if p.is_null() {
        return malloc(size);
    }
    if size > isize::MAX as usize - HEADER {
        return ptr::null_mut();
    }
    let block = p.sub(HEADER);
    let old = *(block as *mut usize);
    let moved = grow(block, layout(old), size + HEADER);
    if moved.is_null() {
        return moved;
    }
    *(moved as *mut usize) = size;
    moved.add(HEADER)
}

#[no_mangle]
pub unsafe extern "C" fn free(p: *mut u8) {
    if p.is_null() {
        return;
    }
    let block = p.sub(HEADER);
    dealloc(block, layout(*(block as *mut usize)));
}

#[no_mangle]
pub unsafe extern "C" fn posix_memalign(out: *mut *mut u8, align: usize, size: usize) -> i32 {
    const EINVAL: i32 = 28;
    const ENOMEM: i32 = 48;
    if align > HEADER || !align.is_power_of_two() {
        return EINVAL;
    }
    let p = malloc(size);
    if p.is_null() {
        return ENOMEM;
    }
    *out = p;
    0
}
