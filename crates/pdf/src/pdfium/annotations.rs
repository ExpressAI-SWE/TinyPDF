use std::{fmt::Write as _, ptr};

use super::{
    Annotation, AnnotationInfo, AnnotationKind, Document, Handle, PERMISSION_ANNOTATE, PdfError,
    Point, QuadPoints, Raw, Rect, c_int, c_uint, c_ulong, valid_point, wide, wide_string,
};

const ANNOTATION_PRINT: c_int = 1 << 2;
const MAX_ANNOTATION_POINTS: usize = 65_536;

impl AnnotationKind {
    pub(super) const ALL: [Self; 10] = [
        Self::Highlight,
        Self::Underline,
        Self::Strikeout,
        Self::Ink,
        Self::Note,
        Self::Comment,
        Self::Line,
        Self::Arrow,
        Self::Rectangle,
        Self::Circle,
    ];

    fn subtype(self) -> c_int {
        match self {
            Self::Note | Self::Comment => 1, // Text
            Self::Rectangle => 5,
            Self::Circle => 6,
            Self::Highlight => 9,
            Self::Underline => 10,
            Self::Strikeout => 12,
            // PDFium cannot create Line annotations. Ink stores the same paths as editable vectors.
            Self::Ink | Self::Line | Self::Arrow => 15,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Highlight => "highlight",
            Self::Underline => "underline",
            Self::Strikeout => "strikeout",
            Self::Ink => "ink",
            Self::Note => "note",
            Self::Comment => "comment",
            Self::Line => "line",
            Self::Arrow => "arrow",
            Self::Rectangle => "rectangle",
            Self::Circle => "circle",
        }
    }
}

const ANNOTATION_TOOL_KEY: &std::ffi::CStr = c"TinyPDFTool";

impl Document<'_> {
    fn check_annotation_permissions(&self) -> Result<(), PdfError> {
        if self.permissions & PERMISSION_ANNOTATE == 0 {
            return Err(PdfError::Pdf(
                "Editing annotations is restricted by this PDF.",
            ));
        }
        Ok(())
    }

    fn annotation_value(&self, annotation: Raw, key: &std::ffi::CStr) -> String {
        wide_string(|buffer, length| unsafe {
            (self.api.get_annotation_string)(annotation, key.as_ptr(), buffer, length)
        })
    }

    fn annotation_handle(&self, page: &Handle, index: c_int) -> Result<Handle, PdfError> {
        let handle = unsafe { (self.api.get_annotation)(page.raw, index) };
        Handle::new(
            handle,
            self.api.close_annotation,
            "This annotation is no longer available.",
        )
    }

    fn set_annotation_value(&self, annotation: Raw, key: &std::ffi::CStr, input: &str) -> bool {
        let value = wide(input);
        unsafe { (self.api.set_annotation_string)(annotation, key.as_ptr(), value.as_ptr()) != 0 }
    }

    pub fn annotations(&self, page: u32) -> Result<Vec<AnnotationInfo>, PdfError> {
        let page = self.load_page(page)?;
        let count = unsafe { (self.api.count_annotations)(page.raw) };
        Ok((0..count)
            .filter_map(|index| {
                let handle = self.annotation_handle(&page, index).ok()?;
                let raw = handle.raw;
                let tool = self.annotation_value(raw, ANNOTATION_TOOL_KEY);
                let mut fields = tool.split_ascii_whitespace();
                let name = fields.next()?;
                let kind = AnnotationKind::ALL
                    .into_iter()
                    .find(|kind| kind.key() == name)?;
                if kind.subtype() != unsafe { (self.api.annotation_subtype)(raw) } {
                    return None;
                }
                let mut color = [0u8; 4];
                for value in &mut color {
                    *value = fields.next()?.parse().ok()?;
                }
                let thickness = fields.next()?.parse::<f32>().ok()?;
                if !valid_thickness(thickness) {
                    return None;
                }
                let mut bounds = Rect::default();
                if unsafe { (self.api.get_annotation_rect)(raw, &mut bounds) } == 0
                    || !bounds.is_valid()
                {
                    return None;
                }
                let mut rects = Vec::new();
                let mut points = Vec::new();
                match kind.subtype() {
                    9 | 10 | 12 => {
                        let count =
                            unsafe { (self.api.count_quads)(raw) }.min(MAX_ANNOTATION_POINTS);
                        rects.extend((0..count).filter_map(|quad_index| {
                            let mut quad = QuadPoints::default();
                            if unsafe { (self.api.get_quad)(raw, quad_index, &mut quad) } == 0 {
                                return None;
                            }
                            Rect::from_points(&quad.points).filter(|rect| rect.is_valid())
                        }));
                        if rects.is_empty() {
                            return None;
                        }
                    }
                    15 => {
                        let length = unsafe { (self.api.get_stroke)(raw, 0, ptr::null_mut(), 0) };
                        if !(1..=MAX_ANNOTATION_POINTS as c_ulong).contains(&length) {
                            return None;
                        }
                        points.resize(length as usize, Point::default());
                        if unsafe { (self.api.get_stroke)(raw, 0, points.as_mut_ptr(), length) }
                            != length
                            || !points.iter().copied().all(valid_point)
                        {
                            return None;
                        }
                    }
                    _ => rects.push(bounds),
                }
                let text = self.annotation_value(raw, c"Contents");
                Some(AnnotationInfo {
                    index,
                    bounds,
                    annotation: Annotation {
                        kind,
                        color,
                        thickness,
                        rects,
                        points,
                        text,
                    },
                })
            })
            .collect())
    }

    pub fn add_annotation(&self, page: u32, annotation: &Annotation) -> Result<i32, PdfError> {
        self.check_annotation_permissions()?;
        self.release_raster_page();
        let page = self.load_page(page)?;
        self.add_annotation_on(&page, annotation)
    }

    fn add_annotation_on(&self, page: &Handle, annotation: &Annotation) -> Result<i32, PdfError> {
        let draft = AnnotationDraft::make(annotation)?;
        let index = unsafe { (self.api.count_annotations)(page.raw) };
        let raw = unsafe { (self.api.create_annotation)(page.raw, annotation.kind.subtype()) };
        let handle = Handle::new(
            raw,
            self.api.close_annotation,
            "PDFium could not create the annotation.",
        )?;
        let success = self.configure_annotation(handle.raw, annotation, &draft);
        drop(handle);
        if !success {
            unsafe { (self.api.remove_annotation)(page.raw, index) };
            return Err(PdfError::Pdf("PDFium could not write the annotation."));
        }
        self.native_edited.set(true);
        Ok(index)
    }

    pub fn replace_annotation(
        &self,
        page: u32,
        index: i32,
        annotation: &Annotation,
    ) -> Result<i32, PdfError> {
        self.check_annotation_permissions()?;
        self.release_raster_page();
        let page = self.load_page(page)?;
        let old = self.annotation_handle(&page, index)?;
        self.check_owned_annotation(&old)?;
        let appended = self.add_annotation_on(&page, annotation)?;
        if unsafe { (self.api.remove_annotation)(page.raw, index) } == 0 {
            unsafe { (self.api.remove_annotation)(page.raw, appended) };
            return Err(PdfError::Pdf("PDFium could not replace the annotation."));
        }
        Ok(appended - 1)
    }

    pub fn remove_annotation(&self, page: u32, index: i32) -> Result<(), PdfError> {
        self.check_annotation_permissions()?;
        self.release_raster_page();
        let page = self.load_page(page)?;
        let annotation = self.annotation_handle(&page, index)?;
        self.check_owned_annotation(&annotation)?;
        drop(annotation);
        if unsafe { (self.api.remove_annotation)(page.raw, index) } == 0 {
            return Err(PdfError::Pdf("PDFium could not remove the annotation."));
        }
        self.native_edited.set(true);
        Ok(())
    }

    fn check_owned_annotation(&self, annotation: &Handle) -> Result<(), PdfError> {
        if self
            .annotation_value(annotation.raw, ANNOTATION_TOOL_KEY)
            .is_empty()
        {
            return Err(PdfError::Pdf("Only TinyPDF annotations can be edited."));
        }
        Ok(())
    }

    fn configure_annotation(
        &self,
        raw: Raw,
        annotation: &Annotation,
        draft: &AnnotationDraft,
    ) -> bool {
        let [red, green, blue, opacity] = annotation.color.map(c_uint::from);
        let tool = format!(
            "{} {red} {green} {blue} {opacity} {}",
            annotation.kind.key(),
            annotation.thickness
        );
        if !unsafe {
            (self.api.set_annotation_rect)(raw, &draft.bounds) != 0
                && (self.api.set_annotation_flags)(raw, ANNOTATION_PRINT) != 0
                && (self.api.set_annotation_border)(raw, 0.0, 0.0, annotation.thickness) != 0
                && (self.api.set_annotation_color)(raw, 0, red, green, blue, opacity) != 0
        } || !self.set_annotation_value(raw, ANNOTATION_TOOL_KEY, &tool)
            || (!annotation.text.is_empty()
                && !self.set_annotation_value(raw, c"Contents", &annotation.text))
        {
            return false;
        }
        if annotation.kind.subtype() == 15 {
            // The first stroke holds the user-editable points. Arrow wings, if any, are a second path.
            if unsafe {
                (self.api.add_stroke)(raw, annotation.points.as_ptr(), annotation.points.len())
            } < 0
            {
                return false;
            }
            if let Some(wing) = draft.arrow
                && unsafe { (self.api.add_stroke)(raw, wing.as_ptr(), wing.len()) } < 0
            {
                return false;
            }
        }
        if annotation.kind.subtype() == 1 && !self.set_annotation_value(raw, c"T", "TinyPDF") {
            return false;
        }
        if matches!(
            annotation.kind,
            AnnotationKind::Highlight | AnnotationKind::Underline | AnnotationKind::Strikeout
        ) {
            for &rect in &annotation.rects {
                let quad = QuadPoints {
                    points: [
                        Point {
                            x: rect.left,
                            y: rect.top,
                        },
                        Point {
                            x: rect.right,
                            y: rect.top,
                        },
                        Point {
                            x: rect.left,
                            y: rect.bottom,
                        },
                        Point {
                            x: rect.right,
                            y: rect.bottom,
                        },
                    ],
                };
                if unsafe { (self.api.append_quad)(raw, &quad) } == 0 {
                    return false;
                }
            }
            // PDFium generates appearance streams for text markup from the standard quad points.
            return true;
        }
        let appearance = wide(&draft.appearance);
        unsafe { (self.api.set_appearance)(raw, 0, appearance.as_ptr()) != 0 }
    }
}

fn valid_thickness(value: f32) -> bool {
    value.is_finite() && (0.0..=144.0).contains(&value)
}

struct AnnotationDraft {
    bounds: Rect,
    arrow: Option<[Point; 3]>,
    appearance: String,
}

impl AnnotationDraft {
    fn make(annotation: &Annotation) -> Result<Self, PdfError> {
        use AnnotationKind::*;
        let invalid = PdfError::Invalid("The annotation has invalid or oversized geometry.");
        if !valid_thickness(annotation.thickness)
            || annotation.rects.len() > MAX_ANNOTATION_POINTS
            || annotation.points.len() > MAX_ANNOTATION_POINTS
            || annotation.text.len() > 65_536
            || annotation.text.contains('\0')
            || !annotation.rects.iter().copied().all(Rect::is_valid)
            || !annotation.points.iter().copied().all(valid_point)
        {
            return Err(invalid);
        }
        let mut arrow = None;
        let bounds = match annotation.kind {
            Highlight | Underline | Strikeout => {
                annotation.rects.iter().copied().reduce(Rect::union)
            }
            Ink | Line | Arrow => {
                if annotation.kind != Ink && annotation.points.len() != 2 {
                    return Err(invalid);
                }
                let mut bounds = Rect::from_points(&annotation.points).ok_or(invalid)?;
                if annotation.kind == Arrow {
                    let start = annotation.points[0];
                    let end = annotation.points[1];
                    let dx = end.x - start.x;
                    let dy = end.y - start.y;
                    let length = dx.hypot(dy);
                    if length > 0.0 {
                        let size = (annotation.thickness * 4.0).max(8.0).min(length * 0.75);
                        let along = Point {
                            x: dx / length * size,
                            y: dy / length * size,
                        };
                        let back = Point {
                            x: end.x - along.x,
                            y: end.y - along.y,
                        };
                        let wing = [
                            Point {
                                x: back.x - 0.5 * along.y,
                                y: back.y + 0.5 * along.x,
                            },
                            end,
                            Point {
                                x: back.x + 0.5 * along.y,
                                y: back.y - 0.5 * along.x,
                            },
                        ];
                        bounds = bounds.union(Rect::from_points(&wing).unwrap());
                        arrow = Some(wing);
                    }
                }
                let padding = annotation.thickness * 0.5 + 1.0;
                Some(Rect {
                    left: bounds.left - padding,
                    top: bounds.top + padding,
                    right: bounds.right + padding,
                    bottom: bounds.bottom - padding,
                })
            }
            Note | Comment | Rectangle | Circle => annotation
                .rects
                .first()
                .copied()
                .or_else(|| Rect::from_points(&annotation.points)),
        };
        let bounds = bounds
            .filter(|rect| rect.is_valid())
            .ok_or(PdfError::Invalid(
                "The annotation needs an area or a stroke on the page.",
            ))?;
        let appearance = match annotation.kind {
            Highlight | Underline | Strikeout => String::new(),
            kind => vector_appearance(kind, annotation, bounds, arrow.as_ref()),
        };
        Ok(Self {
            bounds,
            arrow,
            appearance,
        })
    }
}

fn vector_appearance(
    kind: AnnotationKind,
    annotation: &Annotation,
    bounds: Rect,
    arrow: Option<&[Point; 3]>,
) -> String {
    use AnnotationKind::*;
    let [r, g, b, opacity] = annotation.color;
    let [r, g, b] = [r, g, b].map(|component| f32::from(component) / 255.0);
    let mut output = String::from("q\n");
    if opacity < 255 {
        output.push_str("/GS gs\n");
    }
    let width = annotation.thickness.max(0.1);
    let _ = writeln!(
        output,
        "{r:.6} {g:.6} {b:.6} RG {r:.6} {g:.6} {b:.6} rg {width:.4} w 1 J 1 j"
    );
    match kind {
        Ink | Line | Arrow => {
            stroke(&mut output, &annotation.points);
            if let Some(wing) = arrow {
                stroke(&mut output, wing);
            }
        }
        Rectangle | Circle => {
            let padding = (width * 0.5)
                .min((bounds.right - bounds.left).min(bounds.top - bounds.bottom) * 0.2);
            let (left, right) = (bounds.left + padding, bounds.right - padding);
            let (bottom, top) = (bounds.bottom + padding, bounds.top - padding);
            if kind == Rectangle {
                let _ = writeln!(
                    output,
                    "{left:.4} {bottom:.4} {:.4} {:.4} re S",
                    right - left,
                    top - bottom
                );
            } else {
                // Four cubic Bezier arcs approximate the ellipse inside the annotation's bounds.
                let (x, y) = ((left + right) * 0.5, (bottom + top) * 0.5);
                let dx = (right - x) * 0.552_284_8;
                let dy = (top - y) * 0.552_284_8;
                let _ = writeln!(
                    output,
                    "{right:.4} {y:.4} m {right:.4} {:.4} {:.4} {top:.4} {x:.4} {top:.4} c\n\
                    {:.4} {top:.4} {left:.4} {:.4} {left:.4} {y:.4} c\n\
                    {left:.4} {:.4} {:.4} {bottom:.4} {x:.4} {bottom:.4} c\n\
                    {:.4} {bottom:.4} {right:.4} {:.4} {right:.4} {y:.4} c h S",
                    y + dy,
                    x + dx,
                    x - dx,
                    y + dy,
                    y - dy,
                    x - dx,
                    x + dx,
                    y - dy
                );
            }
        }
        Note | Comment => {
            let Rect {
                left,
                right,
                bottom,
                top,
            } = bounds;
            let width = right - left;
            let height = top - bottom;
            let _ = writeln!(output, "{left:.4} {bottom:.4} {width:.4} {height:.4} re f");
            output.push_str("0.12 0.15 0.19 RG 1 w\n");
            for row in [0.35, 0.55, 0.75] {
                let y = bottom + row * height;
                let _ = writeln!(
                    output,
                    "{:.4} {y:.4} m {:.4} {y:.4} l S",
                    left + width * 0.21,
                    right - width * 0.21
                );
            }
        }
        _ => unreachable!(),
    }
    output.push_str("Q\n");
    output
}

fn stroke(output: &mut String, points: &[Point]) {
    let first = points[0];
    let _ = writeln!(output, "{:.4} {:.4} m", first.x, first.y);
    if points.len() == 1 {
        let _ = writeln!(output, "{:.4} {:.4} l", first.x + 0.001, first.y);
    } else {
        for point in &points[1..] {
            let _ = writeln!(output, "{:.4} {:.4} l", point.x, point.y);
        }
    }
    output.push_str("S\n");
}
