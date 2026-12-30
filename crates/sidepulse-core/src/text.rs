use chrono::{DateTime, Timelike, Utc};

pub fn python_time(time: DateTime<Utc>) -> String {
    let format = if time.nanosecond() / 1000 == 0 {
        "%Y-%m-%dT%H:%M:%S+00:00"
    } else {
        "%Y-%m-%dT%H:%M:%S%.6f+00:00"
    };
    time.format(format).to_string()
}

pub fn python_round(value: f64, digits: usize) -> f64 {
    format!("{value:.digits$}").parse().unwrap_or(value)
}

pub fn casefolded(text: &str) -> String {
    text.to_lowercase().replace('ß', "ss")
}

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
    fn a_time_shows_its_fraction_only_when_it_has_one() {
        let whole = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        assert_eq!(python_time(whole), "2023-11-14T22:13:20+00:00");
        let part = DateTime::from_timestamp(1_700_000_000, 12_000_000).unwrap();
        assert_eq!(python_time(part), "2023-11-14T22:13:20.012000+00:00");
    }

    #[test]
    fn a_half_rounds_by_the_exact_value_of_the_float() {
        assert_eq!(python_round(0.0625, 3), 0.062);
        assert_eq!(python_round(1.0005, 3), 1.0);
        assert_eq!(python_round(2.0015, 3), 2.002);
    }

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
