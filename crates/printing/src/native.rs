use std::ffi::c_void;
use std::mem::size_of;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    ptr, slice,
};
use tinypdf_module_abi::print as abi;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDCW, DIB_RGB_COLORS, DeleteDC, GetDeviceCaps, HDC,
    HORZRES, LOGPIXELSX, LOGPIXELSY, SRCCOPY, StretchDIBits, VERTRES,
};
use windows_sys::Win32::Graphics::Printing::{
    EnumPrintersW, GetDefaultPrinterW, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL,
    PRINTER_INFO_4W,
};
use windows_sys::Win32::Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};

struct Printer(HDC);

impl Drop for Printer {
    fn drop(&mut self) {
        unsafe { DeleteDC(self.0) };
    }
}

fn printer_names() -> Result<Vec<Vec<u16>>, String> {
    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    let mut bytes = 0;
    let mut count = 0;
    let success = unsafe {
        EnumPrintersW(
            flags,
            ptr::null(),
            4,
            ptr::null_mut(),
            0,
            &mut bytes,
            &mut count,
        )
    };
    if bytes == 0 {
        return if success != 0 {
            Ok(Vec::new())
        } else {
            Err(std::io::Error::last_os_error().to_string())
        };
    }
    // Level 4 returns aligned structs and NUL-terminated names inside one buffer.
    let mut buffer = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
    if unsafe {
        EnumPrintersW(
            flags,
            ptr::null(),
            4,
            buffer.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
            &mut count,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let printers =
        unsafe { slice::from_raw_parts(buffer.as_ptr().cast::<PRINTER_INFO_4W>(), count as usize) };
    let mut names: Vec<Vec<u16>> = printers
        .iter()
        .filter_map(|printer| {
            (!printer.pPrinterName.is_null()).then(|| unsafe {
                let len = (0..)
                    .take_while(|index| *printer.pPrinterName.add(*index) != 0)
                    .count();
                slice::from_raw_parts(printer.pPrinterName, len).to_vec()
            })
        })
        .collect();
    names.sort_unstable();
    names.dedup();

    let mut len = 0;
    unsafe { GetDefaultPrinterW(ptr::null_mut(), &mut len) };
    if len > 0 {
        let mut default = vec![0u16; len as usize];
        if unsafe { GetDefaultPrinterW(default.as_mut_ptr(), &mut len) } != 0 {
            default.truncate(len.saturating_sub(1) as usize);
            if let Some(index) = names.iter().position(|name| *name == default) {
                names.swap(0, index);
            }
        }
    }
    Ok(names)
}

impl Printer {
    fn print(&self, document: &abi::Document, job: &abi::Job) -> Result<(), String> {
        let high_quality = document.high_quality != 0;
        let draw_vector = high_quality && document.has_forms == 0;
        let document = RenderCallbacks(document);
        let raster_dpi = if high_quality { 300.0 } else { 150.0 };
        // These caps use the printable area and can report different X and Y resolutions.
        let width = unsafe { GetDeviceCaps(self.0, HORZRES as i32) };
        let height = unsafe { GetDeviceCaps(self.0, VERTRES as i32) };
        let dpi_x = unsafe { GetDeviceCaps(self.0, LOGPIXELSX as i32) };
        let dpi_y = unsafe { GetDeviceCaps(self.0, LOGPIXELSY as i32) };
        if [width, height, dpi_x, dpi_y]
            .into_iter()
            .any(|value| value <= 0)
        {
            return Err("The printer reported an invalid printable area.".into());
        }

        let info = DOCINFOW {
            cbSize: size_of::<DOCINFOW>() as i32,
            lpszDocName: job.title,
            lpszOutput: job.output,
            ..Default::default()
        };
        if unsafe { StartDocW(self.0, &info) } <= 0 {
            return Err("The printer could not start the job.".into());
        }

        let mut active = ActiveSpool(self.0);
        let rotation = job.rotation;
        for page in (0..job.copies).flat_map(|_| job.start..job.end) {
            let (mut page_width, mut page_height) = document.page_size(page)?;
            if !rotation.is_multiple_of(2) {
                std::mem::swap(&mut page_width, &mut page_height);
            }
            let area = fit_page(
                [f64::from(page_width), f64::from(page_height)],
                [width, height],
                [dpi_x, dpi_y],
            )?;
            if unsafe { StartPage(self.0) } <= 0 {
                return Err(format!("The printer could not start page {}.", page + 1));
            }
            if draw_vector {
                // The job owns a valid printer DC until EndDoc or AbortDoc completes.
                document.print_page(page, self.0, area, rotation)?;
            } else {
                print_raster(
                    self.0,
                    &document,
                    page,
                    rotation,
                    area,
                    [dpi_x, dpi_y],
                    raster_dpi,
                )?;
            }
            if unsafe { EndPage(self.0) } <= 0 {
                return Err(format!("The printer could not spool page {}.", page + 1));
            }
        }
        if unsafe { EndDoc(self.0) } <= 0 {
            return Err("The printer could not finish the job.".into());
        }
        active.0 = ptr::null_mut();
        Ok(())
    }
}

fn print_raster(
    device: HDC,
    document: &RenderCallbacks<'_>,
    page: u32,
    rotation: u8,
    [x, y, width, height]: [i32; 4],
    [dpi_x, dpi_y]: [i32; 2],
    max_dpi: f64,
) -> Result<(), String> {
    const MAX_PIXELS: f64 = 16.0 * 1024.0 * 1024.0;
    let raster_width = (f64::from(width) * (max_dpi / f64::from(dpi_x)).min(1.0)).max(1.0);
    let raster_height = (f64::from(height) * (max_dpi / f64::from(dpi_y)).min(1.0)).max(1.0);
    let scale = (MAX_PIXELS / (raster_width * raster_height))
        .sqrt()
        .min(MAX_PIXELS / raster_width.max(raster_height))
        .min(1.0);
    let raster_width = (raster_width * scale).floor().max(1.0) as i32;
    let raster_height = (raster_height * scale).floor().max(1.0) as i32;
    let length = raster_width as usize * raster_height as usize * 4;
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(length)
        .map_err(|_| "There is not enough memory to rasterize this print page.")?;
    pixels.resize(length, 0);
    document.render_rgba(
        page,
        raster_width as u32,
        raster_height as u32,
        rotation,
        &mut pixels,
    )?;
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let bitmap = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: raster_width,
            biHeight: -raster_height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    // A negative height describes the PDFium bitmap's top-down row order.
    let copied = unsafe {
        StretchDIBits(
            device,
            x,
            y,
            width,
            height,
            0,
            0,
            raster_width,
            raster_height,
            pixels.as_ptr().cast(),
            &bitmap,
            DIB_RGB_COLORS,
            SRCCOPY,
        )
    };
    if copied <= 0 {
        return Err(format!("The printer could not draw page {}.", page + 1));
    }
    Ok(())
}

fn fit_page(
    [page_width, page_height]: [f64; 2],
    [width, height]: [i32; 2],
    [dpi_x, dpi_y]: [i32; 2],
) -> Result<[i32; 4], String> {
    if !page_width.is_finite()
        || !page_height.is_finite()
        || page_width <= 0.0
        || page_height <= 0.0
    {
        return Err("A PDF page has invalid dimensions.".into());
    }
    let printer_width = page_width * f64::from(dpi_x);
    let printer_height = page_height * f64::from(dpi_y);
    let scale = (f64::from(width) / printer_width).min(f64::from(height) / printer_height);
    let drawn_width = ((printer_width * scale).round() as i32).clamp(1, width);
    let drawn_height = ((printer_height * scale).round() as i32).clamp(1, height);
    Ok([
        (width - drawn_width) / 2,
        (height - drawn_height) / 2,
        drawn_width,
        drawn_height,
    ])
}

#[cfg(test)]
mod tests {
    use super::{abi, boundary, fit_page};

    #[test]
    fn print_area_preserves_physical_aspect_ratio() {
        assert_eq!(
            fit_page([612.0, 792.0], [2400, 3000], [600, 300]).unwrap(),
            [0, 723, 2400, 1553]
        );
        assert!(fit_page([0.0, 792.0], [2400, 3000], [600, 300]).is_err());
    }

    #[test]
    fn print_panic_becomes_a_status_and_error_message() {
        let mut error = [0; 512];
        let status = boundary(&mut error, || panic!("test print failure"));
        assert_eq!(status, abi::PANICKED);
        assert!(error.starts_with(b"The Windows printing module encountered an internal error.\0"));
    }
}

struct ActiveSpool(HDC);

impl Drop for ActiveSpool {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { AbortDoc(self.0) };
        }
    }
}

// Rendering runs synchronously on the reader's existing document worker.
struct RenderCallbacks<'a>(&'a abi::Document);

impl RenderCallbacks<'_> {
    fn page_size(&self, page: u32) -> Result<(f32, f32), String> {
        let mut size = [0.; 2];
        callback(|error| unsafe { (self.0.page_size)(self.0.context, page, &mut size, error) })?;
        Ok((size[0], size[1]))
    }

    fn print_page(
        &self,
        page: u32,
        device: HDC,
        area: [i32; 4],
        rotation: u8,
    ) -> Result<(), String> {
        callback(|error| unsafe {
            (self.0.vector)(self.0.context, page, device, &area, rotation, error)
        })
    }

    fn render_rgba(
        &self,
        page: u32,
        width: u32,
        height: u32,
        rotation: u8,
        pixels: &mut [u8],
    ) -> Result<(), String> {
        callback(|error| unsafe {
            (self.0.raster)(
                self.0.context,
                page,
                width,
                height,
                rotation,
                pixels.as_mut_ptr(),
                pixels.len(),
                error,
            )
        })
    }
}

fn callback(call: impl FnOnce(&mut abi::Error) -> i32) -> Result<(), String> {
    let mut error = [0; 512];
    if call(&mut error) == abi::OK {
        return Ok(());
    }
    let length = error
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(error.len());
    Err(if length == 0 {
        "The reader could not render the print page.".into()
    } else {
        String::from_utf8_lossy(&error[..length]).into_owned()
    })
}

fn boundary(error: &mut abi::Error, operation: impl FnOnce() -> Result<i32, String>) -> i32 {
    match catch_unwind(AssertUnwindSafe(operation)) {
        Ok(Ok(status)) => status,
        Ok(Err(message)) => {
            abi::write_error(error, &message);
            abi::FAILED
        }
        Err(payload) => {
            // A custom panic payload can itself panic when dropped.
            std::mem::forget(payload);
            abi::write_error(
                error,
                "The Windows printing module encountered an internal error.",
            );
            abi::PANICKED
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tinypdf_print_abi() -> u32 {
    abi::VERSION
}

/// # Safety
/// The context and callback must remain valid for this synchronous call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tinypdf_print_list(
    context: *mut c_void,
    callback: abi::OnPrinter,
    error: *mut abi::Error,
) -> i32 {
    boundary(unsafe { &mut *error }, || {
        for name in printer_names()? {
            if unsafe { callback(context, name.as_ptr(), name.len()) } != abi::OK {
                return Err("The reader could not collect the printer list.".into());
            }
        }
        Ok(abi::OK)
    })
}

/// # Safety
/// The request, strings and callbacks must be valid throughout this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tinypdf_print_spool(
    job: *const abi::Job,
    document: *const abi::Document,
    error: *mut abi::Error,
) -> i32 {
    boundary(unsafe { &mut *error }, || {
        let job = unsafe { &*job };
        if job.start >= job.end || !(1..=99).contains(&job.copies) {
            return Err("The print request has an invalid page range or copy count.".into());
        }
        let device = unsafe { CreateDCW(ptr::null(), job.printer, ptr::null(), ptr::null()) };
        if device.is_null() {
            return Err(format!(
                "The printer could not be opened. {}",
                std::io::Error::last_os_error()
            ));
        }
        Printer(device).print(unsafe { &*document }, job)?;
        Ok(abi::OK)
    })
}
