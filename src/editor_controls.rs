use super::{App, EditorSelection, MainWindow, Point, TabId, absolute};
use crate::{pdf::PdfError, worker::Command};

#[derive(Clone, Copy)]
pub(super) struct InsertionPoint {
    pub(super) page: usize,
    pub(super) rotation: u8,
    pub(super) point: Point,
}

impl App {
    pub(super) fn toggle_editor(&mut self, ui: &MainWindow) {
        if self.editor_open {
            self.close_editor(ui);
            return;
        }
        if let Err(error) = crate::modules::editor_capabilities() {
            ui.set_status_text(error.into());
            return;
        }
        self.drag = None;
        self.tool = "select".into();
        ui.set_annotation_tool("select".into());
        self.editor_open = true;
        self.set_editor_selection(ui, None);
        self.sync_editor_controls(ui);
        ui.set_status_text("".into());
    }

    pub(super) fn close_editor(&mut self, ui: &MainWindow) {
        if self.editor_open {
            self.editor_open = false;
            self.editor_insert = false;
            self.clear_editor_target(ui);
            self.sync_editor_controls(ui);
        }
    }

    pub(super) fn sync_editor_controls(&self, ui: &MainWindow) {
        ui.set_editor_open(self.editor_open);
        ui.set_editor_insert(self.editor_insert);
        ui.set_editor_has_anchor(
            self.active
                .is_some_and(|index| self.tabs[index].editor_anchor.is_some()),
        );
        ui.set_editor_busy(
            self.active
                .is_some_and(|index| self.tabs[index].pending != 0 || self.tabs[index].saving),
        );
    }

    pub(super) fn editor_pointer(
        &mut self,
        ui: &MainWindow,
        id: TabId,
        page: usize,
        rotation: u8,
        point: Point,
    ) {
        let Some(index) = self.active.filter(|_| !ui.get_editor_busy()) else {
            return;
        };
        if self.editor_insert {
            let old = self.tabs[index].editor_anchor.replace(InsertionPoint {
                page,
                rotation,
                point,
            });
            if let Some(old) = old.filter(|old| old.page != page) {
                self.refresh_overlay(old.page);
            }
            self.refresh_overlay(page);
            self.sync_editor_controls(ui);
            return;
        }
        self.set_editor_selection(ui, None);
        self.worker.send(Command::EditorSelect(
            id,
            page,
            rotation,
            point,
            self.editor_request,
        ));
    }

    pub(super) fn replace_editor_text(&mut self, ui: &MainWindow, text: String) {
        let Some(index) = self
            .active
            .filter(|_| self.editor_open && !ui.get_editor_busy())
        else {
            return;
        };
        let tab = &self.tabs[index];
        if !tab
            .editor_selection
            .as_ref()
            .is_some_and(|selection| selection.text != text)
        {
            return;
        }
        let id = tab.id;
        self.send_edit(id, Command::EditorReplace(id, self.editor_request, text));
        self.sync_editor_controls(ui);
    }

    pub(super) fn delete_editor_text(&mut self, ui: &MainWindow) {
        let Some(index) = self
            .active
            .filter(|_| self.editor_open && !ui.get_editor_busy())
        else {
            return;
        };
        let tab = &self.tabs[index];
        if tab.editor_selection.is_some() {
            self.send_edit(tab.id, Command::EditorDelete(tab.id, self.editor_request));
            self.sync_editor_controls(ui);
        }
    }

    pub(super) fn toggle_editor_insert(&mut self, ui: &MainWindow) {
        if self.editor_open && !ui.get_editor_busy() {
            self.editor_insert = !self.editor_insert;
            self.clear_editor_target(ui);
        }
    }

    pub(super) fn insert_editor_text(&mut self, ui: &MainWindow, text: String) {
        if text.is_empty() {
            return;
        }
        let Some(index) = self
            .active
            .filter(|_| self.editor_insert && !ui.get_editor_busy())
        else {
            return;
        };
        let tab = &self.tabs[index];
        if let Some(anchor) = tab.editor_anchor {
            self.send_edit(
                tab.id,
                Command::EditorInsert(tab.id, anchor.page, anchor.rotation, anchor.point, text),
            );
            self.sync_editor_controls(ui);
        }
    }

    pub(super) fn clear_editor_target(&mut self, ui: &MainWindow) {
        self.set_editor_selection(ui, None);
        if let Some(index) = self.active
            && let Some(anchor) = self.tabs[index].editor_anchor.take()
        {
            self.refresh_overlay(anchor.page);
        }
        self.sync_editor_controls(ui);
    }

    pub(super) fn editor_history(&mut self, ui: &MainWindow, redo: bool) {
        let Some(index) = self.active.filter(|_| !ui.get_editor_busy()) else {
            return;
        };
        let id = self.tabs[index].id;
        self.send_edit(id, Command::EditorUndo(id, redo));
        self.sync_editor_controls(ui);
    }

    pub(super) fn accept_editor_selection(
        &mut self,
        ui: &MainWindow,
        id: TabId,
        request: u64,
        selection: Option<EditorSelection>,
    ) {
        if self.editor_open
            && self.editor_request == request
            && self.active.is_some_and(|index| self.tabs[index].id == id)
        {
            self.show_editor_selection(ui, selection);
        }
    }

    pub(super) fn editor_status(
        &mut self,
        ui: &MainWindow,
        id: TabId,
        result: Result<(), PdfError>,
    ) {
        if self.active.is_some_and(|index| self.tabs[index].id == id) {
            match result {
                Ok(()) => {
                    self.clear_editor_target(ui);
                    ui.set_status_text("Edit applied.".into());
                }
                Err(error) => ui.set_status_text(format!("Could not edit PDF. {error}").into()),
            }
        }
    }

    pub(super) fn copy_editor_selection(&mut self, ui: &MainWindow) {
        if let Some(selection) = self
            .active
            .and_then(|index| self.tabs[index].editor_selection.as_ref())
        {
            let result = crate::clipboard::copy_text(&mut self.clipboard, selection.text.clone());
            ui.set_status_text(match result {
                Ok(()) => "Text copied.".into(),
                Err(error) => format!("Could not copy text: {error}").into(),
            });
        }
    }

    pub(super) fn compress_copy(&mut self, ui: &MainWindow) {
        let Some(index) = self.active else { return };
        let tab = &self.tabs[index];
        if tab.pending != 0 || tab.saving {
            ui.set_status_text("Finish the current edit or save first.".into());
            return;
        }
        let stem = tab.path.file_stem().unwrap_or_default().to_string_lossy();
        let Some(mut path) = rfd::FileDialog::new()
            .set_title("Compress PDF without reducing quality")
            .add_filter("PDF documents", &["pdf"])
            .set_file_name(format!("{stem}-compressed.pdf"))
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("pdf");
        }
        self.send_edit(tab.id, Command::CompressCopy(tab.id, absolute(path)));
        self.sync_editor_controls(ui);
        ui.set_status_text("Compressing a copy...".into());
    }

    pub(super) fn rotate_editor_page(&mut self, ui: &MainWindow, clockwise: bool) {
        let Some(index) = self
            .active
            .filter(|_| self.editor_open && !ui.get_editor_busy())
        else {
            return;
        };
        let tab = &self.tabs[index];
        self.send_edit(
            tab.id,
            Command::EditorRotatePage(tab.id, tab.reading.page, clockwise),
        );
        self.sync_editor_controls(ui);
    }

    pub(super) fn extract_editor_page(&mut self, ui: &MainWindow) {
        let Some(index) = self
            .active
            .filter(|_| self.editor_open && !ui.get_editor_busy())
        else {
            return;
        };
        let tab = &self.tabs[index];
        let stem = tab.path.file_stem().unwrap_or_default().to_string_lossy();
        let page = tab.reading.page;
        let Some(mut path) = rfd::FileDialog::new()
            .set_title("Extract page to a new PDF")
            .add_filter("PDF documents", &["pdf"])
            .set_file_name(format!("{stem}-page-{}.pdf", page + 1))
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("pdf");
        }
        self.send_edit(
            tab.id,
            Command::EditorExtractPage(tab.id, page, absolute(path)),
        );
        self.sync_editor_controls(ui);
    }

    fn set_editor_selection(&mut self, ui: &MainWindow, selection: Option<EditorSelection>) {
        self.editor_request = self.editor_request.wrapping_add(1);
        self.show_editor_selection(ui, selection);
    }

    fn show_editor_selection(&mut self, ui: &MainWindow, selection: Option<EditorSelection>) {
        let Some(index) = self.active else { return };
        let tab = &mut self.tabs[index];
        let old_page = tab
            .editor_selection
            .as_ref()
            .map(|selection| selection.page);
        let page = selection.as_ref().map(|selection| selection.page);
        let text = selection
            .as_ref()
            .map_or("", |selection| selection.text.as_str());
        ui.set_editor_has_selection(selection.is_some());
        ui.set_editor_original(text.into());
        ui.set_editor_draft(text.into());
        tab.editor_selection = selection;
        if let Some(old_page) = old_page.filter(|old| Some(*old) != page) {
            self.refresh_overlay(old_page);
        }
        if let Some(page) = page {
            self.refresh_overlay(page);
        }
    }
}
