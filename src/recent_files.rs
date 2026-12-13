use std::path::Path;

pub(crate) fn title(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn labels<'a>(paths: impl Iterator<Item = &'a Path>) -> Vec<String> {
    let entries: Vec<_> = paths.map(|path| (path, title(path))).collect();
    entries
        .iter()
        .map(|(path, name)| {
            if entries.iter().filter(|(_, other)| other == name).count() > 1 {
                path.display().to_string()
            } else {
                name.clone()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_disambiguate_duplicates_without_reordering() {
        let paths = ["a/report.pdf", "notes.pdf", "b/report.pdf"];
        assert_eq!(labels(paths.into_iter().map(Path::new)), paths);
    }
}
