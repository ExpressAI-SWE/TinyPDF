//! Versioned interfaces for application-supplied native modules.
use std::ffi::c_void;

pub type Version = unsafe extern "C" fn() -> u32;

pub mod print {
    use super::c_void;
    pub const DLL: &str = "tinypdf_printing.dll";
    pub const VERSION: u32 = 2;
    pub const OK: i32 = 0;
    pub const FAILED: i32 = -1;
    pub const PANICKED: i32 = -2;
    pub type Error = [u8; 512];

    // Strings are UTF-8. Errors are zero-filled by the caller and NUL-terminated.
    pub fn write_error(buffer: &mut Error, message: &str) {
        let mut length = message.len().min(buffer.len() - 1);
        while !message.is_char_boundary(length) {
            length -= 1;
        }
        buffer[..length].copy_from_slice(&message.as_bytes()[..length]);
        buffer[length] = 0;
    }

    // The name is borrowed UTF-16, with length in code units and no terminator.
    pub type OnPrinter = unsafe extern "C" fn(*mut c_void, *const u16, usize) -> i32;
    pub type List = unsafe extern "C" fn(*mut c_void, OnPrinter, *mut Error) -> i32;
    pub type Spool = unsafe extern "C" fn(*const Job, *const Document, *mut Error) -> i32;

    // UTF-16 pointers are borrowed NUL-terminated strings. Output may be null.
    // Page indexes are zero-based and end is exclusive.
    #[repr(C)]
    pub struct Job {
        pub printer: *const u16,
        pub title: *const u16,
        pub output: *const u16,
        pub start: u32,
        pub end: u32,
        pub copies: u32,
        pub rotation: u8,
    }

    // All pointers are valid only for the synchronous call. The host owns
    // context and callback error buffers are borrowed from the caller.
    // The printer DC and raster allocation are owned by the printing module.
    #[repr(C)]
    pub struct Document {
        pub context: *const c_void,
        pub high_quality: u8,
        pub has_forms: u8,
        pub page_size: unsafe extern "C" fn(*const c_void, u32, *mut [f32; 2], *mut Error) -> i32,
        pub vector: unsafe extern "C" fn(
            *const c_void,
            u32,
            *mut c_void,
            *const [i32; 4],
            u8,
            *mut Error,
        ) -> i32,
        pub raster: unsafe extern "C" fn(
            *const c_void,
            u32,
            u32,
            u32,
            u8,
            *mut u8,
            usize,
            *mut Error,
        ) -> i32,
    }
}
