pub(crate) fn parse(input: &str, page_count: usize) -> Option<usize> {
    let input = input.trim();
    if !input.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let index = input.parse::<usize>().ok()?.checked_sub(1)?;
    (index < page_count).then_some(index)
}

#[cfg(test)]
mod tests {
    #[test]
    fn accepts_only_whole_page_numbers_inside_the_document() {
        assert_eq!(super::parse(" 002 ", 2), Some(1));
        for input in [
            "",
            "0",
            "3",
            "-1",
            "+1",
            "1.5",
            "1e0",
            "999999999999999999999999",
        ] {
            assert_eq!(super::parse(input, 2), None, "{input}");
        }
        assert_eq!(super::parse("1", 0), None);
    }
}
