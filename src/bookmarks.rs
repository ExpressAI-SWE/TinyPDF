const LIMIT: usize = 1024;

pub(crate) enum Change {
    Added,
    Removed,
    Full,
}

pub(crate) fn normalize(pages: &mut Vec<usize>) {
    pages.sort_unstable();
    pages.dedup();
    pages.truncate(LIMIT);
}

pub(crate) fn toggle(pages: &mut Vec<usize>, page: usize) -> Change {
    match pages.binary_search(&page) {
        Ok(index) => {
            pages.remove(index);
            Change::Removed
        }
        Err(index) if pages.len() < LIMIT => {
            pages.insert(index, page);
            Change::Added
        }
        Err(_) => Change::Full,
    }
}
