use super::{
    Close, Document, FileSource, Handle, PERMISSION_MODIFY, PdfError, Point, Raw, Rect, c_char,
    c_int, c_uint, c_ulong, ptr,
};
use std::{
    cell::RefCell,
    mem::ManuallyDrop,
    rc::{Rc, Weak},
};

const TEXT_OBJECT: c_int = 1;
const FILL_TEXT: c_int = 0;
const MAX_TEXT_UNITS: usize = 4096;
const BOUNDS_TOLERANCE: f32 = 0.5;
const INSERT_FONT_SIZE: f32 = 12.0;
const INSERT_LINE_HEIGHT: f32 = 15.0;
const UNAVAILABLE: PdfError = PdfError::Invalid("Text editing is unavailable for this PDF.");
const UNSUPPORTED_STYLE: PdfError = PdfError::Invalid(
    "This text uses a font or graphics style that TinyPDF cannot safely replace.",
);

#[derive(Clone, Debug, PartialEq)]
pub struct PageObjectText {
    pub text: String,
    pub font_name: String,
    pub font_size: f32,
    pub embedded: bool,
    pub bounds: Rect,
}

/// A reversible edit on the owning document. This retains the exact detached
/// PDFium object, including its original font and character spacing.
pub struct PageTextEdit {
    source: Weak<FileSource>,
    page: u32,
    index: u32,
    current: Vec<String>,
    other: Vec<String>,
    detached: Rc<RefCell<Vec<Handle>>>,
}

impl PageTextEdit {
    pub fn page(&self) -> u32 {
        self.page
    }

    pub fn index(&self) -> u32 {
        self.index
    }
}

#[derive(Default)]
pub(super) struct TextEditRegistry(Vec<Weak<RefCell<Vec<Handle>>>>);

impl Drop for TextEditRegistry {
    fn drop(&mut self) {
        for handle in self.0.iter().filter_map(Weak::upgrade) {
            handle.borrow_mut().clear();
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct Matrix {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

// All editor entry points remain optional for readers using older libraries.
macro_rules! text_edit_bindings {
    ($($name:ident: $signature:ty = $symbol:literal;)*) => {
        pub(super) struct TextEditBindings {
            $($name: $signature,)*
        }

        impl TextEditBindings {
            unsafe fn load(library: &libloading::Library) -> Option<Self> {
                Some(Self {
                    $($name: *unsafe { library.get::<$signature>($symbol) }.ok()?,)*
                })
            }
        }
    };
}

text_edit_bindings! {
    get_text: unsafe extern "system" fn(Raw, Raw, *mut u16, c_ulong) -> c_ulong = b"FPDFTextObj_GetText\0";
    font: unsafe extern "system" fn(Raw) -> Raw = b"FPDFTextObj_GetFont\0";
    font_size: unsafe extern "system" fn(Raw, *mut f32) -> c_int = b"FPDFTextObj_GetFontSize\0";
    font_name: unsafe extern "system" fn(Raw, *mut u8, usize) -> usize = b"FPDFFont_GetBaseFontName\0";
    font_embedded: unsafe extern "system" fn(Raw) -> c_int = b"FPDFFont_GetIsEmbedded\0";
    glyph_path: unsafe extern "system" fn(Raw, u32, f32) -> Raw = b"FPDFFont_GetGlyphPath\0";
    create: unsafe extern "system" fn(Raw, Raw, f32) -> Raw = b"FPDFPageObj_CreateTextObj\0";
    create_standard: unsafe extern "system" fn(Raw, *const c_char, f32) -> Raw = b"FPDFPageObj_NewTextObj\0";
    destroy: Close = b"FPDFPageObj_Destroy\0";
    set_text: unsafe extern "system" fn(Raw, *const u16) -> c_int = b"FPDFText_SetText\0";
    get_matrix: unsafe extern "system" fn(Raw, *mut Matrix) -> c_int = b"FPDFPageObj_GetMatrix\0";
    set_matrix: unsafe extern "system" fn(Raw, *const Matrix) -> c_int = b"FPDFPageObj_SetMatrix\0";
    get_fill: unsafe extern "system" fn(Raw, *mut c_uint, *mut c_uint, *mut c_uint, *mut c_uint) -> c_int = b"FPDFPageObj_GetFillColor\0";
    set_fill: unsafe extern "system" fn(Raw, c_uint, c_uint, c_uint, c_uint) -> c_int = b"FPDFPageObj_SetFillColor\0";
    render_mode: unsafe extern "system" fn(Raw) -> c_int = b"FPDFTextObj_GetTextRenderMode\0";
    has_transparency: unsafe extern "system" fn(Raw) -> c_int = b"FPDFPageObj_HasTransparency\0";
    count_marks: unsafe extern "system" fn(Raw) -> c_int = b"FPDFPageObj_CountMarks\0";
    clip_path: unsafe extern "system" fn(Raw) -> Raw = b"FPDFPageObj_GetClipPath\0";
    clip_paths: unsafe extern "system" fn(Raw) -> c_int = b"FPDFClipPath_CountPaths\0";
    insert: unsafe extern "system" fn(Raw, Raw, usize) -> c_int = b"FPDFPage_InsertObjectAtIndex\0";
    remove: unsafe extern "system" fn(Raw, Raw) -> c_int = b"FPDFPage_RemoveObject\0";
    generate: unsafe extern "system" fn(Raw) -> c_int = b"FPDFPage_GenerateContent\0";
    bounding_box: unsafe extern "system" fn(Raw, *mut Rect) -> c_int = b"FPDF_GetPageBoundingBox\0";
}

impl Document<'_> {
    pub fn supports_text_editing(&self) -> bool {
        self.text_edit_api().is_ok()
    }

    fn text_edit_api(&self) -> Result<&TextEditBindings, PdfError> {
        if !self.allows_copy() || self.permissions & PERMISSION_MODIFY == 0 {
            return Err(PdfError::Invalid(
                "This PDF restricts content editing or text extraction.",
            ));
        }
        if !self.supports_page_objects() {
            return Err(UNAVAILABLE);
        }
        self.api
            .text_edits
            .get_or_init(|| unsafe { TextEditBindings::load(&self.api._library) })
            .as_ref()
            .ok_or(UNAVAILABLE)
    }

    pub fn page_object_text(&self, page: u32, index: u32) -> Result<PageObjectText, PdfError> {
        let api = self.text_edit_api()?;
        let page = self.load_page(page)?;
        let object = self.text_object(page.raw, index)?;
        let font = unsafe { (api.font)(object) };
        let mut font_size = 0.0;
        if font.is_null()
            || unsafe { (api.font_size)(object, &mut font_size) } == 0
            || !font_size.is_finite()
            || font_size <= 0.0
        {
            return Err(UNSUPPORTED_STYLE);
        }
        let embedded = match unsafe { (api.font_embedded)(font) } {
            0 => false,
            1 => true,
            _ => return Err(UNSUPPORTED_STYLE),
        };
        Ok(PageObjectText {
            text: self.object_text(api, &page, object)?,
            font_name: api.font_name(font)?,
            font_size,
            embedded,
            bounds: self.object_bounds(object)?,
        })
    }

    pub fn replace_page_object_text(
        &self,
        page: u32,
        index: u32,
        expected: &str,
        replacement: &str,
    ) -> Result<Option<PageTextEdit>, PdfError> {
        let api = self.text_edit_api()?;
        let description = self.page_object_text(page, index)?;
        if description.text != expected {
            return Err(PdfError::Invalid(
                "The selected text changed. Select it again.",
            ));
        }
        if replacement == expected {
            return Ok(None);
        }
        let encoded = encode_replacement(replacement)?;
        if description.embedded || !standard_latin_font(&description.font_name) {
            return Err(UNSUPPORTED_STYLE);
        }
        let loaded = self.load_page(page)?;
        let original = self.text_object(loaded.raw, index)?;
        let mut matrix = Matrix::default();
        let (mut red, mut green, mut blue, mut alpha) = (0, 0, 0, 0);
        // Reuse the original font and text transform. Marked content, clips,
        // transparency, and stroking require state this constructor cannot copy.
        if unsafe {
            (api.render_mode)(original) != FILL_TEXT
                || (api.has_transparency)(original) != 0
                || (api.count_marks)(original) != 0
                || (api.clip_paths)((api.clip_path)(original)) >= 0
                || (api.get_matrix)(original, &mut matrix) == 0
                || (api.get_fill)(original, &mut red, &mut green, &mut blue, &mut alpha) == 0
        } || !matrix.supports_replacement()
        {
            return Err(UNSUPPORTED_STYLE);
        }
        let font = unsafe { (api.font)(original) };
        api.verify_glyphs(font, replacement, description.font_size)?;
        let candidate = Handle::new(
            unsafe { (api.create)(loaded.document.handle.raw, font, description.font_size) },
            api.destroy,
            "PDFium could not create replacement text.",
        )?;
        if unsafe {
            (api.set_text)(candidate.raw, encoded.as_ptr()) == 0
                || (api.set_matrix)(candidate.raw, &matrix) == 0
                || (api.set_fill)(candidate.raw, red, green, blue, alpha) == 0
        } {
            return Err(PdfError::Pdf("PDFium could not prepare replacement text."));
        }
        let mut candidates = vec![candidate];
        let detached = api.exchange(&loaded, index, &[original], &mut candidates, |inserted| {
            let inserted = inserted[0];
            if self.object_text(api, &loaded, inserted)? != replacement {
                return Err(PdfError::Invalid(
                    "The original font cannot encode the replacement text.",
                ));
            }
            let replacement_bounds = self.object_bounds(inserted)?;
            if replacement_bounds.right > description.bounds.right + BOUNDS_TOLERANCE
                || replacement_bounds.left < description.bounds.left - BOUNDS_TOLERANCE
            {
                return Err(PdfError::Invalid(
                    "The replacement is wider than the original text area.",
                ));
            }
            Ok(())
        })?;
        drop(loaded);
        Ok(Some(self.record_text_edit(
            page,
            index,
            vec![replacement.to_owned()],
            vec![description.text],
            detached,
        )))
    }

    /// Inserts plain Helvetica text, with one page object per nonempty line.
    /// The input point is the first baseline in PDF page coordinates.
    pub fn insert_page_text(
        &self,
        page: u32,
        at: Point,
        text: &str,
    ) -> Result<PageTextEdit, PdfError> {
        let api = self.text_edit_api()?;
        if !at.x.is_finite() || !at.y.is_finite() || text.len() > MAX_TEXT_UNITS * 2 {
            return Err(PdfError::Invalid(
                "Choose a valid text position and a shorter text entry.",
            ));
        }
        let loaded = self.load_page(page)?;
        let mut page_bounds = Rect::default();
        if unsafe { (api.bounding_box)(loaded.raw, &mut page_bounds) } == 0
            || !page_bounds.is_valid()
        {
            return Err(PdfError::Pdf(
                "PDFium could not read the visible page bounds.",
            ));
        }
        let mut candidates = Vec::new();
        let mut lines = Vec::new();
        for (line_number, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let encoded = encode_replacement(line)?;
            let raw = unsafe {
                (api.create_standard)(
                    loaded.document.handle.raw,
                    c"Helvetica".as_ptr(),
                    INSERT_FONT_SIZE,
                )
            };
            let candidate =
                Handle::new(raw, api.destroy, "PDFium could not create inserted text.")?;
            api.verify_glyphs(unsafe { (api.font)(raw) }, line, INSERT_FONT_SIZE)?;
            let matrix = Matrix {
                a: 1.0,
                d: 1.0,
                e: at.x,
                f: at.y - line_number as f32 * INSERT_LINE_HEIGHT,
                ..Matrix::default()
            };
            if unsafe {
                (api.set_text)(raw, encoded.as_ptr()) == 0 || (api.set_matrix)(raw, &matrix) == 0
            } {
                return Err(PdfError::Pdf("PDFium could not prepare inserted text."));
            }
            lines.push(line.to_owned());
            candidates.push(candidate);
        }
        if lines.is_empty() {
            return Err(PdfError::Invalid("Enter text to insert."));
        }
        let objects = self.api.object_api().ok_or(UNAVAILABLE)?;
        let index = u32::try_from(unsafe { (objects.count)(loaded.raw) })
            .map_err(|_| PdfError::Pdf("PDFium could not count page objects."))?;
        api.exchange(&loaded, index, &[], &mut candidates, |inserted| {
            let text_page = self.text_page(&loaded)?;
            for (&object, expected) in inserted.iter().zip(&lines) {
                if api.object_text(&text_page, object)? != *expected {
                    return Err(PdfError::Invalid(
                        "Helvetica cannot encode the inserted text.",
                    ));
                }
                let bounds = self.object_bounds(object)?;
                if bounds.left < page_bounds.left
                    || bounds.right > page_bounds.right
                    || bounds.bottom < page_bounds.bottom
                    || bounds.top > page_bounds.top
                {
                    return Err(PdfError::Invalid(
                        "The inserted text extends beyond the visible page.",
                    ));
                }
            }
            Ok(())
        })?;
        drop(loaded);
        Ok(self.record_text_edit(page, index, lines, Vec::new(), Vec::new()))
    }

    /// Deletes the selected page object, preserving the original for undo.
    pub fn delete_page_object_text(
        &self,
        page: u32,
        index: u32,
        expected: &str,
    ) -> Result<PageTextEdit, PdfError> {
        let api = self.text_edit_api()?;
        let loaded = self.load_page(page)?;
        let original = self.text_object(loaded.raw, index)?;
        if self.object_text(api, &loaded, original)? != expected {
            return Err(PdfError::Invalid(
                "The selected text changed. Select it again.",
            ));
        }
        // Clipping text can change the visibility of subsequent page objects.
        if unsafe { (api.render_mode)(original) != FILL_TEXT || (api.count_marks)(original) != 0 } {
            return Err(UNSUPPORTED_STYLE);
        }
        let detached = api.exchange(&loaded, index, &[original], &mut Vec::new(), |_| Ok(()))?;
        drop(loaded);
        Ok(self.record_text_edit(page, index, Vec::new(), vec![expected.to_owned()], detached))
    }

    /// Restores the edit's detached object and retains the object it replaced.
    /// Call in command-history order.
    pub fn swap_page_text_edit(&self, edit: &mut PageTextEdit) -> Result<(), PdfError> {
        let api = self.text_edit_api()?;
        if !edit.source.ptr_eq(&Rc::downgrade(&self.source)) {
            return Err(PdfError::Invalid("This edit belongs to another PDF."));
        }
        let loaded = self.load_page(edit.page)?;
        let mut current = Vec::with_capacity(edit.current.len());
        if !edit.current.is_empty() {
            let text_page = self.text_page(&loaded)?;
            for (offset, expected) in edit.current.iter().enumerate() {
                let object = self.text_object(loaded.raw, edit.index + offset as u32)?;
                if api.object_text(&text_page, object)? != *expected {
                    return Err(PdfError::Invalid(
                        "The page text changed outside this edit.",
                    ));
                }
                current.push(object);
            }
        }
        let mut slot = edit.detached.borrow_mut();
        if slot.len() != edit.other.len() {
            return Err(PdfError::Invalid("The original text is unavailable."));
        }
        let detached = api.exchange(&loaded, edit.index, &current, &mut slot, |_| Ok(()))?;
        *slot = detached;
        std::mem::swap(&mut edit.current, &mut edit.other);
        drop(loaded);
        self.text_content_changed();
        Ok(())
    }

    fn record_text_edit(
        &self,
        page: u32,
        index: u32,
        current: Vec<String>,
        other: Vec<String>,
        detached: Vec<Handle>,
    ) -> PageTextEdit {
        self.text_content_changed();
        let detached = Rc::new(RefCell::new(detached));
        let mut registry = self.text_edits.borrow_mut();
        registry.0.retain(|weak| weak.strong_count() != 0);
        registry.0.push(Rc::downgrade(&detached));
        PageTextEdit {
            source: Rc::downgrade(&self.source),
            page,
            index,
            current,
            other,
            detached,
        }
    }

    fn text_content_changed(&self) {
        self.native_edited.set(true);
        self.release_raster_page();
    }

    fn text_object(&self, page: Raw, index: u32) -> Result<Raw, PdfError> {
        let objects = self.api.object_api().ok_or(UNAVAILABLE)?;
        let index = c_int::try_from(index)
            .map_err(|_| PdfError::Invalid("The selected text object is invalid."))?;
        let object = unsafe { (objects.get)(page, index) };
        if object.is_null() || unsafe { (objects.kind)(object) } != TEXT_OBJECT {
            return Err(PdfError::Invalid("Select a text object on this page."));
        }
        Ok(object)
    }

    fn object_text(
        &self,
        api: &TextEditBindings,
        page: &Handle,
        object: Raw,
    ) -> Result<String, PdfError> {
        let text_page = self.text_page(page)?;
        api.object_text(&text_page, object)
    }

    fn object_bounds(&self, object: Raw) -> Result<Rect, PdfError> {
        let objects = self.api.object_api().ok_or(UNAVAILABLE)?;
        let mut bounds = Rect::default();
        let ok = unsafe {
            (objects.bounds)(
                object,
                &mut bounds.left,
                &mut bounds.bottom,
                &mut bounds.right,
                &mut bounds.top,
            ) != 0
        };
        if !ok || !bounds.is_valid() {
            return Err(PdfError::Invalid("The text object has invalid bounds."));
        }
        Ok(bounds)
    }
}

impl Matrix {
    fn supports_replacement(&self) -> bool {
        [self.a, self.b, self.c, self.d, self.e, self.f]
            .into_iter()
            .all(f32::is_finite)
            && self.a > 0.0
            && self.d > 0.0
            && self.b == 0.0
            && self.c == 0.0
    }
}

impl TextEditBindings {
    fn object_text(&self, text_page: &Handle, object: Raw) -> Result<String, PdfError> {
        let size = unsafe { (self.get_text)(object, text_page.raw, ptr::null_mut(), 0) };
        let units = size as usize / size_of::<u16>();
        if units <= 1 || units > MAX_TEXT_UNITS + 1 || size % 2 != 0 {
            return Err(PdfError::Invalid(
                "The selected text is empty, invalid, or too long.",
            ));
        }
        let mut buffer = vec![0_u16; units];
        let copied = unsafe { (self.get_text)(object, text_page.raw, buffer.as_mut_ptr(), size) };
        if copied != size || buffer.pop() != Some(0) || buffer.contains(&0) {
            return Err(PdfError::Pdf("PDFium could not read the selected text."));
        }
        String::from_utf16(&buffer)
            .map_err(|_| PdfError::Invalid("The selected text has invalid Unicode encoding."))
    }

    fn verify_glyphs(&self, font: Raw, text: &str, size: f32) -> Result<(), PdfError> {
        if font.is_null()
            || text
                .chars()
                .filter(|&character| character != ' ')
                .any(|character| {
                    unsafe { (self.glyph_path)(font, u32::from(character), size) }.is_null()
                })
        {
            return Err(PdfError::Invalid(
                "The font does not have a visible glyph for this text.",
            ));
        }
        Ok(())
    }

    fn font_name(&self, font: Raw) -> Result<String, PdfError> {
        let len = unsafe { (self.font_name)(font, ptr::null_mut(), 0) };
        if !(2..=1024).contains(&len) {
            return Err(UNSUPPORTED_STYLE);
        }
        let mut name = vec![0; len];
        if unsafe { (self.font_name)(font, name.as_mut_ptr(), len) } != len || name.pop() != Some(0)
        {
            return Err(UNSUPPORTED_STYLE);
        }
        String::from_utf8(name).map_err(|_| UNSUPPORTED_STYLE)
    }

    fn exchange(
        &self,
        page: &Handle,
        index: u32,
        originals: &[Raw],
        replacements: &mut Vec<Handle>,
        verify: impl FnOnce(&[Raw]) -> Result<(), PdfError>,
    ) -> Result<Vec<Handle>, PdfError> {
        let mut inserted = Vec::with_capacity(replacements.len());
        let result = (|| {
            for (offset, replacement) in replacements.drain(..).enumerate() {
                let raw = ManuallyDrop::new(replacement).raw;
                // Insert before the originals to adopt their content stream.
                // PDFium takes ownership even if insertion fails.
                if unsafe { (self.insert)(page.raw, raw, index as usize + offset) } == 0 {
                    return Err(PdfError::Pdf("PDFium could not insert edited text."));
                }
                inserted.push(raw);
            }
            let mut detached = Vec::with_capacity(originals.len());
            for &original in originals {
                if unsafe { (self.remove)(page.raw, original) } == 0 {
                    return Err(PdfError::Pdf("PDFium could not remove the original text."));
                }
                detached.push(Handle {
                    raw: original,
                    close: self.destroy,
                });
            }
            // Discarding the loaded page rolls back changes before generation.
            verify(&inserted)?;
            if unsafe { (self.generate)(page.raw) } == 0 {
                return Err(PdfError::Pdf(
                    "PDFium could not regenerate the edited page.",
                ));
            }
            Ok(detached)
        })();
        if result.is_err() {
            // Keep any transferred history objects available for another attempt.
            for raw in inserted {
                if unsafe { (self.remove)(page.raw, raw) } != 0 {
                    replacements.push(Handle {
                        raw,
                        close: self.destroy,
                    });
                }
            }
        }
        result
    }
}

fn encode_replacement(text: &str) -> Result<Vec<u16>, PdfError> {
    if text.is_empty() || text.len() > MAX_TEXT_UNITS * 2 || text.chars().count() > MAX_TEXT_UNITS {
        return Err(PdfError::Invalid(
            "Enter a nonempty replacement of up to 4096 characters.",
        ));
    }
    if !text
        .chars()
        .all(|character| matches!(character, ' '..='~' | '\u{00a1}'..='\u{00ff}'))
    {
        return Err(PdfError::Invalid(
            "Use a single line of Latin text without control characters.",
        ));
    }
    Ok(text.encode_utf16().chain([0]).collect())
}

fn standard_latin_font(name: &str) -> bool {
    matches!(
        name,
        "Courier"
            | "Courier-Bold"
            | "Courier-Oblique"
            | "Courier-BoldOblique"
            | "Helvetica"
            | "Helvetica-Bold"
            | "Helvetica-Oblique"
            | "Helvetica-BoldOblique"
            | "Times-Roman"
            | "Times-Bold"
            | "Times-Italic"
            | "Times-BoldItalic"
    )
}
