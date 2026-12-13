//! PDF document types and the safe entry points for opening and rasterizing documents.

mod pdfium;

pub use pdfium::{
    Document, PageObject, PageObjectKind, PageObjectText, PageTextEdit, Pdfium, RasterRequest,
    Rasterizer, Renderer,
};

use std::{fmt, io};

#[derive(Debug)]
pub enum PdfError {
    Library(String),
    Io(io::Error),
    Invalid(&'static str),
    Pdf(&'static str),
    PasswordRequired,
    Cancelled,
}

impl fmt::Display for PdfError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Library(message) => formatter.write_str(message),
            Self::Io(error) => error.fmt(formatter),
            Self::Invalid(message) | Self::Pdf(message) => formatter.write_str(message),
            Self::PasswordRequired => formatter.write_str("The PDF requires a valid password."),
            Self::Cancelled => formatter.write_str("The PDF operation was cancelled."),
        }
    }
}

impl std::error::Error for PdfError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for PdfError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Rect {
    fn is_valid(self) -> bool {
        let coordinates = [self.left, self.top, self.right, self.bottom];
        coordinates
            .iter()
            .all(|n| n.is_finite() && n.abs() <= 10_000_000.0)
            && self.left < self.right
            && self.bottom < self.top
    }

    fn from_points(points: &[Point]) -> Option<Self> {
        let first = points.first()?;
        let mut bounds = Self {
            left: first.x,
            right: first.x,
            bottom: first.y,
            top: first.y,
        };
        for point in &points[1..] {
            bounds.left = bounds.left.min(point.x);
            bounds.right = bounds.right.max(point.x);
            bounds.bottom = bounds.bottom.min(point.y);
            bounds.top = bounds.top.max(point.y);
        }
        Some(bounds)
    }

    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.max(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageCoordinates {
    origin: Point,
    horizontal: Point,
    vertical: Point,
}

impl PageCoordinates {
    pub fn to_pdf(self, position: Point) -> Point {
        Point {
            x: self.origin.x + self.horizontal.x * position.x + self.vertical.x * position.y,
            y: self.origin.y + self.horizontal.y * position.x + self.vertical.y * position.y,
        }
    }

    pub fn from_pdf(self, position: Point) -> Point {
        let x = position.x - self.origin.x;
        let y = position.y - self.origin.y;
        let determinant = self.horizontal.x * self.vertical.y - self.horizontal.y * self.vertical.x;
        Point {
            x: (x * self.vertical.y - y * self.vertical.x) / determinant,
            y: (y * self.horizontal.x - x * self.horizontal.y) / determinant,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RenderRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub full_width: u32,
    pub full_height: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Selection {
    pub text: String,
    pub rects: Vec<Rect>,
}

#[derive(Clone, Debug)]
pub struct OutlineEntry {
    pub title: String,
    pub depth: u8,
    pub page: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnnotationKind {
    Highlight,
    Underline,
    Strikeout,
    Ink,
    Note,
    Comment,
    Line,
    Arrow,
    Rectangle,
    Circle,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    pub kind: AnnotationKind,
    pub color: [u8; 4],
    pub thickness: f32,
    pub rects: Vec<Rect>,
    pub points: Vec<Point>,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct AnnotationInfo {
    pub index: i32,
    pub bounds: Rect,
    pub annotation: Annotation,
}
