use crate::{EditorError, PageObject, Point};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditCommand {
    Select(Option<u32>),
}

#[derive(Clone, Copy)]
struct HistoryEntry {
    before: EditCommand,
    after: EditCommand,
}

/// A page-scoped snapshot. Object indices are meaningful only within this
/// snapshot. Selection and command history are local to the session.
pub struct EditorSession {
    page: u32,
    objects: Vec<PageObject>,
    selected: Option<u32>,
    history: Vec<HistoryEntry>,
    cursor: usize,
}

impl EditorSession {
    pub(crate) fn new(page: u32, objects: Vec<PageObject>) -> Result<Self, EditorError> {
        if objects
            .windows(2)
            .any(|pair| pair[0].index >= pair[1].index)
            || objects
                .last()
                .is_some_and(|object| object.index == u32::MAX)
        {
            return Err(EditorError::InvalidObject);
        }
        Ok(Self {
            page,
            objects,
            selected: None,
            history: Vec::new(),
            cursor: 0,
        })
    }

    pub fn page(&self) -> u32 {
        self.page
    }

    pub fn objects(&self) -> &[PageObject] {
        &self.objects
    }

    pub fn selected(&self) -> Option<u32> {
        self.selected
    }

    /// Bounding-box hit test through top-level objects, front to back.
    pub fn hit_test(&self, point: Point) -> Result<Option<u32>, EditorError> {
        if !point.x.is_finite() || !point.y.is_finite() {
            return Err(EditorError::InvalidPoint);
        }
        Ok(self.objects.iter().rev().find_map(|object| {
            let bounds = object.bounds?;
            (point.x >= bounds.left
                && point.x <= bounds.right
                && point.y >= bounds.bottom
                && point.y <= bounds.top)
                .then_some(object.index)
        }))
    }

    /// Returns whether the command changed session state.
    pub fn execute(&mut self, command: EditCommand) -> Result<bool, EditorError> {
        let EditCommand::Select(selected) = command;
        if selected.is_some_and(|index| {
            self.objects
                .binary_search_by_key(&index, |object| object.index)
                .is_err()
        }) {
            return Err(EditorError::InvalidObject);
        }
        if selected == self.selected {
            return Ok(false);
        }
        self.history.truncate(self.cursor);
        self.history.push(HistoryEntry {
            before: EditCommand::Select(self.selected),
            after: command,
        });
        self.selected = selected;
        self.cursor += 1;
        Ok(true)
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.cursor.checked_sub(1) else {
            return false;
        };
        self.cursor = previous;
        let EditCommand::Select(selected) = self.history[previous].before;
        self.selected = selected;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(entry) = self.history.get(self.cursor) else {
            return false;
        };
        let EditCommand::Select(selected) = entry.after;
        self.selected = selected;
        self.cursor += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PageObjectKind, Rect};

    #[test]
    fn history_preserves_redo_until_a_new_change_and_hits_frontmost_object() {
        let object = |index| PageObject {
            index,
            kind: PageObjectKind::Path,
            bounds: Some(Rect {
                left: 0.0,
                bottom: 0.0,
                right: 10.0,
                top: 10.0,
            }),
        };
        let mut session = EditorSession::new(3, vec![object(0), object(5)]).unwrap();
        let hit = session.hit_test(Point { x: 5.0, y: 0.0 }).unwrap();
        assert_eq!(hit, Some(5));
        assert!(session.execute(EditCommand::Select(hit)).unwrap());
        assert!(session.undo());
        assert!(!session.execute(EditCommand::Select(None)).unwrap());
        assert!(session.execute(EditCommand::Select(Some(1))).is_err());
        assert!(session.redo());
        assert_eq!(session.selected(), hit);
        assert!(session.undo());
        assert!(session.execute(EditCommand::Select(Some(0))).unwrap());
        assert!(!session.redo());
        assert_eq!(session.selected(), Some(0));
    }
}
