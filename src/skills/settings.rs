// Code Mode MCP server for omp.
// Copyright (C) 2026 Benjamin James
//
// This program is free software; you can redistribute it and/or modify it
// under the terms of the GNU General Public License version 2 as published by
// the Free Software Foundation.
//
// This program is distributed in the hope that it will be useful, but WITHOUT
// ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or
// FITNESS FOR A PARTICULAR PURPOSE. See the GNU General Public License for
// more details.
//
// You should have received a copy of the GNU General Public License along
// with this program. If not, see <https://www.gnu.org/licenses/>.
use std::path::Path;

use serde_json::Value;

use super::{read_json, read_text};

/// Reads a string-array setting from omp's project and user config files.
/// Project `config.yml` and `settings.json` win over the user files. A present
/// user `config.yml`/`config.yaml` suppresses the legacy `settings.json`.
pub(super) fn read_setting(
    cwd: &Path,
    agent_dir: Option<&Path>,
    path: &[&str],
) -> Option<Vec<String>> {
    let project_dir = cwd.join(".omp");
    if let Some(text) = read_text(&project_dir.join("config.yml"))
        && let Some(values) = yaml_setting(&text, path)
    {
        return Some(values);
    }
    if let Some(value) = read_json(&project_dir.join("settings.json"))
        && let Some(values) = json_setting(&value, path)
    {
        return Some(values);
    }
    let agent_dir = agent_dir?;
    let mut user_yaml_exists = false;
    for filename in ["config.yml", "config.yaml"] {
        if let Some(text) = read_text(&agent_dir.join(filename)) {
            user_yaml_exists = true;
            if let Some(values) = yaml_setting(&text, path) {
                return Some(values);
            }
            break;
        }
    }
    if !user_yaml_exists
        && let Some(value) = read_json(&agent_dir.join("settings.json"))
        && let Some(values) = json_setting(&value, path)
    {
        return Some(values);
    }
    None
}

fn json_setting(value: &Value, path: &[&str]) -> Option<Vec<String>> {
    let mut current = value;
    let mut found = true;
    for segment in path {
        if let Some(next) = current.get(*segment) {
            current = next;
        } else {
            found = false;
            break;
        }
    }
    if !found {
        let dotted = path.join(".");
        if let Some(next) = value.get(&dotted) {
            current = next;
            found = true;
        }
    }
    if !found {
        return None;
    }
    let items = current.as_array()?;
    Some(
        items
            .iter()
            .filter_map(Value::as_str)
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// Extracts a string list from a small YAML subset: nested keys with block
/// lists, inline `[a, b]` lists, and dotted keys.
fn yaml_setting(text: &str, path: &[&str]) -> Option<Vec<String>> {
    let target = path.join(".");
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut found: Option<Vec<String>> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        if trimmed == "-" || trimmed.starts_with("- ") {
            let key_path: Vec<&str> = stack.iter().map(|(_, key)| key.as_str()).collect();
            if key_path.join(".") == target {
                let item = yaml_unquote(trimmed[1..].trim());
                if !item.is_empty() {
                    found.get_or_insert_with(Vec::new).push(item);
                }
            }
            continue;
        }
        while stack.last().is_some_and(|(level, _)| *level >= indent) {
            stack.pop();
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key = yaml_unquote(key.trim());
        let value = value.trim();
        let mut full: Vec<&str> = stack.iter().map(|(_, key)| key.as_str()).collect();
        full.push(key.as_str());
        let is_target = full.join(".") == target;
        if value.is_empty() {
            stack.push((indent, key));
        } else if is_target && value.starts_with('[') && value.ends_with(']') {
            found = Some(parse_inline_list(&value[1..value.len() - 1]));
        }
    }
    found
}

fn yaml_unquote(value: &str) -> String {
    let value = value.trim();
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        if (bytes[0] == b'"' && bytes[value.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[value.len() - 1] == b'\'')
        {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

fn parse_inline_list(inner: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in inner.chars() {
        match quote {
            Some(open) => {
                if ch == open {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                } else if ch == ',' {
                    items.push(current.trim().to_string());
                    current.clear();
                } else {
                    current.push(ch);
                }
            }
        }
    }
    items.push(current.trim().to_string());
    items.into_iter().filter(|item| !item.is_empty()).collect()
}
