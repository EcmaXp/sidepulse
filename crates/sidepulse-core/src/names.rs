use std::path::{Component, Path};

use crate::casefolded;

pub fn collapsed(text: &str) -> String {
    casefolded(text)
        .replace(['_', '-'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn truncate_text(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_owned();
    }
    let trimmed: String = chars[..max_chars - 1].iter().collect();
    let mut trimmed: Vec<char> = trimmed.trim_end().chars().collect();
    let boundary = trimmed
        .iter()
        .rposition(|ch| matches!(ch, ' ' | ',' | ';'))
        .filter(|boundary| *boundary >= max_chars / 2);
    if let Some(boundary) = boundary {
        trimmed.truncate(boundary);
    }
    let trimmed: String = trimmed.into_iter().collect();
    format!("{}...", trimmed.trim_end())
}

pub fn display_name(
    project: Option<&str>,
    title: Option<&str>,
    short_id: &str,
    fallback: &str,
) -> String {
    let suffix = if short_id.is_empty() {
        String::new()
    } else {
        format!(" ({short_id})")
    };
    let name = match (project, title) {
        (Some(project), Some(title)) if collapsed(project) != collapsed(title) => {
            format!("{project}: {title}{suffix}")
        }
        (_, Some(title)) => format!("{title}{suffix}"),
        (Some(project), None) => format!("{project}{suffix}"),
        (None, None) => return fallback.to_owned(),
    };
    truncate_text(&name, 96)
}

fn last_name(path: &Path) -> Option<&str> {
    match path.components().next_back()? {
        Component::Normal(name) => name.to_str(),
        Component::ParentDir => Some(".."),
        _ => None,
    }
}

pub fn project_name(cwd: &str) -> Option<String> {
    if cwd.is_empty() {
        return None;
    }
    let path = Path::new(cwd);
    for candidate in path.ancestors() {
        let folder = if candidate.as_os_str().is_empty() {
            Path::new(".")
        } else {
            candidate
        };
        if folder.join(".git").exists() {
            let name = last_name(folder).map(str::to_owned);
            return Some(name.unwrap_or_else(|| folder.display().to_string()));
        }
    }
    Some(last_name(path).unwrap_or(cwd).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_name_ends_at_a_word_in_its_second_half() {
        assert_eq!(truncate_text("short", 10), "short");
        assert_eq!(truncate_text("alpha beta gamma", 12), "alpha beta...");
        assert_eq!(
            truncate_text("a verylongwordwithoutend", 12),
            "a verylongw..."
        );
    }

    #[test]
    fn a_project_that_equals_the_title_is_named_once() {
        assert_eq!(
            display_name(Some("my-app"), Some("My app"), "", ""),
            "My app"
        );
        assert_eq!(
            display_name(Some("app"), Some("Fix it"), "12345678", ""),
            "app: Fix it (12345678)"
        );
        assert_eq!(
            display_name(Some("Straße"), Some("STRASSE"), "", ""),
            "STRASSE"
        );
        assert_eq!(display_name(None, None, "12345678", "fallback"), "fallback");
    }

    #[test]
    fn a_project_is_the_nearest_folder_with_a_repository() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("project/src/deep");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(project_name(nested.to_str().unwrap()).unwrap(), "deep");
        std::fs::create_dir(root.path().join("project/.git")).unwrap();
        assert_eq!(project_name(nested.to_str().unwrap()).unwrap(), "project");
        assert_eq!(project_name(""), None);
        assert_eq!(project_name("/").unwrap(), "/");
    }
}
