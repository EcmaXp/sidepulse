use std::collections::BTreeMap;

use sidepulse_core::python_lines;

pub const STATUS_FILE_NAME: &str = "STATUS.TXT";
pub const MAX_STATUS_BYTES: usize = 65536;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    Dot,
    Pro,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusFile {
    fields: BTreeMap<String, String>,
}

impl StatusFile {
    pub fn parse(data: &[u8]) -> Self {
        let text = String::from_utf8_lossy(data).replace('\0', "");
        let fields = python_lines(&text)
            .into_iter()
            .filter_map(|line| {
                let (name, value) = line.trim().split_once(char::is_whitespace)?;
                Some((name.to_owned(), value.trim_start().to_owned()))
            })
            .collect();
        Self { fields }
    }

    fn field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).map(String::as_str)
    }

    pub fn serial(&self) -> &str {
        self.field("serial").unwrap_or("unassigned")
    }

    pub fn model(&self, volume_name: &str) -> Option<Model> {
        let name: String = volume_name
            .to_lowercase()
            .chars()
            .filter(|letter| letter.is_alphanumeric())
            .collect();
        if self.field("app_version").is_some() || name.contains("pulsedot") {
            Some(Model::Dot)
        } else if self.field("release_version").is_some() || name.contains("sidepulse") {
            Some(Model::Pro)
        } else {
            None
        }
    }

    pub fn version(&self, model: Option<Model>) -> &str {
        let name = match model {
            Some(Model::Dot) => "app_version",
            Some(Model::Pro) | None => "release_version",
        };
        self.field(name).unwrap_or("unknown")
    }

    pub fn read_only_model(&self) -> Result<Model, String> {
        let dot = self.field("app_version");
        let pro = self
            .field("release_version")
            .filter(|_| self.field("firmware_version").is_some());
        let (model, version) = match (dot, pro) {
            (Some(version), None) => (Model::Dot, version),
            (None, Some(version)) => (Model::Pro, version),
            _ => {
                return Err("Cannot identify SidePulse model and firmware from STATUS.TXT.".into());
            }
        };
        if can_write_read_only(version) {
            Ok(model)
        } else {
            Err(format!(
                "Read-only control requires SidePulse firmware 1.1 or newer; {model:?} reports {version}."
            ))
        }
    }
}

fn can_write_read_only(version: &str) -> bool {
    let version = version.strip_prefix('v').unwrap_or(version);
    let (version, build) = match version.split_once('+') {
        Some((version, build)) => (version, Some(build)),
        None => (version, None),
    };
    let (numbers, pre_release) = match version.split_once('-') {
        Some((numbers, pre_release)) => (numbers, Some(pre_release)),
        None => (version, None),
    };
    let is_text = |text: Option<&str>| {
        text.is_none_or(|text| !text.is_empty() && !text.contains(char::is_whitespace))
    };
    let parts: Option<Vec<u64>> = numbers
        .split('.')
        .map(|part| {
            let is_number = !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
            is_number.then(|| part.parse().unwrap_or(u64::MAX))
        })
        .collect();
    let Some(parts) = parts.filter(|parts| matches!(parts.len(), 2 | 3)) else {
        return false;
    };
    let number = (parts[0], parts[1], parts.get(2).copied().unwrap_or(0));
    is_text(build)
        && is_text(pre_release)
        && (number > (1, 1, 0) || (number == (1, 1, 0) && pre_release.is_none()))
}
