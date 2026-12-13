//! Optional object inspection and editing session foundation.

mod document;
mod error;
mod ffi;
mod geometry;
mod session;

pub use document::{Capabilities, EditorDocument};
pub use error::EditorError;
pub use geometry::Viewport;
pub use session::{EditCommand, EditorSession};
pub use tinypdf_pdf::{PageObject, PageObjectKind, Point, Rect};
