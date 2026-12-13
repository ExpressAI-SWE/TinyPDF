use std::{error::Error, fmt};
use tinypdf_pdf::PdfError;

#[derive(Debug)]
pub enum EditorError {
    Pdf(PdfError),
    ObjectInspectionUnavailable,
    InvalidObject,
    InvalidViewport,
    InvalidPoint,
}

impl fmt::Display for EditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pdf(error) => error.fmt(f),
            Self::ObjectInspectionUnavailable => {
                f.write_str("PDFium object inspection is unavailable.")
            }
            Self::InvalidObject => f.write_str("Invalid object or object index for this page."),
            Self::InvalidViewport => {
                f.write_str("The viewport must have finite coordinates and positive dimensions.")
            }
            Self::InvalidPoint => {
                f.write_str("The point cannot be represented in the destination coordinates.")
            }
        }
    }
}

impl Error for EditorError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Pdf(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PdfError> for EditorError {
    fn from(error: PdfError) -> Self {
        Self::Pdf(error)
    }
}
