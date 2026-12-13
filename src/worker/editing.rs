use super::{EditorSelection, Event, OpenDocument, TabId};
use crate::pdf::{Annotation, Document, PageObjectKind, PageTextEdit, PdfError, Point};

const MAX_UNDO: usize = 48;

pub(super) enum Change {
    Annotation {
        before: Option<Annotation>,
        after: Option<Annotation>,
    },
    Text(PageTextEdit),
    Rotation(u8),
}

pub(super) struct Edit {
    page: usize,
    change: Change,
    previous: u64,
    revision: u64,
}

impl Edit {
    fn replay(&mut self, document: &Document<'_>, redo: bool) -> Result<(), PdfError> {
        match &mut self.change {
            Change::Annotation { before, after } => {
                let (from, to) = if redo {
                    (before, after)
                } else {
                    (after, before)
                };
                OpenDocument::change_annotation(document, self.page, from.as_ref(), to.as_ref())
            }
            Change::Rotation(angle) => {
                *angle = document.set_page_rotation(self.page as u32, *angle)?;
                Ok(())
            }
            Change::Text(edit) => document.swap_page_text_edit(edit),
        }
    }
}

pub(super) struct TextTarget {
    page: u32,
    index: u32,
    request: u64,
    expected: String,
}

impl OpenDocument<'_> {
    pub(super) fn select_text(
        &mut self,
        id: TabId,
        page: usize,
        rotation: u8,
        point: Point,
        request: u64,
    ) -> Result<(), PdfError> {
        self.text_target = None;
        if !self.document.supports_text_editing() {
            return Err(PdfError::Invalid(
                "Text editing is unavailable for this PDF.",
            ));
        }
        let page_index = u32::try_from(page).map_err(|_| PdfError::Invalid("Invalid page."))?;
        let coordinates = self.document.page_coordinates(page_index, rotation)?;
        (self.deliver)(Event::Coordinates(id, page, rotation, coordinates));
        let mut objects = self.document.page_objects(page_index)?;
        objects.retain(|object| object.kind == PageObjectKind::Text);
        let hit = crate::modules::editor_hit_test(page_index, &objects, coordinates.to_pdf(point))
            .map_err(PdfError::Library)?;
        let selection = if let Some(index) = hit {
            let object = self.document.page_object_text(page_index, index)?;
            self.text_target = Some(TextTarget {
                page: page_index,
                index,
                request,
                expected: object.text.clone(),
            });
            Some(EditorSelection {
                page,
                bounds: object.bounds,
                text: object.text,
            })
        } else {
            None
        };
        (self.deliver)(Event::EditorSelection(id, request, selection));
        Ok(())
    }

    pub(super) fn replace_text(
        &mut self,
        id: TabId,
        request: u64,
        text: &str,
    ) -> Result<(), PdfError> {
        let target = self.selected_target(request)?;
        let (page, index) = (target.page, target.index);
        let edit = self
            .document
            .replace_page_object_text(page, index, &target.expected, text)?;
        if let Some(edit) = edit {
            self.record_edit(id, page as usize, Change::Text(edit));
        }
        Ok(())
    }

    pub(super) fn delete_text(&mut self, id: TabId, request: u64) -> Result<(), PdfError> {
        let target = self.selected_target(request)?;
        let page = target.page;
        let edit = self
            .document
            .delete_page_object_text(page, target.index, &target.expected)?;
        self.record_edit(id, page as usize, Change::Text(edit));
        Ok(())
    }

    pub(super) fn insert_text(
        &mut self,
        id: TabId,
        page: usize,
        rotation: u8,
        point: Point,
        text: &str,
    ) -> Result<(), PdfError> {
        let page_index = u32::try_from(page).map_err(|_| PdfError::Invalid("Invalid page."))?;
        let coordinates = self.document.page_coordinates(page_index, rotation)?;
        let edit = self
            .document
            .insert_page_text(page_index, coordinates.to_pdf(point), text)?;
        self.record_edit(id, page, Change::Text(edit));
        Ok(())
    }

    pub(super) fn rotate_page(
        &mut self,
        id: TabId,
        page: usize,
        clockwise: bool,
    ) -> Result<(), PdfError> {
        let angle = self.document.page_rotation(page as u32)?;
        self.document
            .set_page_rotation(page as u32, (angle + if clockwise { 1 } else { 3 }) % 4)?;
        self.record_edit(id, page, Change::Rotation(angle));
        Ok(())
    }

    fn geometry_changed(&mut self, id: TabId, page: usize) {
        self.next_size -= self.sizes.len();
        self.sizes.clear();
        (self.deliver)(Event::EditorGeometry(id, page));
        if let Ok(size) = self.document.page_size(page as u32) {
            (self.deliver)(Event::Dimensions(id, page, vec![size]));
        }
    }

    fn selected_target(&self, request: u64) -> Result<&TextTarget, PdfError> {
        self.text_target
            .as_ref()
            .filter(|target| target.request == request)
            .ok_or(PdfError::Invalid("Select the PDF text you want to edit."))
    }

    pub(super) fn record_edit(&mut self, id: TabId, page: usize, change: Change) {
        if matches!(change, Change::Rotation(_)) {
            self.geometry_changed(id, page);
        }
        let changes_text = !matches!(change, Change::Annotation { .. });
        self.sequence += 1;
        self.undo.push_back(Edit {
            page,
            change,
            previous: self.revision,
            revision: self.sequence,
        });
        if self.undo.len() > MAX_UNDO {
            self.undo.pop_front();
        }
        self.redo.clear();
        self.revision = self.sequence;
        self.publish_edit(id, page, changes_text);
    }

    pub(super) fn replay(&mut self, id: TabId, redo: bool) -> Result<(), PdfError> {
        let edit = if redo {
            let Some(edit) = self.redo.last_mut() else {
                return Ok(());
            };
            edit.replay(&self.document, true)?;
            self.redo.pop().unwrap()
        } else {
            let Some(edit) = self.undo.back_mut() else {
                return Ok(());
            };
            edit.replay(&self.document, false)?;
            self.undo.pop_back().unwrap()
        };
        self.revision = if redo { edit.revision } else { edit.previous };
        if matches!(edit.change, Change::Rotation(_)) {
            self.geometry_changed(id, edit.page);
        }
        self.publish_edit(
            id,
            edit.page,
            !matches!(edit.change, Change::Annotation { .. }),
        );
        if redo {
            self.undo.push_back(edit);
        } else {
            self.redo.push(edit);
        }
        Ok(())
    }

    fn publish_edit(&mut self, id: TabId, page: usize, changes_text: bool) {
        if changes_text {
            if let Some(target) = self.text_target.take() {
                (self.deliver)(Event::EditorSelection(id, target.request, None));
            }
            self.selection.clear();
            (self.deliver)(Event::Selected(id, page, Vec::new()));
            self.search = None;
            (self.deliver)(Event::TextChanged(id));
        }
        (self.deliver)(Event::Edited(id, page, self.saved != self.revision));
    }
}
