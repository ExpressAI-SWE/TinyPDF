#![cfg(windows)]

use tinypdf_pdf::{Document, Point, RenderRegion};

pub fn recognize(
    document: &Document<'_>,
    page: u32,
    rotation: u8,
    selection: Option<(Point, Point)>,
) -> Result<String, String> {
    use windows::{
        Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
        Media::Ocr::OcrEngine,
        Storage::Streams::DataWriter,
        Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    };

    if !document.allows_copy() {
        return Err("This PDF restricts text extraction.".into());
    }
    // OCR runs only on explicit request, on the document worker.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(|error| error.to_string())?;
    let result = (|| -> Result<String, Box<dyn std::error::Error>> {
        let engine = OcrEngine::TryCreateFromUserProfileLanguages()
            .map_err(|_| "Install a Windows OCR language for your preferred language.")?;
        let (mut width, mut height) = document.page_size(page)?;
        if rotation % 2 != 0 {
            std::mem::swap(&mut width, &mut height);
        }
        let cap = OcrEngine::MaxImageDimension()?.min(2400) as f32;
        let scale = cap / width.max(height);
        let full_width = (width * scale).round().max(1.) as u32;
        let full_height = (height * scale).round().max(1.) as u32;
        let (first, last) = selection.unwrap_or((Point { x: 0., y: 0. }, Point { x: 1., y: 1. }));
        let span = |a: f32, b: f32, size: u32| {
            let position = |value: f32| (value.clamp(0., 1.) * size as f32).round() as u32;
            (position(a.min(b)), position(a.max(b)))
        };
        let (x, right) = span(first.x, last.x, full_width);
        let (y, bottom) = span(first.y, last.y, full_height);
        let (width, height) = (right - x, bottom - y);
        if width < 8 || height < 8 {
            return Err("Drag across a larger area to extract text.".into());
        }
        let region = RenderRegion {
            x,
            y,
            width,
            height,
            full_width,
            full_height,
        };
        let mut rgba = vec![0; (width * height * 4) as usize];
        document.render_region_rgba(page, region, rotation, &mut rgba, false, || false)?;
        // Grayscale keeps the WinRT input compact and avoids channel-order conversion.
        let gray: Vec<_> = rgba
            .chunks_exact(4)
            .map(|pixel| {
                ((u16::from(pixel[0]) * 77 + u16::from(pixel[1]) * 150 + u16::from(pixel[2]) * 29)
                    >> 8) as u8
            })
            .collect();
        let writer = DataWriter::new()?;
        writer.WriteBytes(&gray)?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &writer.DetachBuffer()?,
            BitmapPixelFormat::Gray8,
            width as i32,
            height as i32,
        )?;
        Ok(engine.RecognizeAsync(&bitmap)?.join()?.Text()?.to_string())
    })();
    unsafe { RoUninitialize() };
    result.map_err(|error| error.to_string())
}

pub struct Speech(Option<windows::Win32::Media::Speech::ISpVoice>);

impl Speech {
    fn new() -> windows::core::Result<Self> {
        use windows::Win32::{
            Media::Speech::SpVoice,
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            },
        };
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let mut speech = Self(None);
        speech.0 = Some(unsafe { CoCreateInstance(&SpVoice, None, CLSCTX_INPROC_SERVER)? });
        Ok(speech)
    }

    pub fn speak(&self, text: &str) -> windows::core::Result<()> {
        use windows::{
            Win32::Media::Speech::{SPF_ASYNC, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK},
            core::PCWSTR,
        };
        // Plain text prevents embedded document text from being interpreted as speech XML.
        let mut wide: Vec<u16> = text.encode_utf16().filter(|unit| *unit != 0).collect();
        wide.push(0);
        unsafe {
            self.0.as_ref().unwrap().Speak(
                PCWSTR(wide.as_ptr()),
                (SPF_ASYNC.0 | SPF_IS_NOT_XML.0 | SPF_PURGEBEFORESPEAK.0) as u32,
                None,
            )
        }
    }
}

impl Drop for Speech {
    fn drop(&mut self) {
        drop(self.0.take());
        unsafe { windows::Win32::System::Com::CoUninitialize() };
    }
}

pub fn speak(voice: &mut Option<Speech>, text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("No selectable text was found. Use OCR for scanned pages.".into());
    }
    if voice.is_none() {
        *voice = Some(
            Speech::new().map_err(|error| format!("Windows speech could not start: {error}"))?,
        );
    }
    voice
        .as_ref()
        .unwrap()
        .speak(text)
        .map_err(|error| format!("Read Aloud failed: {error}"))
}
