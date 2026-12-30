fn is_line_break(ch: char) -> bool {
    matches!(
        ch,
        '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

pub fn python_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = text;
    while let Some(end) = rest.find(is_line_break) {
        lines.push(&rest[..end]);
        let after = &rest[end..];
        let width = if after.starts_with("\r\n") {
            2
        } else {
            after.chars().next().map_or(0, char::len_utf8)
        };
        rest = &after[width..];
    }
    if !rest.is_empty() {
        lines.push(rest);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_break_of_python_ends_a_line() {
        assert_eq!(
            python_lines("a\nb\rc\r\nd\u{b}e\u{c}f\u{1c}g\u{1e}h\u{85}i\u{2028}j\u{2029}k"),
            ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"]
        );
    }

    #[test]
    fn a_final_break_adds_no_line_and_empty_lines_stay() {
        assert_eq!(python_lines("a\n\n\rb\n"), ["a", "", "", "b"]);
        assert!(python_lines("").is_empty());
    }
}
