use super::{Document, Handle, PERMISSION_MODIFY, PdfError, Raw, c_int, c_ulong};
use std::{collections::HashSet, path::Path};

const PERMISSION_ASSEMBLE: c_ulong = 1 << 10;

pub(super) struct RotationBindings {
    get: unsafe extern "system" fn(Raw) -> c_int,
    set: unsafe extern "system" fn(Raw, c_int),
}

impl RotationBindings {
    fn load(library: &libloading::Library) -> Option<Self> {
        unsafe {
            Some(Self {
                get: *library.get(b"FPDFPage_GetRotation\0").ok()?,
                set: *library.get(b"FPDFPage_SetRotation\0").ok()?,
            })
        }
    }

    fn get(&self, page: Raw) -> Result<u8, PdfError> {
        let rotation = unsafe { (self.get)(page) };
        if (0..=3).contains(&rotation) {
            Ok(rotation as u8)
        } else {
            Err(PdfError::Pdf("PDFium could not read the page rotation."))
        }
    }
}

pub(super) struct ExtractionBindings {
    create: unsafe extern "system" fn() -> Raw,
    import: unsafe extern "system" fn(Raw, Raw, *const c_int, c_ulong, c_int) -> c_int,
    security_revision: unsafe extern "system" fn(Raw) -> c_int,
}

impl ExtractionBindings {
    fn load(library: &libloading::Library) -> Option<Self> {
        unsafe {
            Some(Self {
                create: *library.get(b"FPDF_CreateNewDocument\0").ok()?,
                import: *library.get(b"FPDF_ImportPagesByIndex\0").ok()?,
                security_revision: *library.get(b"FPDF_GetSecurityHandlerRevision\0").ok()?,
            })
        }
    }
}

impl Document<'_> {
    fn rotation_api(&self) -> Result<&RotationBindings, PdfError> {
        self.api
            .page_rotation
            .get_or_init(|| RotationBindings::load(&self.api._library))
            .as_ref()
            .ok_or(PdfError::Pdf(
                "This PDFium library does not support page rotation.",
            ))
    }

    /// Returns the rotation stored in the PDF in clockwise quarter turns.
    pub fn page_rotation(&self, page: u32) -> Result<u8, PdfError> {
        self.rotation_api()?.get(self.load_page(page)?.raw)
    }

    /// Sets the intrinsic PDF page rotation and returns its previous value.
    pub fn set_page_rotation(&self, page: u32, rotation: u8) -> Result<u8, PdfError> {
        if self.permissions & (PERMISSION_MODIFY | PERMISSION_ASSEMBLE) == 0 {
            return Err(PdfError::Pdf(
                "This document does not permit page rotation.",
            ));
        }
        if rotation > 3 {
            return Err(PdfError::Invalid(
                "Page rotation must be 0 to 3 quarter turns.",
            ));
        }
        let api = self.rotation_api()?;
        let page = self.load_page(page)?;
        let previous = api.get(page.raw)?;
        if previous != rotation {
            unsafe { (api.set)(page.raw, c_int::from(rotation)) };
            self.native_edited.set(true);
            self.release_raster_page();
            if api.get(page.raw)? != rotation {
                return Err(PdfError::Pdf("PDFium could not rotate the page."));
            }
        }
        Ok(previous)
    }

    /// Writes selected pages in the requested order to a new PDF.
    ///
    /// The output contains page contents and geometry. Document-level
    /// metadata, outlines, named destinations and signatures are not copied.
    /// Links to other pages and tagged structure may be lost. Encrypted
    /// documents and documents containing interactive forms are rejected.
    pub fn extract_pages(&self, pages: &[u32], path: &Path) -> Result<(), PdfError> {
        if !self.allows_copy() {
            return Err(PdfError::Pdf(
                "This document does not permit page extraction.",
            ));
        }
        if pages.is_empty() || pages.len() > self.page_count() as usize {
            return Err(PdfError::Invalid(
                "Select one or more distinct pages to extract.",
            ));
        }
        let mut seen = HashSet::with_capacity(pages.len());
        let indices = pages
            .iter()
            .map(|&page| {
                if !seen.insert(page) {
                    return Err(PdfError::Invalid("A selected page appears more than once."));
                }
                self.page_index(page)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let api = self
            .api
            .page_extraction
            .get_or_init(|| ExtractionBindings::load(&self.api._library))
            .as_ref()
            .ok_or(PdfError::Pdf(
                "This PDFium library does not support page extraction.",
            ))?;
        self.verify_source()?;
        let source = self.native.borrow();
        if unsafe { (api.security_revision)(source.handle.raw) } >= 0 {
            return Err(PdfError::Pdf(
                "Page extraction cannot preserve this document's encryption.",
            ));
        }
        if unsafe { (self.api.form_type)(source.handle.raw) } != 0 {
            return Err(PdfError::Pdf(
                "Page extraction cannot preserve this document's interactive forms.",
            ));
        }
        let output = Handle::new(
            unsafe { (api.create)() },
            self.api.close_document,
            "PDFium could not create an output document.",
        )?;
        // The index count is bounded by Document's supported page count.
        let imported = unsafe {
            (api.import)(
                output.raw,
                source.handle.raw,
                indices.as_ptr(),
                indices.len() as c_ulong,
                0,
            )
        };
        drop(source);
        if imported == 0 || unsafe { (self.api.page_count)(output.raw) } as usize != indices.len() {
            return Err(PdfError::Pdf(
                "PDFium could not extract all requested pages.",
            ));
        }
        self.save(path, false, Some(output.raw), false).map(|_| ())
    }
}
