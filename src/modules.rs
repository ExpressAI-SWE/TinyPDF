//! Resolves trusted optional modules and adapts the native print ABI to the reader.

use std::{
    ffi::c_void,
    os::windows::ffi::OsStrExt,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    ptr, slice,
};

#[cfg(not(feature = "static-print"))]
use std::{path::Path, sync::Mutex};

#[cfg(not(feature = "static-print"))]
use libloading::os::windows::Library;
#[cfg(not(feature = "static-print"))]
use tinypdf_module_abi::Version;
use tinypdf_module_abi::print as abi;

use crate::pdf::Document;

// Module slots are empty at startup. Failed loads leave the slot empty so
// users can retry after restoring a missing or damaged application file.
#[cfg(not(feature = "static-print"))]
struct ModuleSlot<Api>(Mutex<Option<Api>>);

#[cfg(not(feature = "static-print"))]
impl<Api: Copy> ModuleSlot<Api> {
    const fn new() -> Self {
        Self(Mutex::new(None))
    }

    fn get(
        &self,
        file: &str,
        version_symbol: &[u8],
        expected: u32,
        bind: impl FnOnce(&Library) -> Result<Api, libloading::Error>,
    ) -> Result<Api, String> {
        let mut slot = self.0.lock().map_err(|error| error.to_string())?;
        if let Some(api) = *slot {
            return Ok(api);
        }

        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        let directory = executable
            .parent()
            .ok_or("TinyPDF has no application directory.")?;
        let directory = directory
            .canonicalize()
            .map_err(|error| error.to_string())?;
        let candidate = directory.join(file);
        let path = candidate
            .canonicalize()
            .map_err(|error| error.to_string())?;
        if path.parent() != Some(directory.as_path())
            || path.file_name() != Some(Path::new(file).as_os_str())
        {
            return Err("The module must be a file in the TinyPDF application directory.".into());
        }

        use windows_sys::Win32::System::LibraryLoader::LOAD_LIBRARY_SEARCH_SYSTEM32;
        // The primary image has an absolute, application-controlled path.
        // Its dependencies may resolve only from Windows' system directories.
        let library = unsafe { Library::load_with_flags(path, LOAD_LIBRARY_SEARCH_SYSTEM32) }
            .map_err(|error| error.to_string())?;
        let version = unsafe { library.get::<Version>(version_symbol) }
            .map_err(|_| "The module does not expose a compatible ABI version.")?;
        let found = unsafe { version() };
        if found != expected {
            return Err(format!(
                "Module ABI {found} is incompatible with ABI {expected}."
            ));
        }
        let api = bind(&library).map_err(|error| error.to_string())?;
        // Keep verified code mapped until all optional work has ended at exit.
        std::mem::forget(library);
        *slot = Some(api);
        Ok(api)
    }
}

#[cfg(not(feature = "static-print"))]
static PRINTING: ModuleSlot<PrintApi> = ModuleSlot::new();

#[derive(Clone, Copy)]
struct PrintApi {
    list: abi::List,
    spool: abi::Spool,
}

impl PrintApi {
    #[cfg(not(feature = "static-print"))]
    fn load() -> Result<Self, String> {
        PRINTING
            .get(abi::DLL, b"tinypdf_print_abi\0", abi::VERSION, |library| unsafe {
                Ok(Self {
                    list: *library.get(b"tinypdf_print_list\0")?,
                    spool: *library.get(b"tinypdf_print_spool\0")?,
                })
            })
            .map_err(|error| format!("Windows printing is unavailable. Restore {} from the matching TinyPDF package and retry. {error}", abi::DLL))
    }

    #[cfg(feature = "static-print")]
    fn load() -> Result<Self, String> {
        use tinypdf_printing::*;
        Ok(Self {
            list: tinypdf_print_list,
            spool: tinypdf_print_spool,
        })
    }
}

pub fn printers() -> Result<Vec<String>, String> {
    let api = PrintApi::load()?;
    let mut printers: Vec<String> = Vec::new();
    let mut error = [0; 512];
    let status = unsafe {
        (api.list)(
            ptr::from_mut(&mut printers).cast(),
            collect_printer,
            &mut error,
        )
    };
    if status == abi::OK {
        Ok(printers)
    } else {
        Err(read_error(&error))
    }
}

// The module borrows the list only while enumerating. Copy each name while its
// UTF-16 buffer is live, with the allocation owned by the reader.
unsafe extern "C" fn collect_printer(context: *mut c_void, name: *const u16, length: usize) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| {
        let printers = unsafe { &mut *context.cast::<Vec<String>>() };
        let name = unsafe { slice::from_raw_parts(name, length) };
        printers.push(String::from_utf16_lossy(name));
    })) {
        Ok(()) => abi::OK,
        Err(payload) => {
            std::mem::forget(payload);
            abi::PANICKED
        }
    }
}

pub struct PrintJob {
    pub printer: String,
    pub title: String,
    pub output: Option<PathBuf>,
    pub pages: std::ops::Range<u32>,
    pub copies: u32,
    pub rotation: u8,
}

impl PrintJob {
    pub fn print(&self, document: &Document<'_>) -> Result<(), String> {
        if !document.can_print() {
            return Err("This PDF does not allow printing.".into());
        }
        if self.pages.is_empty() || self.pages.end > document.page_count() {
            return Err("The selected pages are outside this document.".into());
        }
        let api = PrintApi::load()?;
        let printer: Vec<u16> = self.printer.encode_utf16().chain([0]).collect();
        let title: Vec<u16> = self
            .title
            .encode_utf16()
            .filter(|unit| *unit != 0)
            .chain([0])
            .collect();
        let output: Option<Vec<u16>> = self
            .output
            .as_ref()
            .map(|path| path.as_os_str().encode_wide().chain([0]).collect());
        let job = abi::Job {
            printer: printer.as_ptr(),
            title: title.as_ptr(),
            output: output.as_ref().map_or(ptr::null(), |path| path.as_ptr()),
            start: self.pages.start,
            end: self.pages.end,
            copies: self.copies,
            rotation: self.rotation,
        };
        // The document remains on its worker. Every borrowed string, pointer,
        // and renderer callback stays valid until this synchronous job returns.
        let render = abi::Document {
            context: ptr::from_ref(document).cast(),
            high_quality: u8::from(document.can_print_high_quality()),
            has_forms: u8::from(document.has_form_fields()),
            page_size,
            vector,
            raster,
        };
        let mut error = [0; 512];
        let status = unsafe { (api.spool)(&job, &render, &mut error) };
        if status == abi::OK {
            Ok(())
        } else {
            Err(read_error(&error))
        }
    }
}

fn read_error(error: &abi::Error) -> String {
    let length = error
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(error.len());
    if length == 0 {
        "Windows printing failed.".into()
    } else {
        String::from_utf8_lossy(&error[..length]).into_owned()
    }
}

fn render_callback(
    error: &mut abi::Error,
    render: impl FnOnce() -> Result<(), crate::pdf::PdfError>,
) -> i32 {
    match catch_unwind(AssertUnwindSafe(render)) {
        Ok(Ok(())) => abi::OK,
        Ok(Err(failure)) => {
            abi::write_error(error, &failure.to_string());
            abi::FAILED
        }
        Err(payload) => {
            std::mem::forget(payload);
            abi::write_error(error, "An internal error interrupted PDF rendering.");
            abi::PANICKED
        }
    }
}

unsafe extern "C" fn page_size(
    context: *const c_void,
    page: u32,
    output: *mut [f32; 2],
    error: *mut abi::Error,
) -> i32 {
    render_callback(unsafe { &mut *error }, || {
        let document = unsafe { &*context.cast::<Document<'_>>() };
        let (width, height) = document.page_size(page)?;
        unsafe { *output = [width, height] };
        Ok(())
    })
}

unsafe extern "C" fn vector(
    context: *const c_void,
    page: u32,
    device: *mut c_void,
    area: *const [i32; 4],
    rotation: u8,
    error: *mut abi::Error,
) -> i32 {
    render_callback(unsafe { &mut *error }, || {
        let document = unsafe { &*context.cast::<Document<'_>>() };
        unsafe { document.print_page(page, device, *area, rotation) }
    })
}

unsafe extern "C" fn raster(
    context: *const c_void,
    page: u32,
    width: u32,
    height: u32,
    rotation: u8,
    pixels: *mut u8,
    length: usize,
    error: *mut abi::Error,
) -> i32 {
    render_callback(unsafe { &mut *error }, || {
        let document = unsafe { &*context.cast::<Document<'_>>() };
        let pixels = unsafe { slice::from_raw_parts_mut(pixels, length) };
        document.render_rgba(page, width, height, rotation, pixels, || false)
    })
}

pub fn benchmark_print() -> Result<(), String> {
    let started = std::time::Instant::now();
    printers()?;
    println!(
        "print_first_call_ms={:.4}",
        started.elapsed().as_secs_f64() * 1_000.
    );
    Ok(())
}
