use std::{
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr, slice,
};
use tinypdf_module_abi::editor as abi;

use crate::{EditCommand, EditorError, EditorSession, PageObject, PageObjectKind, Point, Rect};

#[unsafe(no_mangle)]
pub extern "C" fn tinypdf_editor_abi() -> u32 {
    abi::VERSION
}

#[unsafe(no_mangle)]
pub extern "C" fn tinypdf_editor_capabilities() -> u32 {
    abi::SELECTION | abi::HISTORY
}

fn guarded(operation: impl FnOnce() -> Result<(), EditorError>) -> i32 {
    match catch_unwind(AssertUnwindSafe(operation)) {
        Ok(Ok(())) => abi::OK,
        Ok(Err(_)) => abi::INVALID,
        Err(payload) => {
            std::mem::forget(payload);
            abi::PANICKED
        }
    }
}

// Callers must supply valid, aligned memory for count objects and the output
// handle. Input is borrowed for the call. Only this module frees the session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tinypdf_editor_open(
    page: u32,
    objects: *const abi::Object,
    count: u32,
    output: *mut *mut c_void,
) -> i32 {
    if output.is_null()
        || (count != 0 && objects.is_null())
        || count as usize > isize::MAX as usize / size_of::<abi::Object>()
    {
        return abi::INVALID;
    }
    unsafe { output.write(ptr::null_mut()) };
    guarded(|| {
        let input = if count == 0 {
            &[]
        } else {
            unsafe { slice::from_raw_parts(objects, count as usize) }
        };
        let objects = input
            .iter()
            .map(page_object)
            .collect::<Result<Vec<_>, _>>()?;
        let session = EditorSession::new(page, objects)?;
        unsafe { output.write(Box::into_raw(Box::new(session)).cast()) };
        Ok(())
    })
}

fn page_object(object: &abi::Object) -> Result<PageObject, EditorError> {
    let [left, bottom, right, top] = object.bounds;
    let bounds = match object.has_bounds {
        0 => None,
        1 if object.bounds.into_iter().all(f32::is_finite) && left < right && bottom < top => {
            Some(Rect {
                left,
                bottom,
                right,
                top,
            })
        }
        _ => return Err(EditorError::InvalidObject),
    };
    let kind = match object.kind {
        abi::TEXT => PageObjectKind::Text,
        abi::PATH => PageObjectKind::Path,
        abi::IMAGE => PageObjectKind::Image,
        abi::SHADING => PageObjectKind::Shading,
        abi::FORM => PageObjectKind::Form,
        abi::UNKNOWN => PageObjectKind::Unknown,
        _ => return Err(EditorError::InvalidObject),
    };
    Ok(PageObject {
        index: object.index,
        kind,
        bounds,
    })
}

// Session must be a live handle returned by open, exclusively borrowed for
// the call. Output must point to writable memory disjoint from the session.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tinypdf_editor_command(
    session: *mut c_void,
    command: u32,
    index: u32,
    output: *mut u32,
) -> i32 {
    if session.is_null() || output.is_null() {
        return abi::INVALID;
    }
    guarded(|| {
        let session = unsafe { &mut *session.cast::<EditorSession>() };
        match command {
            abi::SELECT => {
                session.execute(EditCommand::Select(
                    (index != abi::NO_SELECTION).then_some(index),
                ))?;
            }
            abi::UNDO => {
                session.undo();
            }
            abi::REDO => {
                session.redo();
            }
            _ => return Err(EditorError::InvalidObject),
        }
        unsafe { output.write(session.selected().unwrap_or(abi::NO_SELECTION)) };
        Ok(())
    })
}

// Uses the same handle and output contract as command.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tinypdf_editor_hit_test(
    session: *const c_void,
    x: f32,
    y: f32,
    output: *mut u32,
) -> i32 {
    if session.is_null() || output.is_null() {
        return abi::INVALID;
    }
    guarded(|| {
        let session = unsafe { &*session.cast::<EditorSession>() };
        let hit = session.hit_test(Point { x, y })?;
        unsafe { output.write(hit.unwrap_or(abi::NO_SELECTION)) };
        Ok(())
    })
}

// Consumes a live handle once. No calls may be in progress on the handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tinypdf_editor_close(session: *mut c_void) -> i32 {
    if session.is_null() {
        return abi::INVALID;
    }
    guarded(|| {
        drop(unsafe { Box::from_raw(session.cast::<EditorSession>()) });
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_session_copies_objects_and_runs_selection_commands() {
        let open: abi::Open = tinypdf_editor_open;
        let command: abi::Command = tinypdf_editor_command;
        let hit_test: abi::HitTest = tinypdf_editor_hit_test;
        let close: abi::Close = tinypdf_editor_close;
        let mut session = ptr::null_mut();
        let mut index = 0;
        unsafe {
            let object = abi::Object {
                index: 3,
                kind: abi::TEXT,
                has_bounds: 1,
                bounds: [0.0, 0.0, 2.0, 2.0],
            };
            assert_eq!(open(0, ptr::null(), 1, &mut session), abi::INVALID);
            assert_eq!(open(0, &object, 1, &mut session), abi::OK);
            assert_eq!(hit_test(session, 1.0, 1.0, &mut index), abi::OK);
            assert_eq!(index, 3);
            assert_eq!(command(session, abi::SELECT, index, &mut index), abi::OK);
            assert_eq!(index, 3);
            assert_eq!(command(session, abi::UNDO, 0, &mut index), abi::OK);
            assert_eq!(index, abi::NO_SELECTION);
            assert_eq!(command(session, abi::REDO, 0, &mut index), abi::OK);
            assert_eq!(index, 3);
            assert_eq!(close(session), abi::OK);
        }
    }
}
