use super::editing::Change;
use super::{Event, Gesture, OpenDocument, TabId};
use crate::pdf::{Annotation, AnnotationKind, Document, PdfError, Point, Rect, Selection};

impl OpenDocument<'_> {
    pub(super) fn gesture(
        &mut self,
        id: TabId,
        page: usize,
        rotation: u8,
        gesture: Gesture,
    ) -> Result<(), PdfError> {
        let coordinates = self.document.page_coordinates(page as u32, rotation)?;
        (self.deliver)(Event::Coordinates(id, page, rotation, coordinates));
        let mut points: Vec<_> = gesture
            .points
            .into_iter()
            .map(|point| coordinates.to_pdf(point))
            .collect();
        let Some(&first) = points.first() else {
            return Ok(());
        };
        let last = *points.last().unwrap_or(&first);
        let kind = match gesture.tool.as_str() {
            "select" | "highlight" | "underline" | "strikeout" => {
                if gesture.tool == "select"
                    && (last.x - first.x).hypot(last.y - first.y) < 2.
                    && let Some(note) = self
                        .document
                        .annotations(page as u32)?
                        .into_iter()
                        .rev()
                        .find(|item| {
                            matches!(
                                item.annotation.kind,
                                AnnotationKind::Note | AnnotationKind::Comment
                            ) && (item.bounds.left..=item.bounds.right).contains(&first.x)
                                && (item.bounds.bottom..=item.bounds.top).contains(&first.y)
                        })
                {
                    (self.deliver)(Event::AnnotationText(id, note.annotation.text));
                    return Ok(());
                }
                let selection = if first == last {
                    Selection::default()
                } else {
                    self.document.select(page as u32, first, last)?
                };
                if gesture.tool == "select" || selection.rects.is_empty() {
                    self.selection = selection.text;
                    (self.deliver)(Event::Selected(id, page, selection.rects));
                    return Ok(());
                }
                let kind = match gesture.tool.as_str() {
                    "highlight" => AnnotationKind::Highlight,
                    "underline" => AnnotationKind::Underline,
                    _ => AnnotationKind::Strikeout,
                };
                self.record(
                    id,
                    page,
                    None,
                    Some(Annotation {
                        kind,
                        rects: selection.rects,
                        points: Vec::new(),
                        color: gesture.color,
                        thickness: gesture.thickness,
                        text: String::new(),
                    }),
                )?;
                self.selection.clear();
                (self.deliver)(Event::Selected(id, page, Vec::new()));
                return Ok(());
            }
            "move" | "delete" | "eraser" => {
                let candidates = self.document.annotations(page as u32)?;
                let target = candidates.into_iter().rev().find(|item| {
                    let tolerance = gesture.thickness.max(5.);
                    let rect = item.bounds;
                    (rect.left - tolerance..=rect.right + tolerance).contains(&first.x)
                        && (rect.bottom - tolerance..=rect.top + tolerance).contains(&first.y)
                });
                let Some(target) = target else {
                    return Err(PdfError::Invalid(
                        "No editable TinyPDF annotation at this position.",
                    ));
                };
                let before = target.annotation;
                let after = (gesture.tool == "move").then(|| {
                    let mut moved = before.clone();
                    let dx = last.x - first.x;
                    let dy = last.y - first.y;
                    for point in &mut moved.points {
                        point.x += dx;
                        point.y += dy;
                    }
                    for rect in &mut moved.rects {
                        rect.left += dx;
                        rect.right += dx;
                        rect.top += dy;
                        rect.bottom += dy;
                    }
                    moved
                });
                if after.as_ref() != Some(&before) {
                    self.record(id, page, Some(before), after)?;
                }
                return Ok(());
            }
            "ink" => AnnotationKind::Ink,
            "note" => AnnotationKind::Note,
            "text" => AnnotationKind::Comment,
            "line" => AnnotationKind::Line,
            "arrow" => AnnotationKind::Arrow,
            "rectangle" => AnnotationKind::Rectangle,
            "ellipse" => AnnotationKind::Circle,
            _ => return Ok(()),
        };
        let mut rects = Vec::new();
        match kind {
            AnnotationKind::Rectangle | AnnotationKind::Circle => {
                if (last.x - first.x).abs() < 1. || (last.y - first.y).abs() < 1. {
                    return Ok(());
                }
                rects.push(Rect {
                    left: first.x.min(last.x),
                    right: first.x.max(last.x),
                    bottom: first.y.min(last.y),
                    top: first.y.max(last.y),
                });
                points.clear();
            }
            AnnotationKind::Note | AnnotationKind::Comment => {
                let (width, height) = if kind == AnnotationKind::Comment {
                    (160., 54.)
                } else {
                    (18., 18.)
                };
                rects.push(Rect {
                    left: first.x,
                    top: first.y,
                    right: first.x + width,
                    bottom: first.y - height,
                });
                points.clear();
            }
            AnnotationKind::Ink => {
                if first == last && points.len() <= 2 {
                    points = vec![
                        first,
                        Point {
                            x: first.x + 0.2,
                            y: first.y + 0.2,
                        },
                    ];
                }
            }
            _ => {
                if first == last {
                    return Ok(());
                }
                points = vec![first, last];
            }
        }
        self.record(
            id,
            page,
            None,
            Some(Annotation {
                kind,
                color: gesture.color,
                thickness: gesture.thickness,
                rects,
                points,
                text: gesture.text,
            }),
        )
    }

    pub(super) fn change_annotation(
        document: &Document<'_>,
        page: usize,
        before: Option<&Annotation>,
        after: Option<&Annotation>,
    ) -> Result<(), PdfError> {
        if let Some(before) = before {
            let Some(item) = document
                .annotations(page as u32)?
                .into_iter()
                .rev()
                .find(|item| &item.annotation == before)
            else {
                return Err(PdfError::Invalid("This annotation could not be found."));
            };
            if let Some(after) = after {
                document.replace_annotation(page as u32, item.index, after)?;
            } else {
                document.remove_annotation(page as u32, item.index)?;
            }
        } else if let Some(after) = after {
            document.add_annotation(page as u32, after)?;
        }
        Ok(())
    }

    fn record(
        &mut self,
        id: TabId,
        page: usize,
        before: Option<Annotation>,
        after: Option<Annotation>,
    ) -> Result<(), PdfError> {
        Self::change_annotation(&self.document, page, before.as_ref(), after.as_ref())?;
        self.record_edit(id, page, Change::Annotation { before, after });
        Ok(())
    }
}
