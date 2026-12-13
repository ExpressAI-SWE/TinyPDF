use std::ops::Range;

pub(crate) fn page_range(value: &str, count: u32, preview: u32) -> Option<Range<u32>> {
    let value = value.trim();
    if value.is_empty() {
        return Some(0..count);
    }
    if value.eq_ignore_ascii_case("current") {
        return (preview < count).then(|| preview..preview + 1);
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
        assert_eq!(page_range("", 7, 3), Some(0..7));
        assert_eq!(page_range("2", 7, 3), Some(1..2));
        assert_eq!(page_range(" 2 - 5 ", 7, 3), Some(1..5));
        assert_eq!(page_range("2–5", 7, 3), Some(1..5));
        assert_eq!(page_range(" Current ", 7, 3), Some(3..4));
        assert_eq!(page_range("current", 7, 7), None);
        for value in ["8", "4-2", "0", "1-", "1-3-5", "abc"] {
            assert_eq!(page_range(value, 7, 3), None);
        }
    }
}
