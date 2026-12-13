use tinypdf_pdf::PageCoordinates;

use crate::{EditorError, Point};

#[derive(Clone, Copy, Debug)]
pub struct Viewport {
    coordinates: PageCoordinates,
    origin: Point,
    size: Point,
}

impl Viewport {
    pub(crate) fn new(
        coordinates: PageCoordinates,
        origin: Point,
        size: Point,
    ) -> Result<Self, EditorError> {
        if ![origin.x, origin.y, size.x, size.y]
            .into_iter()
            .all(f32::is_finite)
            || size.x <= 0.0
            || size.y <= 0.0
        {
            return Err(EditorError::InvalidViewport);
        }
        Ok(Self {
            coordinates,
            origin,
            size,
        })
    }

    pub fn screen_to_pdf(self, screen: Point) -> Result<Point, EditorError> {
        finite(self.coordinates.to_pdf(Point {
            x: (screen.x - self.origin.x) / self.size.x,
            y: (screen.y - self.origin.y) / self.size.y,
        }))
    }

    pub fn pdf_to_screen(self, pdf: Point) -> Result<Point, EditorError> {
        let normalized = self.coordinates.from_pdf(pdf);
        finite(Point {
            x: self.origin.x + normalized.x * self.size.x,
            y: self.origin.y + normalized.y * self.size.y,
        })
    }
}

fn finite(point: Point) -> Result<Point, EditorError> {
    if point.x.is_finite() && point.y.is_finite() {
        Ok(point)
    } else {
        Err(EditorError::InvalidPoint)
    }
}
