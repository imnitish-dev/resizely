//! The C library functions libwebp calls, for wasm32-unknown-unknown (which has no libc).
//! memcpy/memset and the math functions come from Rust's compiler-builtins.
#![allow(unsafe_code)]

use std::alloc::{alloc, alloc_zeroed, dealloc, realloc as re, Layout};
use std::ffi::c_void;

// Each block starts with its size, so free/realloc can rebuild the Layout.
const HEAD: usize = 16;
fn layout(n: usize) -> Option<Layout> {
    Layout::from_size_align(n.checked_add(HEAD)?, HEAD).ok()
}
unsafe fn finish(p: *mut u8, n: usize) -> *mut c_void {
    if p.is_null() {
        return p.cast();
    }
    *(p as *mut usize) = n;
    p.add(HEAD).cast()
}

#[cfg_attr(target_arch = "wasm32", unsafe(no_mangle))]
pub unsafe extern "C" fn malloc(n: usize) -> *mut c_void {
    layout(n).map_or(std::ptr::null_mut(), |l| finish(alloc(l), n))
}
#[cfg_attr(target_arch = "wasm32", unsafe(no_mangle))]
pub unsafe extern "C" fn calloc(n: usize, size: usize) -> *mut c_void {
    let Some(n) = n.checked_mul(size) else {
        return std::ptr::null_mut();
    };
    layout(n).map_or(std::ptr::null_mut(), |l| finish(alloc_zeroed(l), n))
}
#[cfg_attr(target_arch = "wasm32", unsafe(no_mangle))]
pub unsafe extern "C" fn free(p: *mut c_void) {
    if !p.is_null() {
        let p = (p as *mut u8).sub(HEAD);
        dealloc(p, layout(*(p as *mut usize)).unwrap());
    }
}
#[cfg_attr(target_arch = "wasm32", unsafe(no_mangle))]
pub unsafe extern "C" fn realloc(p: *mut c_void, n: usize) -> *mut c_void {
    if p.is_null() {
        return malloc(n);
    }
    let (Some(_), base) = (layout(n), (p as *mut u8).sub(HEAD)) else {
        return std::ptr::null_mut();
    };
    finish(
        re(base, layout(*(base as *mut usize)).unwrap(), n + HEAD),
        n,
    )
}

type Cmp = unsafe extern "C" fn(*const c_void, *const c_void) -> i32;

#[cfg_attr(target_arch = "wasm32", unsafe(no_mangle))]
pub unsafe extern "C" fn qsort(base: *mut c_void, n: usize, size: usize, cmp: Cmp) {
    if n < 2 || size == 0 {
        return;
    }
    let bytes = std::slice::from_raw_parts_mut(base as *mut u8, n * size);
    let at = |i: usize| bytes.as_ptr().add(i * size) as *const c_void;
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| cmp(at(a), at(b)).cmp(&0));
    let sorted: Vec<u8> = order
        .iter()
        .flat_map(|&i| bytes[i * size..(i + 1) * size].to_vec())
        .collect();
    bytes.copy_from_slice(&sorted);
}
#[cfg_attr(target_arch = "wasm32", unsafe(no_mangle))]
pub unsafe extern "C" fn bsearch(
    key: *const c_void,
    base: *const c_void,
    n: usize,
    size: usize,
    cmp: Cmp,
) -> *mut c_void {
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let p = (base as *const u8).add(mid * size) as *const c_void;
        match cmp(key, p) {
            0 => return p as *mut c_void,
            c if c < 0 => hi = mid,
            _ => lo = mid + 1,
        }
    }
    std::ptr::null_mut()
}

#[cfg(test)]
mod tests {
    // Runs natively, against the same code the wasm build uses.
    use super::*;
    unsafe extern "C" fn by_i32(a: *const c_void, b: *const c_void) -> i32 {
        (*(a as *const i32)).cmp(&*(b as *const i32)) as i32
    }
    #[test]
    fn sort_search_and_alloc() {
        unsafe {
            let mut v = [5i32, -1, 9, 3, 3, 0];
            qsort(v.as_mut_ptr().cast(), v.len(), 4, by_i32);
            assert_eq!(v, [-1, 0, 3, 3, 5, 9]);
            let k = 5i32;
            let hit = bsearch(
                (&k as *const i32).cast(),
                v.as_ptr().cast(),
                v.len(),
                4,
                by_i32,
            );
            assert_eq!(*(hit as *const i32), 5);
            let k = 4i32;
            assert!(bsearch(
                (&k as *const i32).cast(),
                v.as_ptr().cast(),
                v.len(),
                4,
                by_i32
            )
            .is_null());
            let p = calloc(10, 4) as *mut u8;
            assert!((0..40).all(|i| *p.add(i) == 0));
            *p.add(39) = 7;
            let p = realloc(p.cast(), 4000) as *mut u8;
            assert_eq!(*p.add(39), 7);
            free(p.cast());
        }
    }
}
