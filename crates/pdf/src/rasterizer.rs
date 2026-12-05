use std::{ffi::c_int, io, panic::AssertUnwindSafe};

use hayro::{
    RenderCache, RenderSettings,
    hayro_interpret::{InterpreterSettings, util::TransformExt},
    hayro_syntax::Pdf,
    kurbo::Affine,
    vello_cpu::{
        PixmapMut, RasterizerSettings, RenderContext, Resources, TargetInit,
        color::palette::css::WHITE,
    },
};
use serde::{Deserialize, Serialize};

use super::{
    Bindings, Document, FileStamp, MAX_BITMAP_BYTES, PageCoordinates, PdfError, Raw, RenderRegion,
    read_at,
};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Renderer {
    #[default]
    Pdfium,
    Hayro,
    PdfiumRender,
    Pdf2,
    PdfiumRs,
}

impl Renderer {
    pub fn id(self) -> &'static str {
        match self {
            Self::Pdfium => "pdfium",
            Self::Hayro => "hayro",
            Self::PdfiumRender => "pdfium-render",
            Self::Pdf2 => "pdf2",
            Self::PdfiumRs => "pdfium-rs",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pdfium => "PDFium",
            Self::Hayro => "Hayro",
            Self::PdfiumRender => "pdfium-render",
            Self::Pdf2 => "pdf2",
            Self::PdfiumRs => "PDFium-rs",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        [
            Self::Pdfium,
            Self::Hayro,
            Self::PdfiumRender,
            Self::Pdf2,
            Self::PdfiumRs,
        ]
        .into_iter()
        .find(|renderer| renderer.id() == id)
    }
}

impl RenderRegion {
    pub(super) fn stride(self, output_len: usize) -> Result<c_int, PdfError> {
        let Self {
            x,
            y,
            width,
            height,
            full_width,
            full_height,
        } = self;
        let stride = width
            .checked_mul(4)
            .and_then(|value| c_int::try_from(value).ok());
        let bytes = stride.and_then(|value| (value as usize).checked_mul(height as usize));
        if width == 0
            || height == 0
            || x.checked_add(width).is_none_or(|right| right > full_width)
            || y.checked_add(height)
                .is_none_or(|bottom| bottom > full_height)
            || full_width > c_int::MAX as u32
            || full_height > c_int::MAX as u32
            || bytes != Some(output_len)
            || output_len > MAX_BITMAP_BYTES
        {
            return Err(PdfError::Invalid(
                "Invalid PDF bitmap dimensions or buffer size.",
            ));
        }
        Ok(stride.unwrap())
    }
}

pub(super) enum NativeRasterizer<'a> {
    PdfiumRender(&'a dyn pdfium_render::prelude::PdfiumLibraryBindings),
    PdfiumRs(&'a firecrawl_pdfium::sys::Bindings),
}

impl NativeRasterizer<'_> {
    pub(super) unsafe fn render(
        &self,
        bitmap: Raw,
        page: Raw,
        region: RenderRegion,
        rotation: u8,
        flags: c_int,
    ) {
        let x = -(region.x as c_int);
        let y = -(region.y as c_int);
        let width = region.full_width as c_int;
        let height = region.full_height as c_int;
        let rotation = c_int::from(rotation % 4);
        unsafe {
            match self {
                Self::PdfiumRender(api) => api.FPDF_RenderPageBitmap(
                    bitmap.cast(),
                    page.cast(),
                    x,
                    y,
                    width,
                    height,
                    rotation,
                    flags,
                ),
                Self::PdfiumRs(api) => api.FPDF_RenderPageBitmap(
                    bitmap.cast(),
                    page.cast(),
                    x,
                    y,
                    width,
                    height,
                    rotation,
                    flags,
                ),
            }
        }
    }
}

fn native_bindings(
    api: &Bindings,
    renderer: Renderer,
) -> Result<Option<NativeRasterizer<'_>>, PdfError> {
    // The document worker owns PDFium initialization, native handles and teardown.
    // Resolve alternate bindings against its loaded image without initializing a second engine.
    let result = match renderer {
        Renderer::PdfiumRender => api
            .pdfium_render
            .get_or_init(|| {
                pdfium_render::prelude::Pdfium::bind_to_library(&api.path)
                    .map_err(|error| error.to_string())
            })
            .as_ref()
            .map(|bindings| NativeRasterizer::PdfiumRender(bindings.as_ref())),
        Renderer::PdfiumRs => api
            .pdfium_rs
            .get_or_init(|| {
                let library = Bindings::library(&api.path).map_err(|error| error.to_string())?;
                unsafe { firecrawl_pdfium::sys::Bindings::load_from_library(library) }
                    .map_err(|error| error.to_string())
            })
            .as_ref()
            .map(|bindings| NativeRasterizer::PdfiumRs(bindings.as_ref())),
        _ => return Ok(None),
    };
    result
        .map(Some)
        .map_err(|error| PdfError::Library(error.clone()))
}

#[derive(Clone, Copy)]
pub struct RasterRequest {
    pub page: u32,
    pub region: RenderRegion,
    pub rotation: u8,
    pub coordinates: bool,
    pub edited: bool,
}

enum Source {
    Hayro(Pdf),
    Pdf2(Box<pdf2::Document>),
}

struct Pdf2Page {
    canvas: pdf2_render::Canvas,
    rotation: u8,
}

struct Pdf2Cache {
    page: u32,
    size: (u32, u32),
    rotation: u8,
    result: Result<Pdf2Page, &'static str>,
}

/// The worker keeps one rasterizer for the active document and renderer selection.
#[derive(Default)]
pub struct Rasterizer {
    source: Option<Result<Source, String>>,
    pdf2_page: Option<Pdf2Cache>,
}

impl Rasterizer {
    pub fn render(
        &mut self,
        document: &Document<'_>,
        renderer: Renderer,
        request: RasterRequest,
        output: &mut [u8],
        cancel: impl Fn() -> bool,
    ) -> Result<Option<PageCoordinates>, PdfError> {
        let RasterRequest {
            page,
            region,
            rotation,
            coordinates,
            edited,
        } = request;
        if !matches!(renderer, Renderer::Hayro | Renderer::Pdf2) {
            return document.render_native_region(
                page,
                region,
                rotation,
                output,
                coordinates,
                cancel,
                native_bindings(document.api, renderer)?,
            );
        }
        region.stride(output.len())?;
        if cancel() {
            return Err(PdfError::Cancelled);
        }
        if edited || document.has_form_fields() {
            return Err(PdfError::Invalid(
                "This page needs the native PDFium renderer for forms or edits.",
            ));
        }
        let source = self
            .source
            .get_or_insert_with(|| {
                std::panic::catch_unwind(AssertUnwindSafe(|| open_source(document, renderer)))
                    .unwrap_or_else(|_| Err("The renderer could not open this PDF.".into()))
            })
            .as_ref()
            .map_err(|error| PdfError::Library(error.clone()))?;
        if cancel() {
            return Err(PdfError::Cancelled);
        }
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| match source {
            Source::Hayro(pdf) => render_hayro(pdf, request, output),
            Source::Pdf2(pdf) => {
                let size = (region.full_width, region.full_height);
                if self.pdf2_page.as_ref().is_none_or(|cached| {
                    cached.page != page || cached.size != size || cached.rotation != rotation
                }) {
                    self.pdf2_page = Some(Pdf2Cache {
                        page,
                        size,
                        rotation,
                        result: render_pdf2(pdf, request),
                    });
                }
                let raster = self
                    .pdf2_page
                    .as_ref()
                    .unwrap()
                    .result
                    .as_ref()
                    .map_err(|error| PdfError::Pdf(error))?;
                copy_pdf2_tile(raster, region, output);
                Ok(())
            }
        }));
        match result {
            Ok(result) => result?,
            Err(_) => {
                let reason = "The renderer stopped while drawing this page.";
                self.source = Some(Err(reason.into()));
                self.pdf2_page = None;
                return Err(PdfError::Pdf(reason));
            }
        }
        if cancel() {
            return Err(PdfError::Cancelled);
        }
        Ok(coordinates
            .then(|| document.page_coordinates(page, rotation).ok())
            .flatten())
    }
}

fn open_source(document: &Document<'_>, renderer: Renderer) -> Result<Source, String> {
    // The alternative parsers need owned bytes. Limit their footprint and use
    // the original open file handle so Save As and external renames stay safe.
    const MAX_SOURCE_BYTES: u64 = 128 * 1024 * 1024;
    let source = &document.source;
    let read = || -> Result<_, PdfError> {
        if source.stamp.length > MAX_SOURCE_BYTES {
            return Err(PdfError::Invalid(
                "This PDF exceeds the alternative renderer's 128 MiB input limit.",
            ));
        }
        let mut bytes = vec![0; source.stamp.length as usize];
        read_at(&source.file, &mut bytes, 0)?;
        if FileStamp::from_file(&source.file)? != source.stamp {
            return Err(
                io::Error::other("The original PDF could not be read consistently.").into(),
            );
        }
        Ok(bytes)
    };
    let bytes = read().map_err(|error| error.to_string())?;
    match renderer {
        Renderer::Hayro => Pdf::new(bytes)
            .map(Source::Hayro)
            .map_err(|error| format!("{error:?}")),
        Renderer::Pdf2 => pdf2::Document::open(bytes)
            .map(Box::new)
            .map(Source::Pdf2)
            .map_err(|error| error.to_string()),
        _ => unreachable!("Only Rust renderers use an owned PDF source"),
    }
}

fn render_hayro(pdf: &Pdf, request: RasterRequest, output: &mut [u8]) -> Result<(), PdfError> {
    let RasterRequest {
        page,
        region,
        rotation,
        ..
    } = request;
    let page = pdf
        .pages()
        .get(page as usize)
        .ok_or(PdfError::Invalid("Page not found in Hayro."))?;
    let (width, height) = page.render_dimensions();
    let (width, height) = (f64::from(width), f64::from(height));
    if !(width.is_finite() && height.is_finite() && width > 0. && height > 0.) {
        return Err(PdfError::Invalid("Invalid Hayro page dimensions."));
    }
    let (turned_width, turned_height) = if rotation % 2 == 0 {
        (width, height)
    } else {
        (height, width)
    };
    let turn = match rotation % 4 {
        1 => Affine::new([0., 1., -1., 0., height, 0.]),
        2 => Affine::new([-1., 0., 0., -1., width, height]),
        3 => Affine::new([0., -1., 1., 0., 0., width]),
        _ => Affine::IDENTITY,
    };
    let transform = Affine::translate((-f64::from(region.x), -f64::from(region.y)))
        * Affine::scale_non_uniform(
            f64::from(region.full_width) / turned_width,
            f64::from(region.full_height) / turned_height,
        )
        * turn
        * page.initial_transform(true).to_kurbo();
    let width =
        u16::try_from(region.width).map_err(|_| PdfError::Invalid("Hayro tile is too wide."))?;
    let height =
        u16::try_from(region.height).map_err(|_| PdfError::Invalid("Hayro tile is too tall."))?;
    let target = PixmapMut::new(width, height, output)
        .ok_or(PdfError::Invalid("Invalid Hayro pixel buffer."))?;
    let mut context = RenderContext::new(width, height);
    hayro::render_into(
        page,
        &RenderCache::new(),
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &mut context,
        transform,
    );
    context.flush();
    context.render_with(
        target,
        &mut Resources::default(),
        RasterizerSettings {
            target_init: TargetInit::Clear(WHITE),
            ..Default::default()
        },
    );
    Ok(())
}

fn render_pdf2(pdf: &pdf2::Document, request: RasterRequest) -> Result<Pdf2Page, &'static str> {
    const MAX_PIXELS: f64 = 4. * 1024. * 1024.;
    let mut page = pdf
        .page(request.page as usize)
        .map_err(|_| "Page not found in pdf2.")?;
    let bounds = page
        .crop_box
        .or(page.media_box)
        .ok_or("pdf2 could not determine the page bounds.")?;
    let (width, height) = (bounds.width(), bounds.height());
    let rotation = (page.rotate.rem_euclid(360) as u16 / 90) as u8;
    let rotation = (rotation + request.rotation % 4) % 4;
    // Apply the PDF and reader rotations together after rendering the crop box.
    page.rotate = 0;
    let (mut target_width, mut target_height) =
        (request.region.full_width, request.region.full_height);
    if rotation % 2 != 0 {
        std::mem::swap(&mut target_width, &mut target_height);
    }
    let unit = pdf.page_user_unit(&page).unwrap_or(1.);
    let scale = (f64::from(target_width) / width).max(f64::from(target_height) / height);
    let pixels = (width * scale).round().max(1.) * (height * scale).round().max(1.);
    let options_scale = scale / unit;
    if !(options_scale.is_finite()
        && options_scale > 0.
        && width > 0.
        && height > 0.
        && pixels <= MAX_PIXELS)
    {
        return Err("The page exceeds pdf2's raster budget.");
    }
    let result = pdf2_render::render_page(
        pdf,
        &page,
        &pdf2_render::RenderOptions {
            scale: options_scale,
            ..Default::default()
        },
    )
    .map_err(|_| "pdf2 could not draw the page.")?;
    if !result.report.unsupported.is_empty() {
        return Err("pdf2 reported unsupported page content.");
    }
    Ok(Pdf2Page {
        canvas: result.canvas,
        rotation,
    })
}

fn copy_pdf2_tile(raster: &Pdf2Page, region: RenderRegion, output: &mut [u8]) {
    let RenderRegion {
        x,
        y,
        width,
        full_width,
        full_height,
        ..
    } = region;
    let (source_width, source_height) = (
        u64::from(raster.canvas.width()),
        u64::from(raster.canvas.height()),
    );
    let pixels = raster.canvas.pixels();
    let row_bytes = width as usize * 4;
    if raster.rotation == 0
        && source_width == u64::from(full_width)
        && source_height == u64::from(full_height)
    {
        for (row, output_row) in output.chunks_exact_mut(row_bytes).enumerate() {
            let offset = ((y as usize + row) * full_width as usize + x as usize) * 4;
            output_row.copy_from_slice(&pixels[offset..offset + row_bytes]);
        }
        return;
    }
    for (row, output_row) in output.chunks_exact_mut(row_bytes).enumerate() {
        let screen_y = u64::from(y) + row as u64;
        for (column, pixel) in output_row.chunks_exact_mut(4).enumerate() {
            let screen_x = u64::from(x) + column as u64;
            let (x, y, w, h) = (
                screen_x,
                screen_y,
                u64::from(full_width),
                u64::from(full_height),
            );
            let (x, y) = match raster.rotation {
                1 => (y * source_width / h, (w - 1 - x) * source_height / w),
                2 => (
                    (w - 1 - x) * source_width / w,
                    (h - 1 - y) * source_height / h,
                ),
                3 => ((h - 1 - y) * source_width / h, x * source_height / w),
                _ => (x * source_width / w, y * source_height / h),
            };
            let offset = ((y * source_width + x) * 4) as usize;
            pixel.copy_from_slice(&pixels[offset..offset + 4]);
        }
    }
}
