use std::sync::LazyLock;

use regex::Regex;

use crate::python_lines;

const CLOSING_QUESTIONS: [&str; 9] = [
    "anything else",
    "any other",
    "all good",
    "need anything else",
    "want anything else",
    "anything you want",
    "anything you'd like",
    "anything else you want",
    "anything else you'd like",
];
const QUESTION_STARTS: [&str; 9] = [
    "which ",
    "what ",
    "where ",
    "when ",
    "who ",
    "why ",
    "how ",
    "can you ",
    "could you ",
];
const REQUEST_STARTS: [&str; 8] = [
    "please confirm",
    "please choose",
    "choose ",
    "need me to ",
    "want me to ",
    "should i ",
    "should we ",
    "do you want me to ",
];
const STATUS_STARTS: [&str; 4] = ["* cogitated ", "* recap:", "※ recap:", "recap:"];
const PAST_TENSE_ENDS: &str = "았었했였됐왔갔났졌";

macro_rules! pattern {
    ($name:ident, $text:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).unwrap());
    };
}

pattern!(CODE_BLOCK, r"(?s)```.*?```");
pattern!(INLINE_CODE, r"`[^`\n]*`");
pattern!(
    EMBEDDED_REQUEST,
    r"(?:^|[.!?]\s+)(?:want me to|need me to|should i|should we|do you want me to)\b"
);
pattern!(
    KOREAN_CLOSING,
    r"(?:더 필요한|다른 도움이|추가로 궁금한|더 도와드릴)[^.!?？]{0,40}(?:있|필요하)[^.!?？]{0,40}[?？]\W{0,9}$"
);
pattern!(KOREAN_REQUEST, r"까요[?？][*_)]*(?:\s|$)");

pub fn without_code_blocks(text: &str) -> String {
    CODE_BLOCK.replace_all(text, "").into_owned()
}

fn starts_with_any(text: &str, starts: &[&str]) -> bool {
    starts.iter().any(|start| text.starts_with(start))
}

fn is_past_tense(before: &str) -> bool {
    before
        .strip_suffix('을')
        .and_then(|before| before.chars().next_back())
        .is_some_and(|last| PAST_TENSE_ENDS.contains(last))
}

fn is_korean_question(line: &str) -> bool {
    let line = KOREAN_CLOSING.replace_all(line, "");
    let last = line.trim_end_matches([' ', '*', '_', '~', ')', ']', '"', '\'']);
    if last.ends_with(['?', '？']) {
        return line.chars().any(|letter| ('가'..='힣').contains(&letter));
    }
    KOREAN_REQUEST
        .find_iter(&line)
        .map(|found| &line[..found.start()])
        .find(|before| !is_past_tense(before))
        .is_some_and(|before| !before.contains("왜 "))
}

fn is_question(line: &str) -> bool {
    let lower = line.to_lowercase();
    if line.ends_with(':') || starts_with_any(&lower, &CLOSING_QUESTIONS) {
        return false;
    }
    EMBEDDED_REQUEST.is_match(&lower)
        || starts_with_any(&lower, &REQUEST_STARTS)
        || (line.ends_with('?') && starts_with_any(&lower, &QUESTION_STARTS))
}

pub fn asks_question(message: &str) -> bool {
    let text = without_code_blocks(message);
    let text = INLINE_CODE.replace_all(&text, "");
    let lines: Vec<&str> = python_lines(&text)
        .into_iter()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.last().is_some_and(|line| is_korean_question(line)) {
        return true;
    }
    lines
        .iter()
        .rev()
        .take(8)
        .filter(|line| !starts_with_any(&line.to_lowercase(), &STATUS_STARTS))
        .any(|line| is_question(line))
}
