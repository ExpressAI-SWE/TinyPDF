use crate::pdf::Document;
use std::{
    ffi::{CStr, CString, c_char},
    sync::mpsc,
};

unsafe extern "C" {
    fn tp_install();
    fn tp_speak(text: *const c_char) -> bool;
    fn tp_ocr(data: *const u8, w: u32, h: u32, out: *mut std::ffi::c_void) -> bool;
    fn tp_print(port: *mut std::ffi::c_void, pages: u32, title: *const c_char) -> i32;
}
pub fn install_open_handler() {
    unsafe { tp_install() }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tp_open(path: *const c_char) {
    if !path.is_null() {
        crate::app::finder_open(
            unsafe { CStr::from_ptr(path) }
                .to_string_lossy()
                .into_owned()
                .into(),
        );
    }
}

pub struct Speech;
impl Speech {
    pub fn new() -> Result<Self, String> {
        Ok(Self)
    }
    pub fn speak(&self, text: &str) -> Result<(), String> {
        let text = CString::new(text.replace('\0', " ")).map_err(|e| e.to_string())?;
        if unsafe { tp_speak(text.as_ptr()) } {
            Ok(())
        } else {
            Err("No speech voice is available.".into())
        }
    }
}

struct Line {
    text: String,
    bounds: [f64; 4],
}
#[unsafe(no_mangle)]
unsafe extern "C" fn tp_line(
    out: *mut Vec<Line>,
    text: *const c_char,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) {
    unsafe {
        (*out).push(Line {
            text: CStr::from_ptr(text).to_string_lossy().into_owned(),
            bounds: [x, 1. - y - h, w, h],
        })
    }
}
pub fn recognize(data: &[u8], w: u32, h: u32) -> Result<String, Box<dyn std::error::Error>> {
    let mut lines = Vec::<Line>::new();
    if !unsafe { tp_ocr(data.as_ptr(), w, h, (&raw mut lines).cast()) } {
        return Err("Vision could not recognize this region.".into());
    }
    lines.sort_by(|a, b| {
        a.bounds[1]
            .total_cmp(&b.bounds[1])
            .then(a.bounds[0].total_cmp(&b.bounds[0]))
    });
    Ok(lines
        .into_iter()
        .map(|line| line.text)
        .collect::<Vec<_>>()
        .join("\n"))
}

struct Page {
    data: Vec<u8>,
    w: u32,
    h: u32,
}
enum Request {
    Render(u32),
    Done(i32),
}
struct Port {
    send: mpsc::Sender<Request>,
    receive: mpsc::Receiver<Page>,
    current: Option<Page>,
}

// AppKit borrows one page until the next draw. PDFium never leaves its owning thread.
#[unsafe(no_mangle)]
unsafe extern "C" fn tp_page(port: *mut Port, index: u32, w: *mut u32, h: *mut u32) -> *const u8 {
    let port = unsafe { &mut *port };
    port.current = None;
    if port.send.send(Request::Render(index)).is_ok()
        && let Ok(page) = port.receive.recv()
    {
        unsafe {
            *w = page.w;
            *h = page.h;
        }
        return port.current.insert(page).data.as_ptr();
    }
    std::ptr::null()
}

pub struct PrintJob(u32);
impl PrintJob {
    pub fn choose(_: Option<isize>, pages: u32, _: u32) -> Result<Option<Self>, String> {
        if pages == 0 {
            return Err("No pages to print.".into());
        }
        Ok(Some(Self(pages)))
    }
    pub fn print(self, doc: &Document<'_>, title: &str, rotation: u8) -> Result<(), String> {
        if !doc.can_print() {
            return Err("This PDF restricts printing.".into());
        }
        let title = CString::new(title).map_err(|e| e.to_string())?;
        let (send, requests) = mpsc::channel();
        let (reply, receive) = mpsc::channel();
        slint::invoke_from_event_loop(move || {
            let mut port = Port {
                send,
                receive,
                current: None,
            };
            let result = unsafe { tp_print((&raw mut port).cast(), self.0, title.as_ptr()) };
            let _ = port.send.send(Request::Done(result));
        })
        .map_err(|e| e.to_string())?;
        while let Ok(request) = requests.recv() {
            match request {
                Request::Done(1) => return Ok(()),
                Request::Done(0) => return Err("Printing cancelled.".into()),
                Request::Done(_) => break,
                Request::Render(index) => {
                    let (mut width, mut height) =
                        doc.page_size(index).map_err(|e| e.to_string())?;
                    if rotation % 2 != 0 {
                        std::mem::swap(&mut width, &mut height)
                    }
                    let dpi = if doc.can_print_high_quality() {
                        300.0
                    } else {
                        150.0
                    };
                    let scale = (4200.0 / width.max(height)).min(dpi / 72.);
                    let w = (width * scale).round().clamp(1., 4200.) as u32;
                    let h = (height * scale).round().clamp(1., 4200.) as u32;
                    let mut data = vec![0; (w * h * 4) as usize];
                    doc.render_rgba(index, w, h, rotation, &mut data, || false)
                        .map_err(|e| e.to_string())?;
                    if reply.send(Page { data, w, h }).is_err() {
                        break;
                    }
                }
            }
        }
        Err("Could not complete the print job.".into())
    }
}
