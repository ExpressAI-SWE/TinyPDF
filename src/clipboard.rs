use std::path::Path;

pub(crate) fn copy_text(
    clipboard: &mut Option<arboard::Clipboard>,
    text: String,
) -> Result<(), arboard::Error> {
    if let Some(clipboard) = clipboard {
        return clipboard.set_text(text);
    }
    let mut handle = arboard::Clipboard::new()?;
    handle.set_text(text)?;
    *clipboard = Some(handle);
    Ok(())
}

pub(crate) fn path_text(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    #[cfg(windows)]
    {
        // Windows canonicalization adds a verbatim prefix. Ordinary drive
        // paths and UNC paths are easier to paste into other applications.
        if let Some(network) = text.strip_prefix(r"\\?\UNC\") {
            return Some(format!(r"\\{network}"));
        }
        if let Some(drive) = text.strip_prefix(r"\\?\")
            && drive.as_bytes().get(1) == Some(&b':')
        {
            return Some(drive.to_owned());
        }
    }
    Some(text.to_owned())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn copies_canonical_drive_and_network_paths_in_pasteable_form() {
        assert_eq!(
            path_text(Path::new(r"\\?\C:\Books\guide.pdf")).as_deref(),
            Some(r"C:\Books\guide.pdf")
        );
        assert_eq!(
            path_text(Path::new(r"\\?\UNC\server\share\guide.pdf")).as_deref(),
            Some(r"\\server\share\guide.pdf")
        );
    }
}
