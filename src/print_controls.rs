//! Owns the print panel state and sends work to the PDF document thread.

use super::{App, title, with_ui};
use crate::{
    MainWindow,
    modules::PrintJob,
    worker::{Command, TabId},
};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::{ops::Range, path::PathBuf, rc::Rc};

pub(super) struct PrintSession {
    token: u64,
    tab: TabId,
    name: String,
    source: PathBuf,
    rotation: u8,
    count: u32,
    page: u32,
    printers: Vec<String>,
}

pub(super) fn connect(ui: &MainWindow) {
    ui.on_close_print(|| {
        with_ui(|app, ui| app.close_print(ui));
    });
    ui.on_step_print_preview(|step| {
        with_ui(|app, ui| app.step_preview(ui, step));
    });
    ui.on_submit_print(|printer, pages, copies| {
        with_ui(|app, ui| app.submit_print(ui, printer.as_str(), pages.as_str(), copies.as_str()));
    });
}

impl App {
    pub(super) fn open_print(&mut self, ui: &MainWindow, index: usize) {
        let tab = &self.tabs[index];
        let count = tab.sizes.len() as u32;
        if count == 0 || self.print.is_some() {
            return;
        }
        self.next_print_token = self.next_print_token.wrapping_add(1);
        let token = self.next_print_token;
        let session = PrintSession {
            token,
            tab: tab.id,
            name: title(&tab.path),
            source: tab.path.clone(),
            rotation: tab.reading.rotation,
            count,
            page: (tab.reading.page as u32).min(count - 1),
            printers: Vec::new(),
        };
        ui.set_print_document(session.name.as_str().into());
        ui.set_print_page_count(count as i32);
        ui.set_print_printers(Default::default());
        ui.set_print_status("Finding printers…".into());
        ui.set_print_busy(false);
        ui.set_print_open(true);
        self.worker.send(Command::PreparePrint(session.tab, token));
        self.request_preview(ui, &session);
        self.print = Some(session);
    }

    fn close_print(&mut self, ui: &MainWindow) {
        if !ui.get_print_busy() {
            self.print = None;
            ui.set_print_open(false);
            ui.set_print_preview(Image::default());
            ui.set_print_printers(Default::default());
        }
    }

    fn request_preview(&self, ui: &MainWindow, session: &PrintSession) {
        ui.set_print_page(session.page as i32 + 1);
        ui.set_print_preview(Image::default());
        ui.set_print_preview_error("".into());
        self.worker.send(Command::PrintPreview(
            session.tab,
            session.token,
            session.page,
            session.rotation,
        ));
    }

    fn step_preview(&mut self, ui: &MainWindow, step: i32) {
        let Some(mut session) = self.print.take() else {
            return;
        };
        let page = session
            .page
            .saturating_add_signed(step)
            .min(session.count - 1);
        if page != session.page {
            session.page = page;
            self.request_preview(ui, &session);
        }
        self.print = Some(session);
    }

    pub(super) fn print_printers(
        &mut self,
        ui: &MainWindow,
        token: u64,
        result: Result<Vec<String>, String>,
    ) {
        let Some(session) = self.print.as_mut().filter(|session| session.token == token) else {
            return;
        };
        match result {
            Ok(printers) if printers.is_empty() => {
                ui.set_print_status("Windows has no installed printers.".into())
            }
            Ok(printers) => {
                let rows = printers
                    .iter()
                    .map(|name| name.as_str().into())
                    .collect::<Vec<_>>();
                ui.set_print_printers(Rc::new(VecModel::from(rows)).into());
                ui.set_print_status("".into());
                session.printers = printers;
            }
            Err(error) => ui.set_print_status(error.into()),
        }
    }

    pub(super) fn print_preview(
        &self,
        ui: &MainWindow,
        token: u64,
        page: u32,
        result: Result<SharedPixelBuffer<Rgba8Pixel>, String>,
    ) {
        // A completed preview may belong to a closed panel or an earlier page.
        if !self
            .print
            .as_ref()
            .is_some_and(|session| session.token == token && session.page == page)
        {
            return;
        }
        match result {
            Ok(pixels) => ui.set_print_preview(Image::from_rgba8(pixels)),
            Err(error) => ui.set_print_preview_error(error.into()),
        }
    }

    fn submit_print(&mut self, ui: &MainWindow, printer: &str, pages: &str, copies: &str) {
        let Some(session) = &self.print else { return };
        if ui.get_print_busy() || !session.printers.iter().any(|name| name == printer) {
            return;
        }
        let Some(pages) = page_range(pages, session.count) else {
            ui.set_print_status(
                format!(
                    "Enter a page or range from 1 to {}, or leave Pages blank.",
                    session.count
                )
                .into(),
            );
            return;
        };
        let Some(copies) = copies
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|count| (1..=99).contains(count))
        else {
            ui.set_print_status("Enter between 1 and 99 copies.".into());
            return;
        };
        let mut output = None;
        // These Windows virtual queues accept an explicit output path. The
        // reader chooses it before spooling, so no printer UI collects settings.
        let extension = match printer {
            "Microsoft Print to PDF" => Some("pdf"),
            "Microsoft XPS Document Writer" => Some("xps"),
            _ => None,
        };
        if let Some(extension) = extension {
            let Some(mut path) = rfd::FileDialog::new()
                .set_title("Save print output")
                .set_file_name(format!("{}-print.{extension}", session.name))
                .add_filter("Print output", &[extension])
                .save_file()
            else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension(extension);
            }
            if path == session.source
                || path
                    .canonicalize()
                    .ok()
                    .zip(session.source.canonicalize().ok())
                    .is_some_and(|(output, source)| output == source)
            {
                ui.set_print_status("Use a different filename for the print output.".into());
                return;
            }
            output = Some(path);
        }
        ui.set_print_busy(true);
        ui.set_print_status("Sending print job…".into());
        self.worker.send(Command::Print(
            session.tab,
            session.token,
            PrintJob {
                printer: printer.into(),
                title: session.name.clone(),
                output,
                pages,
                copies,
                rotation: session.rotation,
            },
        ));
    }

    pub(super) fn print_finished(
        &mut self,
        ui: &MainWindow,
        token: u64,
        result: Result<(), String>,
    ) {
        if self
            .print
            .as_ref()
            .is_none_or(|session| session.token != token)
        {
            return;
        }
        ui.set_print_busy(false);
        match result {
            Ok(()) => {
                self.close_print(ui);
                ui.set_status_text("Print job sent.".into());
            }
            Err(error) => ui.set_print_status(error.into()),
        }
    }
}

fn page_range(value: &str, count: u32) -> Option<Range<u32>> {
    let value = value.trim();
    if value.is_empty() {
        return Some(0..count);
    }
    let (first, last) = value.split_once(['-', '–']).unwrap_or((value, value));
    let first = first.trim().parse::<u32>().ok()?;
    let last = last.trim().parse::<u32>().ok()?;
    (first > 0 && first <= last && last <= count).then(|| first - 1..last)
}

#[cfg(test)]
mod tests {
    use super::page_range;

    #[test]
    fn page_range_validates_bounds_and_returns_zero_based_pages() {
        assert_eq!(page_range("", 7), Some(0..7));
        assert_eq!(page_range("2", 7), Some(1..2));
        assert_eq!(page_range(" 2 - 5 ", 7), Some(1..5));
        for value in ["8", "4-2", "0", "1-", "1-3-5", "abc"] {
            assert_eq!(page_range(value, 7), None);
        }
    }
}
