use super::{Document, PdfError, Raw, Rect};
use std::ffi::c_int;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageObjectKind {
    Unknown,
    Text,
    Path,
    Image,
    Shading,
    Form,
}

#[derive(Clone, Copy, Debug)]
pub struct PageObject {
    pub index: u32,
    pub kind: PageObjectKind,
    pub bounds: Option<Rect>,
}

pub(super) struct ObjectBindings {
    pub(super) count: unsafe extern "system" fn(Raw) -> c_int,
    pub(super) get: unsafe extern "system" fn(Raw, c_int) -> Raw,
    pub(super) kind: unsafe extern "system" fn(Raw) -> c_int,
    pub(super) bounds:
        unsafe extern "system" fn(Raw, *mut f32, *mut f32, *mut f32, *mut f32) -> c_int,
}

impl ObjectBindings {
    pub(super) fn load(library: &libloading::Library) -> Option<Self> {
        unsafe {
            Some(Self {
                count: *library.get(b"FPDFPage_CountObjects\0").ok()?,
                get: *library.get(b"FPDFPage_GetObject\0").ok()?,
                kind: *library.get(b"FPDFPageObj_GetType\0").ok()?,
                bounds: *library.get(b"FPDFPageObj_GetBounds\0").ok()?,
            })
        }
    }
}

impl Document<'_> {
    pub fn supports_page_objects(&self) -> bool {
        self.api.object_api().is_some()
    }

    /// Returns top-level page objects in paint order. Indices describe this
    /// snapshot and can change when the page content changes.
    pub fn page_objects(&self, page: u32) -> Result<Vec<PageObject>, PdfError> {
        let api = self.api.object_api().ok_or(PdfError::Pdf(
            "This PDFium library does not support page object inspection.",
        ))?;
        let page = self.load_page(page)?;
        let count = unsafe { (api.count)(page.raw) };
        if count < 0 {
            return Err(PdfError::Pdf("PDFium could not count page objects."));
        }
        let mut objects = Vec::new();
        objects
            .try_reserve_exact(count as usize)
            .map_err(|_| PdfError::Pdf("There are too many page objects."))?;
        for index in 0..count {
            let raw = unsafe { (api.get)(page.raw, index) };
            if raw.is_null() {
                return Err(PdfError::Pdf("PDFium could not load a page object."));
            }
            let kind = match unsafe { (api.kind)(raw) } {
                1 => PageObjectKind::Text,
                2 => PageObjectKind::Path,
                3 => PageObjectKind::Image,
                4 => PageObjectKind::Shading,
                5 => PageObjectKind::Form,
                _ => PageObjectKind::Unknown,
            };
            let mut bounds = Rect::default();
            let bounded = unsafe {
                (api.bounds)(
                    raw,
                    &mut bounds.left,
                    &mut bounds.bottom,
                    &mut bounds.right,
                    &mut bounds.top,
                )
            } != 0;
            objects.push(PageObject {
                index: index as u32,
                kind,
                bounds: (bounded && bounds.is_valid()).then_some(bounds),
            });
        }
        Ok(objects)
    }
}
