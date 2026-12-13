use std::path::Path;
use tinypdf_pdf::Document;

use crate::{EditorError, EditorSession, Point, Viewport};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub inspect_page_objects: bool,
    pub save_new_copy: bool,
}

pub struct EditorDocument<'doc, 'engine> {
    document: &'doc Document<'engine>,
}

impl<'doc, 'engine> EditorDocument<'doc, 'engine> {
    pub fn new(document: &'doc Document<'engine>) -> Self {
        Self { document }
    }

    pub fn capabilities(&self) -> Capabilities {
        Capabilities {
            inspect_page_objects: self.document.supports_page_objects(),
            save_new_copy: true,
        }
    }

    pub fn page_count(&self) -> u32 {
        self.document.page_count()
    }

    /// Takes a page snapshot. Drop the session to discard its selection and
    /// history. A new snapshot is required after changes to the page content.
    pub fn begin(&self, page: u32) -> Result<EditorSession, EditorError> {
        if !self.capabilities().inspect_page_objects {
            return Err(EditorError::ObjectInspectionUnavailable);
        }
        EditorSession::new(page, self.document.page_objects(page)?)
    }

    /// The screen origin and size describe the full rotated page rectangle
    /// in the caller's screen coordinate system.
    pub fn viewport(
        &self,
        page: u32,
        rotation: u8,
        origin: Point,
        size: Point,
    ) -> Result<Viewport, EditorError> {
        Viewport::new(
            self.document.page_coordinates(page, rotation)?,
            origin,
            size,
        )
    }

    pub fn save_new_copy(&self, path: &Path) -> Result<(), EditorError> {
        Ok(self.document.save_new_copy(path)?)
    }
}
