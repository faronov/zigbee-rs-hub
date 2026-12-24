//! No floating point in C's printf and scanf: about 16 KB of flash.
//!
//! newlib's "nano" printf and scanf convert floats in two functions of
//! their own, meant to be linked only on demand. ESP-IDF's table of
//! functions for the ROM's libc (`newlib_init.c`) names both, so every
//! image got them with `strtod`, `dtoa` and their big numbers. Rust formats
//! and parses its floats itself (`core`), and no C code here does: the one
//! `%f` among ESP-IDF's texts is the Wi-Fi library's ESP-WIFI-MESH power
//! save report, and no image has a mesh.
//!
//! These definitions come before the C library's. A `%f` that reached them
//! would fail its call (newlib's own error and match failure): the
//! argument is not read, and nothing after it is printed.

use core::ffi::{c_int, c_void};

/// newlib `_printf_float`: -1, an output error.
#[unsafe(no_mangle)]
extern "C" fn _printf_float(_r: *mut c_void, _data: *mut c_void, _fp: *mut c_void, _put: *const c_void, _ap: *mut c_void) -> c_int {
    -1
}

/// newlib `_scanf_float`: 1, `MATCH_FAILURE`.
#[unsafe(no_mangle)]
extern "C" fn _scanf_float(_r: *mut c_void, _data: *mut c_void, _fp: *mut c_void, _ap: *mut c_void) -> c_int {
    1
}
