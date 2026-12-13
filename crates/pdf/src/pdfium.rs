use std::{
    cell::{Cell, Ref, RefCell},
    collections::HashSet,
    env,
    ffi::{CString, c_char, c_int, c_uint, c_ulong, c_void},
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Write},
    marker::PhantomData,
    ops::Deref,
    path::{Path, PathBuf},
    ptr,
    rc::Rc,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::SystemTime,
};

use libloading::Library;

mod annotations;
mod objects;
mod pages;
pub use objects::{PageObject, PageObjectKind};
mod text_editing;
pub use text_editing::{PageObjectText, PageTextEdit};
#[path = "rasterizer.rs"]
mod rasterizer;
use super::{
    Annotation, AnnotationInfo, AnnotationKind, OutlineEntry, PageCoordinates, PdfError, Point,
    Rect, RenderRegion, Selection,
};
use rasterizer::NativeRasterizer;
pub use rasterizer::{RasterRequest, Rasterizer, Renderer};

type Raw = *mut c_void;
type Close = unsafe extern "system" fn(Raw);
const ANNOT: c_int = 0x01;
const REVERSE_BYTE_ORDER: c_int = 0x10;
const LIMITED_IMAGE_CACHE: c_int = 0x200;
#[cfg(windows)]
const PRINTING: c_int = 0x800;
const BITMAP_BGRA: c_int = 4;
const RENDER_PAUSED: c_int = 1;
const RENDER_DONE: c_int = 2;
const SAVE_FULL_COPY: c_ulong = 1 << 1;
const PERMISSION_PRINT: c_ulong = 1 << 2;
const PERMISSION_MODIFY: c_ulong = 1 << 3;
const PERMISSION_COPY: c_ulong = 1 << 4;
const PERMISSION_ANNOTATE: c_ulong = 1 << 5;
const PERMISSION_PRINT_HIGH_QUALITY: c_ulong = 1 << 11;
const NATIVE_STREAM_BUDGET: u64 = 24 * 1024 * 1024;
const MAX_BITMAP_BYTES: usize = 256 * 1024 * 1024;
const MAX_WIDE_BYTES: c_ulong = 512 * 1024;
static ENGINE_ACTIVE: AtomicBool = AtomicBool::new(false);
static SAVE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[repr(C)]
struct FileAccess {
    length: c_ulong,
    read: unsafe extern "C" fn(Raw, c_ulong, *mut u8, c_ulong) -> c_int,
    context: Raw,
}

#[repr(C)]
struct FileWriter {
    version: c_int,
    write: unsafe extern "C" fn(*mut FileWriter, *const c_void, c_ulong) -> c_int,
}

#[repr(C)]
struct SaveWriter {
    api: FileWriter,
    file: BufWriter<File>,
    error: Option<io::Error>,
}

#[repr(C)]
struct Pause {
    version: c_int,
    check: unsafe extern "C" fn(*mut Pause) -> c_int,
    context: Raw,
}

struct PauseState<T> {
    cancelled: bool,
    predicate: T,
}

#[repr(C)]
#[derive(Default)]
struct PageSize {
    width: f32,
    height: f32,
}

#[repr(C)]
#[derive(Default)]
struct QuadPoints {
    points: [Point; 4],
}

// Version 1 prefix of FPDF_FORMFILLINFO, supported by TinyPDF's non-XFA build.
#[repr(C)]
struct FormInfo {
    version: c_int,
    release: Option<unsafe extern "C" fn(*mut FormInfo)>,
    invalidate: unsafe extern "C" fn(*mut FormInfo, Raw, f64, f64, f64, f64),
    selected_rect: Option<unsafe extern "C" fn(*mut FormInfo, Raw, f64, f64, f64, f64)>,
    set_cursor: unsafe extern "C" fn(*mut FormInfo, c_int),
    set_timer:
        unsafe extern "C" fn(*mut FormInfo, c_int, Option<unsafe extern "C" fn(c_int)>) -> c_int,
    kill_timer: unsafe extern "C" fn(*mut FormInfo, c_int),
    local_time: unsafe extern "C" fn(*mut FormInfo) -> FormSystemTime,
    on_change: Option<unsafe extern "C" fn(*mut FormInfo)>,
    get_page: unsafe extern "C" fn(*mut FormInfo, Raw, c_int) -> Raw,
    current_page: Option<unsafe extern "C" fn(*mut FormInfo, Raw) -> Raw>,
    rotation: unsafe extern "C" fn(*mut FormInfo, Raw) -> c_int,
    named_action: unsafe extern "C" fn(*mut FormInfo, *const c_char),
    text_focus: Option<unsafe extern "C" fn(*mut FormInfo, *const u16, c_ulong, c_int)>,
    uri_action: Option<unsafe extern "C" fn(*mut FormInfo, *const c_char)>,
    goto_action: Option<unsafe extern "C" fn(*mut FormInfo, c_int, c_int, *mut f32, c_int)>,
    js_platform: Raw,
}

#[repr(C)]
struct FormSystemTime {
    fields: [u16; 8],
}

#[repr(C)]
struct FormContext {
    info: FormInfo,
    page: Cell<(c_int, Raw)>,
}

// Matches PDFium's public fpdfview, fpdf_progressive, fpdf_text, fpdf_doc,
// fpdf_annot and fpdf_save headers.
macro_rules! pdfium_bindings {
    ($($(#[$attribute:meta])* $name:ident: $signature:ty = $symbol:literal;)*) => {
        struct Bindings {
            $($(#[$attribute])* $name: $signature,)*
            _library: Library,
            path: PathBuf,
            objects: std::cell::OnceCell<Option<objects::ObjectBindings>>,
            text_edits: std::cell::OnceCell<Option<text_editing::TextEditBindings>>,
            page_rotation: std::cell::OnceCell<Option<pages::RotationBindings>>,
            page_extraction: std::cell::OnceCell<Option<pages::ExtractionBindings>>,
            pdfium_render: std::cell::OnceCell<Result<Box<dyn pdfium_render::prelude::PdfiumLibraryBindings>, String>>,
            pdfium_rs: std::cell::OnceCell<Result<Box<firecrawl_pdfium::sys::Bindings>, String>>,
        }

        impl Bindings {
            fn library(path: &Path) -> Result<Library, PdfError> {
                // Load only the bundled library or an explicitly configured absolute path.
                #[cfg(not(windows))]
                let loaded = unsafe { Library::new(path) };
                #[cfg(windows)]
                let loaded = unsafe {
                    use libloading::os::windows::{
                        Library as WindowsLibrary, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
                        LOAD_LIBRARY_SEARCH_SYSTEM32,
                    };
                    WindowsLibrary::load_with_flags(path,
                        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
                        .map(Library::from)
                };
                loaded.map_err(|error| PdfError::Library(format!("{}: {error}", path.display())))
            }

            fn load(path: &Path) -> Result<Self, PdfError> {
                let path = path.canonicalize()?;
                let library = Self::library(&path)?;
                Ok(Self {
                    $($(#[$attribute])* $name: *unsafe { library.get::<$signature>($symbol) }
                        .map_err(|error| PdfError::Library(format!("{}: {error}", path.display())))?,)*
                    _library: library,
                    path,
                    objects: std::cell::OnceCell::new(),
                    text_edits: std::cell::OnceCell::new(),
                    page_rotation: std::cell::OnceCell::new(),
                    page_extraction: std::cell::OnceCell::new(),
                    pdfium_render: std::cell::OnceCell::new(),
                    pdfium_rs: std::cell::OnceCell::new(),
                })
            }
        }
    };
}

pdfium_bindings! {
    init: unsafe extern "system" fn() = b"FPDF_InitLibrary\0";
    destroy: unsafe extern "system" fn() = b"FPDF_DestroyLibrary\0";
    open: unsafe extern "system" fn(*mut FileAccess, *const c_char) -> Raw = b"FPDF_LoadCustomDocument\0";
    close_document: Close = b"FPDF_CloseDocument\0";
    last_error: unsafe extern "system" fn() -> c_ulong = b"FPDF_GetLastError\0";
    page_count: unsafe extern "system" fn(Raw) -> c_int = b"FPDF_GetPageCount\0";
    page_size: unsafe extern "system" fn(Raw, c_int, *mut PageSize) -> c_int = b"FPDF_GetPageSizeByIndexF\0";
    load_page: unsafe extern "system" fn(Raw, c_int) -> Raw = b"FPDF_LoadPage\0";
    close_page: Close = b"FPDF_ClosePage\0";
    device_to_page: unsafe extern "system" fn(Raw, c_int, c_int, c_int, c_int, c_int, c_int, c_int, *mut f64, *mut f64) -> c_int = b"FPDF_DeviceToPage\0";
    bitmap: unsafe extern "system" fn(c_int, c_int, c_int, Raw, c_int) -> Raw = b"FPDFBitmap_CreateEx\0";
    destroy_bitmap: Close = b"FPDFBitmap_Destroy\0";
    render_start: unsafe extern "system" fn(Raw, Raw, c_int, c_int, c_int, c_int, c_int, c_int, *mut Pause) -> c_int = b"FPDF_RenderPageBitmap_Start\0";
    render_continue: unsafe extern "system" fn(Raw, *mut Pause) -> c_int = b"FPDF_RenderPage_Continue\0";
    close_render: Close = b"FPDF_RenderPage_Close\0";
    form_type: unsafe extern "system" fn(Raw) -> c_int = b"FPDF_GetFormType\0";
    init_forms: unsafe extern "system" fn(Raw, *mut FormInfo) -> Raw = b"FPDFDOC_InitFormFillEnvironment\0";
    close_forms: Close = b"FPDFDOC_ExitFormFillEnvironment\0";
    form_after_load: unsafe extern "system" fn(Raw, Raw) = b"FORM_OnAfterLoadPage\0";
    form_before_close: unsafe extern "system" fn(Raw, Raw) = b"FORM_OnBeforeClosePage\0";
    draw_forms: unsafe extern "system" fn(Raw, Raw, Raw, c_int, c_int, c_int, c_int, c_int, c_int) = b"FPDF_FFLDraw\0";
    count_chars: unsafe extern "system" fn(Raw) -> c_int = b"FPDFText_CountChars\0";
    load_text: unsafe extern "system" fn(Raw) -> Raw = b"FPDFText_LoadPage\0";
    close_text: Close = b"FPDFText_ClosePage\0";
    char_index_at: unsafe extern "system" fn(Raw, f64, f64, f64, f64) -> c_int = b"FPDFText_GetCharIndexAtPos\0";
    get_text: unsafe extern "system" fn(Raw, c_int, c_int, *mut u16) -> c_int = b"FPDFText_GetText\0";
    count_rects: unsafe extern "system" fn(Raw, c_int, c_int) -> c_int = b"FPDFText_CountRects\0";
    text_rect: unsafe extern "system" fn(Raw, c_int, *mut f64, *mut f64, *mut f64, *mut f64) -> c_int = b"FPDFText_GetRect\0";
    find_start: unsafe extern "system" fn(Raw, *const u16, c_ulong, c_int) -> Raw = b"FPDFText_FindStart\0";
    find_next: unsafe extern "system" fn(Raw) -> c_int = b"FPDFText_FindNext\0";
    find_index: unsafe extern "system" fn(Raw) -> c_int = b"FPDFText_GetSchResultIndex\0";
    find_count: unsafe extern "system" fn(Raw) -> c_int = b"FPDFText_GetSchCount\0";
    find_close: Close = b"FPDFText_FindClose\0";
    bookmark_child: unsafe extern "system" fn(Raw, Raw) -> Raw = b"FPDFBookmark_GetFirstChild\0";
    bookmark_next: unsafe extern "system" fn(Raw, Raw) -> Raw = b"FPDFBookmark_GetNextSibling\0";
    bookmark_title: unsafe extern "system" fn(Raw, Raw, c_ulong) -> c_ulong = b"FPDFBookmark_GetTitle\0";
    bookmark_dest: unsafe extern "system" fn(Raw, Raw) -> Raw = b"FPDFBookmark_GetDest\0";
    bookmark_action: unsafe extern "system" fn(Raw) -> Raw = b"FPDFBookmark_GetAction\0";
    action_type: unsafe extern "system" fn(Raw) -> c_ulong = b"FPDFAction_GetType\0";
    action_dest: unsafe extern "system" fn(Raw, Raw) -> Raw = b"FPDFAction_GetDest\0";
    dest_index: unsafe extern "system" fn(Raw, Raw) -> c_int = b"FPDFDest_GetDestPageIndex\0";
    metadata: unsafe extern "system" fn(Raw, *const c_char, Raw, c_ulong) -> c_ulong = b"FPDF_GetMetaText\0";
    permissions: unsafe extern "system" fn(Raw) -> c_ulong = b"FPDF_GetDocPermissions\0";
    save: unsafe extern "system" fn(Raw, *mut FileWriter, c_ulong) -> c_int = b"FPDF_SaveAsCopy\0";
    create_annotation: unsafe extern "system" fn(Raw, c_int) -> Raw = b"FPDFPage_CreateAnnot\0";
    count_annotations: unsafe extern "system" fn(Raw) -> c_int = b"FPDFPage_GetAnnotCount\0";
    get_annotation: unsafe extern "system" fn(Raw, c_int) -> Raw = b"FPDFPage_GetAnnot\0";
    close_annotation: Close = b"FPDFPage_CloseAnnot\0";
    remove_annotation: unsafe extern "system" fn(Raw, c_int) -> c_int = b"FPDFPage_RemoveAnnot\0";
    annotation_subtype: unsafe extern "system" fn(Raw) -> c_int = b"FPDFAnnot_GetSubtype\0";
    set_annotation_rect: unsafe extern "system" fn(Raw, *const Rect) -> c_int = b"FPDFAnnot_SetRect\0";
    get_annotation_rect: unsafe extern "system" fn(Raw, *mut Rect) -> c_int = b"FPDFAnnot_GetRect\0";
    set_annotation_color: unsafe extern "system" fn(Raw, c_int, c_uint, c_uint, c_uint, c_uint) -> c_int = b"FPDFAnnot_SetColor\0";
    set_annotation_border: unsafe extern "system" fn(Raw, f32, f32, f32) -> c_int = b"FPDFAnnot_SetBorder\0";
    set_annotation_flags: unsafe extern "system" fn(Raw, c_int) -> c_int = b"FPDFAnnot_SetFlags\0";
    set_annotation_string: unsafe extern "system" fn(Raw, *const c_char, *const u16) -> c_int = b"FPDFAnnot_SetStringValue\0";
    get_annotation_string: unsafe extern "system" fn(Raw, *const c_char, *mut u16, c_ulong) -> c_ulong = b"FPDFAnnot_GetStringValue\0";
    set_appearance: unsafe extern "system" fn(Raw, c_int, *const u16) -> c_int = b"FPDFAnnot_SetAP\0";
    append_quad: unsafe extern "system" fn(Raw, *const QuadPoints) -> c_int = b"FPDFAnnot_AppendAttachmentPoints\0";
    count_quads: unsafe extern "system" fn(Raw) -> usize = b"FPDFAnnot_CountAttachmentPoints\0";
    get_quad: unsafe extern "system" fn(Raw, usize, *mut QuadPoints) -> c_int = b"FPDFAnnot_GetAttachmentPoints\0";
    add_stroke: unsafe extern "system" fn(Raw, *const Point, usize) -> c_int = b"FPDFAnnot_AddInkStroke\0";
    get_stroke: unsafe extern "system" fn(Raw, c_ulong, *mut Point, c_ulong) -> c_ulong = b"FPDFAnnot_GetInkListPath\0";
    #[cfg(windows)]
    print: unsafe extern "system" fn(Raw, Raw, c_int, c_int, c_int, c_int, c_int, c_int) -> c_int = b"FPDF_RenderPage\0";
}

struct Handle {
    raw: Raw,
    close: Close,
}

impl Handle {
    fn new(raw: Raw, close: Close, error: &'static str) -> Result<Self, PdfError> {
        if raw.is_null() {
            return Err(PdfError::Pdf(error));
        }
        Ok(Self { raw, close })
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // Each successful open is paired with its matching PDFium close function.
        unsafe { (self.close)(self.raw) }
    }
}

impl Bindings {
    fn object_api(&self) -> Option<&objects::ObjectBindings> {
        self.objects
            .get_or_init(|| objects::ObjectBindings::load(&self._library))
            .as_ref()
    }
}

pub struct Pdfium {
    api: Bindings,
    _worker_thread: PhantomData<Rc<()>>,
}

impl Pdfium {
    pub fn load() -> Result<Self, PdfError> {
        let name = if cfg!(windows) {
            "pdfium.dll"
        } else if cfg!(target_os = "macos") {
            "libpdfium.dylib"
        } else {
            "libpdfium.so"
        };
        let mut candidates = Vec::new();
        if let Some(path) = env::var_os("PDFIUM_LIBRARY_PATH") {
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return Err(PdfError::Library(
                    "PDFIUM_LIBRARY_PATH must be an absolute path.".into(),
                ));
            }
            candidates.push(if path.is_dir() { path.join(name) } else { path });
        } else if let Ok(executable) = env::current_exe()
            && let Some(directory) = executable.parent()
        {
            candidates.extend([
                directory.join(name),
                directory.join("lib").join(name),
                directory.join("../Frameworks").join(name),
                directory.join("../lib/tinypdf").join(name),
            ]);
        }
        let path = candidates.into_iter().find(|candidate| candidate.is_file())
            .ok_or_else(|| PdfError::Library(format!(
                "Could not find {name}. Extract the full TinyPDF archive or rebuild TinyPDF, then reopen the app. If you set PDFIUM_LIBRARY_PATH, check that it points to the PDFium library for your system."
            )))?;
        let api = Bindings::load(&path)?;
        ENGINE_ACTIVE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                PdfError::Library("PDFium is already running on another thread.".into())
            })?;
        // PDFium's process-wide state is exclusively owned by this non-Send value.
        unsafe { (api.init)() };
        Ok(Self {
            api,
            _worker_thread: PhantomData,
        })
    }

    pub fn open<'a>(
        &'a self,
        path: &Path,
        password: Option<&str>,
    ) -> Result<Document<'a>, PdfError> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(PdfError::Invalid("Select a regular PDF file."));
        }
        #[cfg(unix)]
        let stamp = FileStamp::read(&metadata)?;
        #[cfg(windows)]
        let stamp = FileStamp::read(&file, &metadata)?;
        let length = native_file_length(stamp.length)?;
        let requested = std::path::absolute(path)?;
        let target = requested.canonicalize()?;
        let password = password
            .map(CString::new)
            .transpose()
            .map_err(|_| PdfError::Invalid("PDF passwords cannot contain a null character."))?;
        let source = Rc::new(FileSource {
            file,
            length,
            stamp,
            bytes_read: Cell::new(0),
        });
        let native = NativeDocument::open(&self.api, &source, password.as_deref())?;
        let pages = unsafe { (self.api.page_count)(native.handle.raw) };
        if pages <= 0 {
            return Err(PdfError::Pdf("This PDF has no readable pages."));
        }
        if pages > 1_000_000 {
            return Err(PdfError::Invalid(
                "This PDF exceeds the supported page count.",
            ));
        }
        let permissions = unsafe { (self.api.permissions)(native.handle.raw) };
        Ok(Document {
            text_edits: RefCell::default(),
            native: RefCell::new(native),
            api: &self.api,
            pages: pages as u32,
            permissions,
            can_reopen: Cell::new(password.is_none() && metadata.len() > NATIVE_STREAM_BUDGET),
            native_edited: Cell::new(false),
            destination: RefCell::new(SaveDestination {
                requested,
                target,
                stamp,
            }),
            source,
        })
    }
}

impl Drop for Pdfium {
    fn drop(&mut self) {
        // Borrowing the engine ensures all open documents have closed before global teardown.
        unsafe { (self.api.destroy)() };
        ENGINE_ACTIVE.store(false, Ordering::Release);
    }
}

unsafe extern "C" fn read_file(
    context: Raw,
    offset: c_ulong,
    output: *mut u8,
    size: c_ulong,
) -> c_int {
    let size = size as usize;
    if size == 0 {
        return 1;
    }
    if output.is_null() || context.is_null() || size > isize::MAX as usize {
        return 0;
    }
    // PDFium supplies a writable size-byte buffer and calls this only during file access.
    let source = unsafe { &*context.cast::<FileSource>() };
    let bytes = unsafe { std::slice::from_raw_parts_mut(output, size) };
    #[allow(clippy::unnecessary_cast)] // Windows unsigned long is 32-bit.
    let offset = offset as u64;
    let read = read_at(&source.file, bytes, offset).is_ok();
    if read {
        source
            .bytes_read
            .set(source.bytes_read.get().saturating_add(size as u64));
    }
    c_int::from(read)
}

fn read_at(file: &File, bytes: &mut [u8], offset: u64) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::read_exact_at(file, bytes, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut filled = 0;
        while filled < bytes.len() {
            match file.seek_read(&mut bytes[filled..], offset + filled as u64) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(count) => filled += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

unsafe extern "C" fn write_file(
    writer: *mut FileWriter,
    input: *const c_void,
    size: c_ulong,
) -> c_int {
    let size = size as usize;
    if size == 0 {
        return 1;
    }
    if writer.is_null() || input.is_null() || size > isize::MAX as usize {
        return 0;
    }
    // FileWriter is the repr(C) prefix of the SaveWriter passed to PDFium.
    let writer = unsafe { &mut *writer.cast::<SaveWriter>() };
    let bytes = unsafe { std::slice::from_raw_parts(input.cast::<u8>(), size) };
    if let Err(error) = writer.file.write_all(bytes) {
        writer.error.get_or_insert(error);
        return 0;
    }
    1
}

unsafe extern "C" fn check_pause<T: Fn() -> bool>(pause: *mut Pause) -> c_int {
    // PDFium calls the hook synchronously with the Pause and state owned by the render.
    let state = unsafe { &mut *(*pause).context.cast::<PauseState<T>>() };
    state.cancelled |=
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(&state.predicate)).unwrap_or(true);
    c_int::from(state.cancelled)
}

struct FormEnvironment {
    handle: Handle,
    context: Rc<FormContext>,
}

impl FormEnvironment {
    fn new(api: &Bindings, document: Raw) -> Result<Self, PdfError> {
        let context = Rc::new(FormContext {
            info: FormInfo {
                version: 1,
                release: None,
                invalidate: form_invalidate,
                selected_rect: None,
                set_cursor: form_cursor,
                set_timer: form_timer,
                kill_timer: form_cursor,
                local_time: form_time,
                on_change: None,
                get_page: form_page,
                current_page: None,
                rotation: form_rotation,
                named_action: form_named_action,
                text_focus: None,
                uri_action: None,
                goto_action: None,
                js_platform: ptr::null_mut(),
            },
            page: Cell::new((-1, ptr::null_mut())),
        });
        // The non-XFA viewer supplies no actions, JavaScript runtime or timers.
        // The form engine uses the callbacks until the Handle closes.
        let raw = unsafe { (api.init_forms)(document, Rc::as_ptr(&context).cast_mut().cast()) };
        let handle = Handle::new(
            raw,
            api.close_forms,
            "PDFium could not load this PDF's form fields.",
        )?;
        Ok(Self { handle, context })
    }
}

unsafe extern "C" fn form_invalidate(_: *mut FormInfo, _: Raw, _: f64, _: f64, _: f64, _: f64) {}
unsafe extern "C" fn form_cursor(_: *mut FormInfo, _: c_int) {}
unsafe extern "C" fn form_timer(
    _: *mut FormInfo,
    _: c_int,
    _: Option<unsafe extern "C" fn(c_int)>,
) -> c_int {
    0
}
unsafe extern "C" fn form_time(_: *mut FormInfo) -> FormSystemTime {
    FormSystemTime { fields: [0; 8] }
}
unsafe extern "C" fn form_rotation(_: *mut FormInfo, _: Raw) -> c_int {
    0
}
unsafe extern "C" fn form_named_action(_: *mut FormInfo, _: *const c_char) {}

unsafe extern "C" fn form_page(info: *mut FormInfo, _: Raw, index: c_int) -> Raw {
    // FormInfo is the repr(C) prefix of FormContext, held by FormEnvironment.
    let (loaded_index, page) = unsafe { (&*info.cast::<FormContext>()).page.get() };
    if index == loaded_index {
        page
    } else {
        ptr::null_mut()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    length: u64,
    modified: SystemTime,
    identity: (u64, u64),
}

impl FileStamp {
    #[cfg(unix)]
    fn read(metadata: &fs::Metadata) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            length: metadata.len(),
            modified: metadata.modified()?,
            identity: (metadata.dev(), metadata.ino()),
        })
    }

    #[cfg(windows)]
    fn read(file: &File, metadata: &fs::Metadata) -> io::Result<Self> {
        use std::{mem::MaybeUninit, os::windows::io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut information = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // The live Windows file handle permits attribute queries. The API initializes
        // the result on success.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), information.as_mut_ptr()) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        let information = unsafe { information.assume_init() };
        Ok(Self {
            length: metadata.len(),
            modified: metadata.modified()?,
            identity: (
                u64::from(information.dwVolumeSerialNumber),
                (u64::from(information.nFileIndexHigh) << 32)
                    | u64::from(information.nFileIndexLow),
            ),
        })
    }

    fn from_file(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        #[cfg(unix)]
        return Self::read(&metadata);
        #[cfg(windows)]
        Self::read(file, &metadata)
    }

    fn at(path: &Path) -> io::Result<Option<Self>> {
        #[cfg(unix)]
        let current = path.metadata().and_then(|metadata| Self::read(&metadata));
        #[cfg(windows)]
        let current = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;

            OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .open(path)
                .and_then(|file| Self::from_file(&file))
        };
        match current {
            Ok(stamp) => Ok(Some(stamp)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

struct SaveDestination {
    requested: PathBuf,
    target: PathBuf,
    stamp: FileStamp,
}

fn resolve_destination(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // A dangling symlink has an ambiguous destination and may have been
            // changed to redirect this save.
            if path.symlink_metadata().is_ok() {
                return Err(error);
            }
            let parent = path
                .parent()
                .ok_or_else(|| io::Error::other("Missing output directory"))?;
            let name = path
                .file_name()
                .ok_or_else(|| io::Error::other("Missing output filename"))?;
            Ok(parent.canonicalize()?.join(name))
        }
        Err(error) => Err(error),
    }
}
#[cfg(unix)]
fn publish_new_copy(temporary: &Path, destination: &Path) -> io::Result<()> {
    fs::hard_link(temporary, destination)
}

#[cfg(windows)]
fn publish_new_copy(temporary: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let temporary = wide(temporary);
    let destination = wide(destination);
    // No MOVEFILE_REPLACE_EXISTING or MOVEFILE_COPY_ALLOWED.
    if unsafe { MoveFileExW(temporary.as_ptr(), destination.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

struct FileSource {
    file: File,
    length: c_ulong,
    stamp: FileStamp,
    bytes_read: Cell<u64>,
}

fn native_file_length(length: u64) -> Result<c_ulong, PdfError> {
    #[cfg(windows)]
    {
        c_ulong::try_from(length).map_err(|_| {
            PdfError::Invalid("The PDF exceeds the file size supported by this build.")
        })
    }
    #[cfg(not(windows))]
    Ok(length)
}

struct NativeDocument {
    raster_page: RefCell<Option<(c_int, Rc<Handle>)>>,
    forms: Option<FormEnvironment>,
    handle: Handle,
}

impl NativeDocument {
    fn open(
        api: &Bindings,
        source: &Rc<FileSource>,
        password: Option<&std::ffi::CStr>,
    ) -> Result<Self, PdfError> {
        let mut access = FileAccess {
            length: source.length,
            read: read_file,
            context: Rc::as_ptr(source).cast_mut().cast(),
        };
        let password = password.map_or(ptr::null(), |password| password.as_ptr());
        // PDFium copies the access descriptor. The Rc keeps its file context alive.
        let raw = unsafe { (api.open)(&mut access, password) };
        if raw.is_null() {
            return Err(match unsafe { (api.last_error)() } {
                2 => PdfError::Pdf("PDFium could not read the PDF file."),
                3 => PdfError::Pdf("This file is not a readable PDF."),
                4 => PdfError::PasswordRequired,
                5 => PdfError::Pdf("This PDF uses an unsupported encryption method."),
                _ => PdfError::Pdf("PDFium could not open this document."),
            });
        }
        let handle = Handle {
            raw,
            close: api.close_document,
        };
        let form_type = unsafe { (api.form_type)(raw) };
        let forms = if form_type == 1 || form_type == 3 {
            Some(FormEnvironment::new(api, raw)?)
        } else {
            None
        };
        Ok(Self {
            raster_page: RefCell::default(),
            forms,
            handle,
        })
    }
}

struct LoadedPage<'a> {
    handle: Rc<Handle>,
    document: Ref<'a, NativeDocument>,
}

impl Deref for LoadedPage<'_> {
    type Target = Handle;

    fn deref(&self) -> &Self::Target {
        &self.handle
    }
}

pub struct Document<'a> {
    // Detached page objects must be destroyed before their native document.
    text_edits: RefCell<text_editing::TextEditRegistry>,
    native: RefCell<NativeDocument>,
    api: &'a Bindings,
    pages: u32,
    permissions: c_ulong,
    can_reopen: Cell<bool>,
    native_edited: Cell<bool>,
    destination: RefCell<SaveDestination>,
    source: Rc<FileSource>,
}

impl Document<'_> {
    pub fn page_count(&self) -> u32 {
        self.pages
    }

    fn page_index(&self, page: u32) -> Result<c_int, PdfError> {
        if page >= self.pages {
            return Err(PdfError::Invalid("Page number is outside this PDF."));
        }
        Ok(page as c_int)
    }

    fn load_page(&self, page: u32) -> Result<LoadedPage<'_>, PdfError> {
        let index = self.page_index(page)?;
        self.recycle_stream_cache(NATIVE_STREAM_BUDGET);
        let document = self.native.borrow();
        let raw = unsafe { (self.api.load_page)(document.handle.raw, index) };
        let handle = Handle::new(raw, self.api.close_page, "PDFium could not load this page.")?;
        Ok(LoadedPage {
            handle: Rc::new(handle),
            document,
        })
    }

    fn load_raster_page(&self, index: c_int) -> Result<LoadedPage<'_>, PdfError> {
        let document = self.native.borrow();
        let cached = document
            .raster_page
            .borrow()
            .as_ref()
            .filter(|(page, _)| *page == index)
            .map(|(_, handle)| handle.clone());
        if let Some(handle) = cached {
            return Ok(LoadedPage { handle, document });
        }
        document.raster_page.borrow_mut().take();
        drop(document);
        let page = self.load_page(index as u32)?;
        // Reuse PDFium's parsed page and image cache across adjacent tiles.
        page.document
            .raster_page
            .replace(Some((index, page.handle.clone())));
        Ok(page)
    }

    pub fn release_raster_page(&self) {
        self.native.borrow().raster_page.borrow_mut().take();
    }

    pub fn recycle_stream_cache(&self, budget: u64) {
        if !self.can_reopen.get()
            || self.native_edited.get()
            || self.source.bytes_read.get() < budget
        {
            return;
        }
        // PDFium retains stream copies for the document lifetime. Reopen only a
        // pristine document backed by the same file, at a page boundary.
        let Ok(mut native) = self.native.try_borrow_mut() else {
            return;
        };
        let still_original =
            FileStamp::from_file(&self.source.file).is_ok_and(|stamp| stamp == self.source.stamp);
        if still_original {
            self.source.bytes_read.set(0);
            if let Ok(reopened) = NativeDocument::open(self.api, &self.source, None) {
                *native = reopened;
                return;
            }
        }
        self.can_reopen.set(false);
    }

    pub fn page_size(&self, page: u32) -> Result<(f32, f32), PdfError> {
        let index = self.page_index(page)?;
        let mut size = PageSize::default();
        let success =
            unsafe { (self.api.page_size)(self.native.borrow().handle.raw, index, &mut size) };
        if success == 0
            || !size.width.is_finite()
            || !size.height.is_finite()
            || size.width <= 0.0
            || size.height <= 0.0
        {
            return Err(PdfError::Pdf("This PDF page has invalid dimensions."));
        }
        Ok((size.width, size.height))
    }

    pub fn page_coordinates(&self, page: u32, rotation: u8) -> Result<PageCoordinates, PdfError> {
        let page = self.load_page(page)?;
        self.loaded_page_coordinates(&page, rotation)
    }

    fn loaded_page_coordinates(
        &self,
        page: &Handle,
        rotation: u8,
    ) -> Result<PageCoordinates, PdfError> {
        let rotation = c_int::from(rotation % 4);
        let map = |x, y| {
            let (mut pdf_x, mut pdf_y) = (0.0, 0.0);
            let result = unsafe {
                (self.api.device_to_page)(
                    page.raw, 0, 0, 1, 1, rotation, x, y, &mut pdf_x, &mut pdf_y,
                )
            };
            if result == 0 || !pdf_x.is_finite() || !pdf_y.is_finite() {
                return Err(PdfError::Pdf("This page has invalid coordinates."));
            }
            Ok(Point {
                x: pdf_x as f32,
                y: pdf_y as f32,
            })
        };
        let origin = map(0, 0)?;
        let right = map(1, 0)?;
        let bottom = map(0, 1)?;
        let horizontal = Point {
            x: right.x - origin.x,
            y: right.y - origin.y,
        };
        let vertical = Point {
            x: bottom.x - origin.x,
            y: bottom.y - origin.y,
        };
        let determinant = horizontal.x * vertical.y - horizontal.y * vertical.x;
        if !determinant.is_finite() || determinant.abs() <= f32::EPSILON {
            return Err(PdfError::Pdf("This page has invalid coordinates."));
        }
        Ok(PageCoordinates {
            origin,
            horizontal,
            vertical,
        })
    }

    pub fn render_rgba(
        &self,
        page: u32,
        width: u32,
        height: u32,
        rotation: u8,
        output: &mut [u8],
        cancel: impl Fn() -> bool,
    ) -> Result<(), PdfError> {
        self.render_region_rgba(
            page,
            RenderRegion {
                x: 0,
                y: 0,
                width,
                height,
                full_width: width,
                full_height: height,
            },
            rotation,
            output,
            false,
            cancel,
        )
        .map(|_| ())
    }

    pub fn render_region_rgba<T: Fn() -> bool>(
        &self,
        page: u32,
        region: RenderRegion,
        rotation: u8,
        output: &mut [u8],
        include_coordinates: bool,
        cancel: T,
    ) -> Result<Option<PageCoordinates>, PdfError> {
        self.render_native_region(
            page,
            region,
            rotation,
            output,
            include_coordinates,
            cancel,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_native_region<T: Fn() -> bool>(
        &self,
        page: u32,
        region: RenderRegion,
        rotation: u8,
        output: &mut [u8],
        include_coordinates: bool,
        cancel: T,
        rasterizer: Option<NativeRasterizer<'_>>,
    ) -> Result<Option<PageCoordinates>, PdfError> {
        let RenderRegion {
            x,
            y,
            width,
            height,
            full_width,
            full_height,
        } = region;
        let stride = region.stride(output.len())?;
        if cancel() {
            return Err(PdfError::Cancelled);
        }
        let page_index = self.page_index(page)?;
        let page = self.load_raster_page(page_index)?;
        output.fill(255);
        // FPDFBitmap_BGRA with REVERSE_BYTE_ORDER writes RGBA into the caller's buffer.
        let bitmap = unsafe {
            (self.api.bitmap)(
                width as c_int,
                height as c_int,
                BITMAP_BGRA,
                output.as_mut_ptr().cast(),
                stride,
            )
        };
        let bitmap = Handle::new(
            bitmap,
            self.api.destroy_bitmap,
            "PDFium could not allocate the bitmap.",
        )?;
        let mut state = PauseState {
            cancelled: false,
            predicate: cancel,
        };
        let mut pause = Pause {
            version: 1,
            check: check_pause::<T>,
            context: (&raw mut state).cast(),
        };
        let flags = ANNOT | REVERSE_BYTE_ORDER | LIMITED_IMAGE_CACHE;
        let result = if let Some(rasterizer) = rasterizer {
            // Both bindings address the exact PDFium image that owns these handles.
            unsafe { rasterizer.render(bitmap.raw, page.raw, region, rotation, flags) };
            RENDER_DONE
        } else {
            unsafe {
                let mut result = (self.api.render_start)(
                    bitmap.raw,
                    page.raw,
                    -(x as c_int),
                    -(y as c_int),
                    full_width as c_int,
                    full_height as c_int,
                    c_int::from(rotation % 4),
                    flags,
                    &mut pause,
                );
                let _render = Handle {
                    raw: page.raw,
                    close: self.api.close_render,
                };
                while result == RENDER_PAUSED && !state.cancelled && !(state.predicate)() {
                    result = (self.api.render_continue)(page.raw, &mut pause);
                }
                result
            }
        };
        if state.cancelled || (state.predicate)() {
            return Err(PdfError::Cancelled);
        }
        if result != RENDER_DONE {
            return Err(PdfError::Pdf("PDFium could not render this page."));
        }
        if let Some(forms) = &page.document.forms {
            forms.context.page.set((page_index, page.raw));
            unsafe {
                let form = forms.handle.raw;
                (self.api.form_after_load)(page.raw, form);
                // The progressive page pass already painted non-widget annotations.
                (self.api.draw_forms)(
                    form,
                    bitmap.raw,
                    page.raw,
                    -(x as c_int),
                    -(y as c_int),
                    full_width as c_int,
                    full_height as c_int,
                    c_int::from(rotation % 4),
                    REVERSE_BYTE_ORDER,
                );
                (self.api.form_before_close)(page.raw, form);
            }
            forms.context.page.set((-1, ptr::null_mut()));
        }
        Ok(if include_coordinates {
            self.loaded_page_coordinates(&page, rotation).ok()
        } else {
            None
        })
    }

    fn text_page(&self, page: &Handle) -> Result<Handle, PdfError> {
        let raw = unsafe { (self.api.load_text)(page.raw) };
        Handle::new(
            raw,
            self.api.close_text,
            "PDFium could not read the text on this page.",
        )
    }

    fn text_rects(&self, text_page: &Handle, start: c_int, count: c_int) -> Vec<Rect> {
        let rects = unsafe { (self.api.count_rects)(text_page.raw, start, count) };
        (0..rects)
            .filter_map(|index| {
                let (mut left, mut top, mut right, mut bottom) = (0.0, 0.0, 0.0, 0.0);
                let success = unsafe {
                    (self.api.text_rect)(
                        text_page.raw,
                        index,
                        &mut left,
                        &mut top,
                        &mut right,
                        &mut bottom,
                    )
                };
                let rect = Rect {
                    left: left as f32,
                    top: top as f32,
                    right: right as f32,
                    bottom: bottom as f32,
                };
                (success != 0 && rect.is_valid()).then_some(rect)
            })
            .collect()
    }

    pub fn search_page(&self, page: u32, query: &str) -> Result<Vec<Vec<Rect>>, PdfError> {
        self.search_page_up_to(page, query, usize::MAX)
    }

    pub fn search_page_up_to(
        &self,
        page: u32,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Vec<Rect>>, PdfError> {
        if limit == 0 || query.is_empty() {
            return Ok(Vec::new());
        }
        if query.contains('\0') || query.len() > 16_384 {
            return Err(PdfError::Invalid("The search text is invalid or too long."));
        }
        let query = wide(query);
        let page = self.load_page(page)?;
        let text = self.text_page(&page)?;
        let search = unsafe { (self.api.find_start)(text.raw, query.as_ptr(), 0, 0) };
        let search = Handle::new(
            search,
            self.api.find_close,
            "PDFium could not search this page.",
        )?;
        let mut matches = Vec::new();
        while matches.len() < limit && unsafe { (self.api.find_next)(search.raw) } != 0 {
            let index = unsafe { (self.api.find_index)(search.raw) };
            let count = unsafe { (self.api.find_count)(search.raw) };
            let rects = self.text_rects(&text, index, count);
            if !rects.is_empty() {
                matches.push(rects);
            }
        }
        Ok(matches)
    }

    pub fn page_text(&self, page: u32) -> Result<String, PdfError> {
        if !self.allows_copy() {
            return Err(PdfError::Invalid("This PDF restricts text extraction."));
        }
        let page = self.load_page(page)?;
        let text = self.text_page(&page)?;
        let count = unsafe { (self.api.count_chars)(text.raw) };
        if count < 0 || count > 1024 * 1024 {
            return Err(PdfError::Invalid(
                "This page exceeds the text extraction limit.",
            ));
        }
        Ok(self.read_text(&text, 0, count))
    }

    // PDFium reserves up to two UTF-16 units per character plus a terminator.
    fn read_text(&self, text: &Handle, first: c_int, count: c_int) -> String {
        let mut buffer = vec![0_u16; count as usize * 2 + 1];
        let length = unsafe { (self.api.get_text)(text.raw, first, count, buffer.as_mut_ptr()) };
        buffer.truncate(length.saturating_sub(1).max(0) as usize);
        String::from_utf16_lossy(&buffer)
    }

    pub fn allows_copy(&self) -> bool {
        self.permissions & PERMISSION_COPY != 0
    }

    pub fn select(&self, page: u32, start: Point, end: Point) -> Result<Selection, PdfError> {
        if !valid_point(start) || !valid_point(end) {
            return Err(PdfError::Invalid(
                "This text selection is outside valid PDF coordinates.",
            ));
        }
        let page = self.load_page(page)?;
        let text = self.text_page(&page)?;
        let index = |point: Point| unsafe {
            (self.api.char_index_at)(text.raw, f64::from(point.x), f64::from(point.y), 8.0, 8.0)
        };
        let (start, end) = (index(start), index(end));
        if start < 0 || end < 0 {
            return Ok(Selection::default());
        }
        let first = start.min(end);
        let count = (start.max(end) - first).saturating_add(1);
        if count > 1024 * 1024 {
            return Err(PdfError::Invalid(
                "This text selection is too large to copy.",
            ));
        }
        let string = if self.permissions & PERMISSION_COPY != 0 {
            self.read_text(&text, first, count)
        } else {
            String::new()
        };
        Ok(Selection {
            text: string,
            rects: self.text_rects(&text, first, count),
        })
    }

    pub fn outline(&self) -> Vec<OutlineEntry> {
        let mut levels = vec![(
            unsafe { (self.api.bookmark_child)(self.native.borrow().handle.raw, ptr::null_mut()) },
            0_u8,
        )];
        let mut visited = HashSet::new();
        let mut entries = Vec::new();
        while let Some((bookmark, depth)) = levels.pop() {
            if bookmark.is_null() || !visited.insert(bookmark) {
                continue;
            }
            let title = wide_string(|buffer, length| unsafe {
                (self.api.bookmark_title)(bookmark, buffer.cast(), length)
            });
            let mut target =
                unsafe { (self.api.bookmark_dest)(self.native.borrow().handle.raw, bookmark) };
            if target.is_null() {
                let action = unsafe { (self.api.bookmark_action)(bookmark) };
                if !action.is_null() && unsafe { (self.api.action_type)(action) } == 1 {
                    target =
                        unsafe { (self.api.action_dest)(self.native.borrow().handle.raw, action) };
                }
            }
            let index = if target.is_null() {
                -1
            } else {
                unsafe { (self.api.dest_index)(self.native.borrow().handle.raw, target) }
            };
            let page = u32::try_from(index).ok().filter(|page| *page < self.pages);
            entries.push(OutlineEntry { title, depth, page });
            levels.push((
                unsafe { (self.api.bookmark_next)(self.native.borrow().handle.raw, bookmark) },
                depth,
            ));
            if depth < u8::MAX {
                levels.push((
                    unsafe { (self.api.bookmark_child)(self.native.borrow().handle.raw, bookmark) },
                    depth + 1,
                ));
            }
        }
        entries
    }

    pub fn metadata(&self) -> Vec<(String, String)> {
        [
            c"Title",
            c"Author",
            c"Subject",
            c"Keywords",
            c"Creator",
            c"Producer",
            c"CreationDate",
            c"ModDate",
        ]
        .into_iter()
        .filter_map(|tag| {
            let value = wide_string(|buffer, length| unsafe {
                (self.api.metadata)(
                    self.native.borrow().handle.raw,
                    tag.as_ptr(),
                    buffer.cast(),
                    length,
                )
            });
            (!value.is_empty()).then(|| (tag.to_string_lossy().into_owned(), value))
        })
        .collect()
    }

    pub fn save_as(&self, path: &Path) -> Result<(), PdfError> {
        self.save(path, true, None, false).map(|_| ())
    }

    /// Publishes a complete copy only if the destination does not exist.
    /// On Unix, the destination filesystem must support hard links.
    pub fn save_new_copy(&self, path: &Path) -> Result<(), PdfError> {
        self.save(path, false, None, false).map(|_| ())
    }

    /// Rewrite reachable objects and compress unfiltered streams through PDFium.
    /// Never publish a larger file or change the active save destination.
    pub fn compress_copy(&self, path: &Path) -> Result<(u64, u64), PdfError> {
        if !self.allows_copy() || self.permissions & PERMISSION_MODIFY == 0 {
            return Err(PdfError::Pdf("This PDF does not permit compression."));
        }
        // Rewriting a signed PDF would invalidate its signatures.
        let count = unsafe {
            self.api
                ._library
                .get::<unsafe extern "system" fn(Raw) -> c_int>(b"FPDF_GetSignatureCount\0")
        }
        .map_err(|_| PdfError::Pdf("PDFium cannot check signatures."))?;
        if unsafe { count(self.native.borrow().handle.raw) } != 0 {
            return Err(PdfError::Pdf("Compression is unavailable for signed PDFs."));
        }
        let bytes = self.save(path, false, None, true)?;
        Ok((self.source.stamp.length, bytes))
    }

    fn save(
        &self,
        path: &Path,
        replace: bool,
        output: Option<Raw>,
        smaller_only: bool,
    ) -> Result<u64, PdfError> {
        let requested = std::path::absolute(path)?;
        let path = resolve_destination(&requested)?;
        let expected = FileStamp::at(&path)?;
        if !replace && expected.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Choose a new output PDF path.",
            )
            .into());
        }
        {
            let last = self.destination.borrow();
            if (last.requested == requested || last.target == path)
                && (last.target != path || expected != Some(last.stamp))
            {
                return Err(PdfError::Pdf(
                    "The output PDF changed outside TinyPDF. Choose a different Save As path.",
                ));
            }
        }
        self.verify_source()?;
        let parent = path
            .parent()
            .ok_or(PdfError::Invalid("Select a valid output path."))?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let (temporary, file) = loop {
            let sequence = SAVE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let temporary = parent.join(format!(".tinypdf-{}-{sequence}.tmp", std::process::id()));
            match options.open(&temporary) {
                Ok(file) => break (temporary, file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        };
        let result = (|| {
            let mut writer = SaveWriter {
                api: FileWriter {
                    version: 1,
                    write: write_file,
                },
                file: BufWriter::new(file),
                error: None,
            };
            // The synchronous writer streams a complete copy without discarding encryption.
            let saved = unsafe {
                (self.api.save)(
                    output.unwrap_or_else(|| self.native.borrow().handle.raw),
                    (&raw mut writer).cast(),
                    SAVE_FULL_COPY,
                )
            };
            if let Some(error) = writer.error.take() {
                return Err(error.into());
            }
            if saved == 0 {
                return Err(PdfError::Pdf("PDFium could not save this document."));
            }
            writer.file.flush()?;
            if let Ok(metadata) = path.metadata() {
                writer
                    .file
                    .get_ref()
                    .set_permissions(metadata.permissions())
                    .map_err(|error| {
                        io::Error::new(
                            error.kind(),
                            format!(
                                "Could not preserve the destination PDF’s permissions. {error}"
                            ),
                        )
                    })?;
            }
            let bytes = writer.file.get_ref().metadata()?.len();
            if smaller_only && bytes >= self.source.stamp.length {
                return Err(PdfError::Pdf(
                    "No smaller PDF was possible without reducing quality. No file was created.",
                ));
            }
            writer.file.get_ref().sync_all()?;
            drop(writer);
            if !replace {
                self.verify_source()?;
                if resolve_destination(&requested)? != path {
                    return Err(PdfError::Pdf("The output PDF path changed while saving."));
                }
                // Publish without replacement, failing even if a file
                // or source alias appeared after the checks above.
                publish_new_copy(&temporary, &path)?;
                return Ok(bytes);
            }
            let stamp = FileStamp::at(&temporary)?
                .ok_or(PdfError::Pdf("The temporary PDF is no longer available."))?;
            let mut retry_delays = [25, 55, 110, 220].into_iter();
            loop {
                // Refuse a changed source or destination before each replacement attempt.
                self.verify_source()?;
                if resolve_destination(&requested)? != path || FileStamp::at(&path)? != expected {
                    return Err(PdfError::Pdf(
                        "The output PDF changed while TinyPDF was saving. Choose a different Save As path.",
                    ));
                }
                match fs::rename(&temporary, &path) {
                    Ok(()) => break,
                    Err(error) => {
                        if cfg!(windows)
                            && matches!(error.raw_os_error(), Some(5 | 32 | 33))
                            && let Some(delay) = retry_delays.next()
                        {
                            std::thread::sleep(std::time::Duration::from_millis(delay));
                            continue;
                        }
                        return Err(io::Error::new(
                            error.kind(),
                            format!("Could not replace the PDF. Close it in other apps or choose Save As. {error}"),
                        ).into());
                    }
                }
            }
            *self.destination.borrow_mut() = SaveDestination {
                requested,
                target: path,
                stamp,
            };
            Ok(bytes)
        })();
        if !replace || result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }

    fn verify_source(&self) -> Result<(), PdfError> {
        if FileStamp::from_file(&self.source.file)? != self.source.stamp {
            return Err(PdfError::Pdf(
                "The PDF source was modified while open. Reopen it before saving changes.",
            ));
        }
        Ok(())
    }

    pub fn has_form_fields(&self) -> bool {
        self.native.borrow().forms.is_some()
    }

    pub fn can_print(&self) -> bool {
        self.permissions & PERMISSION_PRINT != 0
    }

    pub fn can_print_high_quality(&self) -> bool {
        self.can_print() && self.permissions & PERMISSION_PRINT_HIGH_QUALITY != 0
    }

    /// # Safety
    /// The caller must supply a valid Windows printer device context during an active print page.
    #[cfg(windows)]
    pub unsafe fn print_page(
        &self,
        page: u32,
        dc: Raw,
        area: [i32; 4],
        rotation: u8,
    ) -> Result<(), PdfError> {
        if !self.can_print() {
            return Err(PdfError::Pdf("Printing is restricted by this PDF."));
        }
        let [x, y, width, height] = area;
        if dc.is_null() || width <= 0 || height <= 0 {
            return Err(PdfError::Invalid(
                "The printer returned an invalid page area.",
            ));
        }
        let page = self.load_page(page)?;
        let success = unsafe {
            (self.api.print)(
                dc,
                page.raw,
                x,
                y,
                width,
                height,
                c_int::from(rotation % 4),
                ANNOT | PRINTING,
            )
        };
        if success == 0 {
            return Err(PdfError::Pdf(
                "PDFium could not send this page to the printer.",
            ));
        }
        Ok(())
    }
}

fn wide(input: &str) -> Vec<u16> {
    input.encode_utf16().chain([0]).collect()
}

fn wide_string(read: impl Fn(*mut u16, c_ulong) -> c_ulong) -> String {
    let bytes = read(ptr::null_mut(), 0);
    if !(2..=MAX_WIDE_BYTES).contains(&bytes) || !bytes.is_multiple_of(2) {
        return String::new();
    }
    let mut buffer = vec![0u16; (bytes / 2) as usize];
    let read = read(buffer.as_mut_ptr(), bytes);
    if read != bytes {
        return String::new();
    }
    buffer.pop();
    String::from_utf16_lossy(&buffer)
}

fn valid_point(point: Point) -> bool {
    point.x.is_finite()
        && point.y.is_finite()
        && point.x.abs() <= 10_000_000.0
        && point.y.abs() <= 10_000_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    static PDFIUM_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    #[cfg(windows)]
    fn save_preserves_the_original_when_another_reader_locks_it() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

        let _exclusive = PDFIUM_TEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("locked.pdf");
        let original = fixture();
        fs::write(&path, &original).unwrap();
        let engine = Pdfium::load().unwrap();
        let pdf = engine.open(&path, None).unwrap();
        let external_reader = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)
            .unwrap();
        let error = pdf.save_as(&path).unwrap_err();
        assert!(error.to_string().contains("Close it in other apps"));
        assert_eq!(fs::read(&path).unwrap(), original.as_bytes());
        assert_eq!(fs::read_dir(scratch.path()).unwrap().count(), 1);
        drop(external_reader);
        pdf.save_as(&path).unwrap();
        assert_eq!(engine.open(&path, None).unwrap().page_count(), 2);
    }

    fn fixture() -> String {
        fixture_with_forms(true)
    }

    fn fixture_with_forms(forms: bool) -> String {
        fixture_with_stream(
            forms,
            "1 0 0 rg 25 35 20 10 re f\n0 g BT /F1 16 Tf 55 100 Td (tiny reader tiny) Tj ET\n",
        )
    }

    #[test]
    #[ignore = "requires bundled PDFium or PDFIUM_LIBRARY_PATH"]
    fn compressed_copy_preserves_content_and_never_overwrites() {
        let _exclusive = PDFIUM_TEST.lock().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let input = tmp.path().join("original.pdf");
        let output = tmp.path().join("compressed.pdf");
        let data = fixture_with_stream(
            true,
            &("q Q\n".repeat(10000) + "BT /F1 16 Tf 55 100 Td (sample) Tj ET\n"),
        );
        fs::write(&input, &data).unwrap();
        let api = Pdfium::load().unwrap();
        let original = api.open(&input, None).unwrap();
        let (before, after) = original.compress_copy(&output).unwrap();
        assert!(after < before);
        assert_eq!(after, output.metadata().unwrap().len());
        assert!(original.compress_copy(&output).is_err());
        assert!(original.compress_copy(&input).is_err());
        assert_eq!(fs::read(&input).unwrap(), data.as_bytes());
        let copy = api.open(&output, None).unwrap();
        assert_eq!(copy.page_count(), 2);
        assert!(copy.has_form_fields());
        assert!(copy.page_text(0).unwrap().contains("sample"));
        for page in 0..2 {
            let mut a = vec![0; 200 * 120 * 4];
            let mut b = a.clone();
            original
                .render_rgba(page, 200, 120, 0, &mut a, || false)
                .unwrap();
            copy.render_rgba(page, 200, 120, 0, &mut b, || false)
                .unwrap();
            assert!(a == b);
        }
    }

    fn fixture_with_stream(forms: bool, contents: &str) -> String {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R /Outlines 7 0 R /AcroForm << /Fields [10 0 R] >> >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 240 180] /CropBox [20 30 220 150] /Resources << /Font << /F1 5 0 R >> >> /Contents 6 0 R >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 240 180] /CropBox [20 30 220 150] /Rotate 90 /Resources << /Font << /F1 5 0 R >> >> /Contents 6 0 R /Annots [10 0 R] >>".to_owned(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{contents}endstream", contents.len()),
            "<< /Type /Outlines /First 8 0 R /Last 8 0 R /Count 1 >>".to_owned(),
            "<< /Title (Second page) /Parent 7 0 R /Dest [4 0 R /Fit] >>".to_owned(),
            "<< /Title (TinyPDF engine test) >>".to_owned(),
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (field) /V (existing value) /F 4 /Rect [70 72 100 88] /AP << /N 11 0 R >> /P 4 0 R >>".to_owned(),
            {
                let field = "0 1 0 rg 0 0 30 16 re f\n";
                format!("<< /Type /XObject /Subtype /Form /BBox [0 0 30 16] /Length {} >>\nstream\n{field}endstream", field.len())
            },
        ];
        let mut text = "%PDF-1.7\n".to_owned();
        let mut offsets = Vec::new();
        for (number, object) in objects.into_iter().enumerate() {
            let object = if forms {
                object
            } else {
                object
                    .replace(" /AcroForm << /Fields [10 0 R] >>", "")
                    .replace(" /Annots [10 0 R]", "")
            };
            offsets.push(text.len());
            let _ = writeln!(text, "{} 0 obj\n{object}\nendobj", number + 1);
        }
        let xref = text.len();
        let count = offsets.len() + 1;
        let _ = writeln!(text, "xref\n0 {count}\n0000000000 65535 f ");
        for offset in offsets {
            let _ = writeln!(text, "{offset:010} 00000 n ");
        }
        let _ = writeln!(
            text,
            "trailer\n<< /Size {count} /Root 1 0 R /Info 9 0 R >>\nstartxref\n{xref}\n%%EOF"
        );
        text
    }

    #[test]
    #[cfg_attr(
        not(windows),
        ignore = "requires bundled PDFium or PDFIUM_LIBRARY_PATH"
    )]
    fn all_renderers_draw_the_same_cropped_and_rotated_tile() {
        let _exclusive = PDFIUM_TEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("graphics.pdf");
        fs::write(&path, fixture_with_forms(false)).unwrap();
        let engine = Pdfium::load().unwrap();
        let document = engine.open(&path, None).unwrap();
        for renderer in [
            Renderer::Pdfium,
            Renderer::Hayro,
            Renderer::PdfiumRender,
            Renderer::Pdf2,
            Renderer::PdfiumRs,
        ] {
            let mut rasterizer = Rasterizer::default();
            for (page, rotation) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let mut size = document.page_size(page).unwrap();
                if rotation == 1 {
                    size = (size.1, size.0);
                }
                let coordinates = document.page_coordinates(page, rotation).unwrap();
                let red = coordinates.from_pdf(Point { x: 35., y: 40. });
                let request = RasterRequest {
                    page,
                    region: RenderRegion {
                        x: (red.x * size.0) as u32 - 3,
                        y: (red.y * size.1) as u32 - 3,
                        width: 6,
                        height: 6,
                        full_width: size.0 as u32,
                        full_height: size.1 as u32,
                    },
                    rotation,
                    coordinates: true,
                    edited: false,
                };
                let mut pixels = [0; 144];
                let actual = rasterizer
                    .render(&document, renderer, request, &mut pixels, || false)
                    .unwrap_or_else(|error| {
                        panic!("{renderer:?}, page {page}, rotation {rotation}: {error}")
                    });
                assert_eq!(actual, Some(coordinates));
                assert!(
                    pixels
                        .chunks_exact(4)
                        .all(|pixel| pixel == [255, 0, 0, 255]),
                    "{renderer:?}, page {page}, rotation {rotation}: {pixels:?}"
                );
                assert!(matches!(
                    rasterizer.render(&document, renderer, request, &mut pixels, || true),
                    Err(PdfError::Cancelled)
                ));
            }
        }
    }

    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_file(self.0.join("caf\u{e9}.pdf"));
            let _ = fs::remove_file(self.0.join("invalid.pdf"));
            let _ = fs::remove_file(self.0.join("other.pdf"));
            let _ = fs::remove_file(self.0.join("replacement.pdf"));
            let _ = fs::remove_file(self.0.join("edited-elsewhere.pdf"));
            let _ = fs::remove_file(self.0.join("protected-graphics.pdf"));
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn coordinate_transform_inverts_a_nonzero_rotated_crop() {
        let transform = PageCoordinates {
            origin: Point { x: 30.0, y: 70.0 },
            horizontal: Point { x: 0.0, y: 140.0 },
            vertical: Point { x: 100.0, y: 0.0 },
        };
        let unit = Point { x: 0.25, y: 0.5 };
        let page = Point { x: 80.0, y: 105.0 };
        assert_eq!(transform.to_pdf(unit), page);
        assert_eq!(transform.from_pdf(page), unit);
    }

    #[test]
    #[cfg_attr(
        not(windows),
        ignore = "requires bundled PDFium or PDFIUM_LIBRARY_PATH"
    )]
    fn pdfium_renders_selects_searches_and_reopens_embedded_annotations() {
        let _exclusive = PDFIUM_TEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let scratch = Scratch(env::temp_dir().join(format!(
            "tinypdf-engine-{}-{}",
            std::process::id(),
            SAVE_SEQUENCE.fetch_add(1, Ordering::Relaxed),
        )));
        fs::create_dir(&scratch.0).unwrap();
        let path = scratch.0.join("caf\u{e9}.pdf");
        fs::write(&path, fixture()).unwrap();
        let invalid = scratch.0.join("invalid.pdf");
        fs::write(&invalid, b"not a PDF").unwrap();
        let engine = Pdfium::load().unwrap();
        assert!(engine.open(&invalid, None).is_err());

        let pdf = engine.open(&path, None).unwrap();
        // Force the large-document threshold to exercise reopening on this tiny fixture.
        pdf.can_reopen.set(true);
        let original = pdf.native.borrow().handle.raw;
        pdf.source.bytes_read.set(NATIVE_STREAM_BUDGET);
        assert!(pdf.page_text(0).unwrap().to_lowercase().contains("tiny"));
        assert_eq!(pdf.search_page(0, "tiny").unwrap().len(), 2);
        assert_ne!(pdf.native.borrow().handle.raw, original);
        assert_eq!(pdf.page_count(), 2);
        assert_eq!(pdf.page_size(0).unwrap(), (200.0, 120.0));
        assert_eq!(pdf.page_size(1).unwrap(), (120.0, 200.0));
        assert_eq!(
            pdf.metadata(),
            vec![("Title".into(), "TinyPDF engine test".into())]
        );
        assert_eq!(pdf.outline()[0].title, "Second page");
        assert_eq!(pdf.outline()[0].page, Some(1));
        let text = pdf.search_page(0, "TINY").unwrap();
        assert_eq!(text.len(), 2);
        assert_eq!(pdf.search_page_up_to(0, "tiny", 1).unwrap(), text[..1]);
        assert!(pdf.search_page_up_to(0, "tiny", 0).unwrap().is_empty());
        let center = |rect: Rect| Point {
            x: (rect.left + rect.right) * 0.5,
            y: (rect.bottom + rect.top) * 0.5,
        };
        let selection = pdf
            .select(0, center(text[0][0]), center(text[1][0]))
            .unwrap();
        assert!(selection.text.contains("reader"));

        let mut full = vec![0; 200 * 120 * 4];
        pdf.render_rgba(0, 200, 120, 0, &mut full, || false)
            .unwrap();
        let mut tile = vec![0; 10 * 5 * 4];
        let region = RenderRegion {
            x: 10,
            y: 107,
            width: 10,
            height: 5,
            full_width: 200,
            full_height: 120,
        };
        let coordinates = pdf
            .render_region_rgba(0, region, 0, &mut tile, true, || false)
            .unwrap();
        assert_eq!(coordinates, Some(pdf.page_coordinates(0, 0).unwrap()));
        let index = (107 * 200 + 10) * 4;
        assert_eq!(&full[index..index + 4], &[255, 0, 0, 255]);
        assert!(
            tile.as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == [255, 0, 0, 255])
        );
        assert!(matches!(
            pdf.render_region_rgba(0, region, 0, &mut tile, true, || true),
            Err(PdfError::Cancelled)
        ));
        assert!(
            pdf.render_rgba(0, 200, 120, 0, &mut tile, || false)
                .is_err()
        );
        for (page, rotation, y) in [(0, 0, 150.0), (0, 1, 30.0), (1, 0, 30.0)] {
            let point = pdf
                .page_coordinates(page, rotation)
                .unwrap()
                .to_pdf(Point::default());
            assert!((point.x - 20.0).abs() < 0.001);
            assert!((point.y - y).abs() < 0.001);
        }
        let mut with_form = vec![0; 120 * 200 * 4];
        pdf.render_rgba(1, 120, 200, 0, &mut with_form, || false)
            .unwrap();
        let pos = pdf
            .page_coordinates(1, 0)
            .unwrap()
            .from_pdf(Point { x: 85.0, y: 80.0 });
        let form_pixel = ((pos.y * 200.0) as usize * 120 + (pos.x * 120.0) as usize) * 4;
        assert_eq!(&with_form[form_pixel..form_pixel + 4], &[0, 255, 0, 255]);

        let rect = Rect {
            left: 55.0,
            top: 80.0,
            right: 105.0,
            bottom: 55.0,
        };
        let marks: Vec<_> = AnnotationKind::ALL
            .into_iter()
            .map(|kind| {
                let (rects, points) = match kind {
                    AnnotationKind::Highlight
                    | AnnotationKind::Underline
                    | AnnotationKind::Strikeout => (text[0].clone(), Vec::new()),
                    AnnotationKind::Ink | AnnotationKind::Line | AnnotationKind::Arrow => (
                        Vec::new(),
                        vec![Point { x: 80.0, y: 50.0 }, Point { x: 150.0, y: 50.0 }],
                    ),
                    _ => (vec![rect], Vec::new()),
                };
                Annotation {
                    kind,
                    color: [0, 90, 198, 200],
                    thickness: 3.0,
                    rects,
                    points,
                    text: "Annotation - \u{1f4cc}".into(),
                }
            })
            .collect();
        for (index, annotation) in marks.iter().enumerate() {
            assert_eq!(
                pdf.add_annotation(0, annotation).unwrap(),
                index as i32,
                "{:?}",
                annotation.kind
            );
        }
        assert_eq!(pdf.annotations(0).unwrap().len(), marks.len());
        let edited = pdf.native.borrow().handle.raw;
        pdf.source.bytes_read.set(NATIVE_STREAM_BUDGET);
        assert_eq!(pdf.annotations(0).unwrap().len(), marks.len());
        assert_eq!(pdf.native.borrow().handle.raw, edited);
        let mut with_marks = full.clone();
        pdf.render_rgba(0, 200, 120, 0, &mut with_marks, || false)
            .unwrap();
        let pen = (100 * 200 + 95) * 4;
        assert_ne!(&with_marks[pen..pen + 4], &[255, 255, 255, 255]);
        assert!(
            with_marks
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
        );
        // Saving to the active source path must preserve the current reader and embedded comments.
        pdf.save_as(&path).unwrap();
        pdf.save_as(&path).unwrap();
        assert_eq!(pdf.search_page(0, "tiny").unwrap().len(), 2);

        let other = scratch.0.join("other.pdf");
        fs::write(&other, b"existing Save As target").unwrap();
        pdf.save_as(&other).unwrap();
        pdf.save_as(&other).unwrap();
        assert_eq!(
            engine
                .open(&other, None)
                .unwrap()
                .annotations(0)
                .unwrap()
                .len(),
            marks.len()
        );

        // An atomic replacement with identical size and timestamp still has a different identity.
        let replacement = scratch.0.join("replacement.pdf");
        let original_stamp = FileStamp::at(&other).unwrap().unwrap();
        fs::copy(&other, &replacement).unwrap();
        let replacement_file = OpenOptions::new().write(true).open(&replacement).unwrap();
        replacement_file
            .set_modified(original_stamp.modified)
            .unwrap();
        drop(replacement_file);
        fs::rename(&replacement, &other).unwrap();
        let modified_stamp = FileStamp::at(&other).unwrap().unwrap();
        assert_eq!(
            (modified_stamp.length, modified_stamp.modified),
            (original_stamp.length, original_stamp.modified)
        );
        assert_ne!(modified_stamp.identity, original_stamp.identity);
        assert!(
            matches!(pdf.save_as(&other), Err(PdfError::Pdf(message)) if message.contains("outside TinyPDF"))
        );
        assert_eq!(FileStamp::at(&other).unwrap(), Some(modified_stamp));

        // An in-place third-party write also invalidates the backing PDFium reader.
        let originally_open = scratch.0.join("edited-elsewhere.pdf");
        fs::write(&originally_open, fixture()).unwrap();
        let original = engine.open(&originally_open, None).unwrap();
        fs::write(&originally_open, b"an external writer's new contents").unwrap();
        assert!(original.save_as(&originally_open).is_err());
        assert!(
            matches!(original.save_as(&replacement), Err(PdfError::Pdf(message)) if message.contains("source was modified"))
        );
        assert_eq!(
            fs::read(&originally_open).unwrap(),
            b"an external writer's new contents"
        );
        assert!(!replacement.exists());

        drop(pdf);
        let reopened = engine.open(&path, None).unwrap();
        let reopened_marks = reopened.annotations(0).unwrap();
        assert_eq!(
            reopened_marks
                .iter()
                .map(|entry| &entry.annotation)
                .collect::<Vec<_>>(),
            marks.iter().collect::<Vec<_>>()
        );
        let note = reopened_marks
            .iter()
            .find(|entry| entry.annotation.kind == AnnotationKind::Note)
            .unwrap();
        let mut moved = note.annotation.clone();
        moved.rects[0].left += 5.0;
        let new_index = reopened.replace_annotation(0, note.index, &moved).unwrap();
        assert_eq!(
            reopened.annotations(0).unwrap()[new_index as usize].annotation,
            moved
        );
        reopened.remove_annotation(0, new_index).unwrap();
        reopened.save_as(&path).unwrap();
        drop(reopened);
        assert_eq!(
            engine
                .open(&path, None)
                .unwrap()
                .annotations(0)
                .unwrap()
                .len(),
            marks.len() - 1
        );
    }

    #[test]
    #[cfg_attr(
        not(windows),
        ignore = "requires bundled PDFium or PDFIUM_LIBRARY_PATH"
    )]
    fn protected_pdf_can_retry_password_and_render_image_vector_and_transparency() {
        let _exclusive = PDFIUM_TEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let scratch = Scratch(env::temp_dir().join(format!(
            "tinypdf-protected-{}-{}",
            std::process::id(),
            SAVE_SEQUENCE.fetch_add(1, Ordering::Relaxed),
        )));
        fs::create_dir(&scratch.0).unwrap();
        let path = scratch.0.join("protected-graphics.pdf");
        fs::write(
            &path,
            include_bytes!("../../../tests/fixtures/protected-graphics.pdf"),
        )
        .unwrap();
        let engine = Pdfium::load().unwrap();
        for password in [None, Some("wrong")] {
            assert!(matches!(
                engine.open(&path, password),
                Err(PdfError::PasswordRequired)
            ));
        }
        let pdf = engine.open(&path, Some("classroom")).unwrap();
        assert_eq!(pdf.page_count(), 1);
        let mut rgba = vec![0; 120 * 80 * 4];
        pdf.render_rgba(0, 120, 80, 0, &mut rgba, || false).unwrap();
        let pixel = |x: usize, y: usize| &rgba[(y * 120 + x) * 4..(y * 120 + x) * 4 + 4];
        assert_eq!(pixel(10, 15), &[0, 0, 255, 255]);
        assert_eq!(pixel(90, 20), &[0, 255, 0, 255]);
        let blended = pixel(50, 60);
        assert_eq!((blended[0], blended[3]), (255, 255));
        assert!(blended[1].abs_diff(128) <= 1 && blended[2].abs_diff(128) <= 1);
        drop(pdf);
        fs::remove_file(path).unwrap();
    }
}
