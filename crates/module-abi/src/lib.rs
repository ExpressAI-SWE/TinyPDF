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

/// Editor ABI v1. Paths, PDFium handles and Rust allocations stay with their
/// owners. Every entry point is synchronous. A session is confined to its
/// creating thread and must be closed before unloading the library.
pub mod editor {
    use super::c_void;

    pub const DLL: &str = "tinypdf_editor.dll";
    pub const VERSION: u32 = 1;
    pub const SELECTION: u32 = 1;
    pub const HISTORY: u32 = 2;
    pub const OK: i32 = 0;
    pub const INVALID: i32 = -1;
    pub const PANICKED: i32 = -2;
    pub const NO_SELECTION: u32 = u32::MAX;
    pub const SELECT: u32 = 1;
    pub const UNDO: u32 = 2;
    pub const REDO: u32 = 3;

    pub const UNKNOWN: u32 = 0;
    pub const TEXT: u32 = 1;
    pub const PATH: u32 = 2;
    pub const IMAGE: u32 = 3;
    pub const SHADING: u32 = 4;
    pub const FORM: u32 = 5;

    /// Objects are in paint order. Bounds are left, bottom, right, top in PDF
    /// user space. For has_bounds = 0 the bounds are ignored.
    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct Object {
        pub index: u32,
        pub kind: u32,
        pub has_bounds: u32,
        pub bounds: [f32; 4],
    }

    pub type Capabilities = unsafe extern "C" fn() -> u32;
    // Open copies the objects and writes a new opaque handle on success.
    // No array pointer is needed when count is zero.
    pub type Open = unsafe extern "C" fn(u32, *const Object, u32, *mut *mut c_void) -> i32;
    // SELECT takes an object index or NO_SELECTION. UNDO and REDO ignore index.
    // The current selected index (or NO_SELECTION) is returned on success.
    pub type Command = unsafe extern "C" fn(*mut c_void, u32, u32, *mut u32) -> i32;
    pub type HitTest = unsafe extern "C" fn(*const c_void, f32, f32, *mut u32) -> i32;
    pub type Close = unsafe extern "C" fn(*mut c_void) -> i32;
}
