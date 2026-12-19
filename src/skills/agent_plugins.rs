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
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;

use super::{Candidate, RootSpec, parse_frontmatter};

/// How a plugin root's root `plugin.json` classifies it under the Agent Plugins standard.
pub(super) enum AgentPluginClass {
    None,
    Standard { name: String, real_root: PathBuf },
    Invalid,
}

pub(super) fn agent_plugin_specs(
    specs: &mut Vec<RootSpec>,
    seen: &mut HashSet<PathBuf>,
    classes: &[AgentPluginClass],
) {
    for class in classes {
        let AgentPluginClass::Standard { name, real_root } = class else {
            continue;
        };
        if !seen.insert(real_root.clone()) {
            continue;
        }
        specs.push(RootSpec {
            path: real_root.clone(),
            provider: "agent-plugins",
            plugin_name: Some(name.clone()),
            include_self: false,
            only_self: false,
            custom: false,
            standard: true,
        });
    }
}

const AGENT_PLUGIN_SCHEMA_PREFIX: &str = "https://agent-plugins.org/schemas/";
const AGENT_PLUGIN_MANIFEST_SCHEMA: &str =
    "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json";

/// Classifies a plugin root by its root `plugin.json` against the Agent
/// Plugins 1.0.0 standard, mirroring omp's `classifyAgentPluginRoot` and
/// `parseAgentPluginManifest`.
pub(super) fn classify_agent_plugin_root(root_path: &Path) -> AgentPluginClass {
    let Ok(real_root) = fs::canonicalize(root_path) else {
        return AgentPluginClass::None;
    };
    if !real_root.is_dir() {
        return AgentPluginClass::None;
    }
    let manifest_path = real_root.join("plugin.json");
    if fs::symlink_metadata(&manifest_path).is_err() {
        return AgentPluginClass::None;
    }
    let Ok(real_manifest) = fs::canonicalize(&manifest_path) else {
        return AgentPluginClass::None;
    };
    if !real_manifest.starts_with(&real_root) {
        return AgentPluginClass::Invalid;
    }
    let Ok(raw) = fs::read_to_string(&real_manifest) else {
        return AgentPluginClass::None;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return AgentPluginClass::None;
    };
    let Some(object) = parsed.as_object() else {
        return AgentPluginClass::None;
    };
    let Some(schema) = object.get("$schema").and_then(Value::as_str) else {
        return AgentPluginClass::None;
    };
    if !schema.starts_with(AGENT_PLUGIN_SCHEMA_PREFIX) {
        return AgentPluginClass::None;
    }
    if schema != AGENT_PLUGIN_MANIFEST_SCHEMA {
        return AgentPluginClass::Invalid;
    }
    let Some(name) = object.get("name").and_then(Value::as_str) else {
        return AgentPluginClass::Invalid;
    };
    if !is_valid_agent_plugin_name(name) {
        return AgentPluginClass::Invalid;
    }
    for field in [
        "version",
        "description",
        "homepage",
        "repository",
        "license",
    ] {
        if let Some(value) = object.get(field)
            && !value.is_string()
        {
            return AgentPluginClass::Invalid;
        }
    }
    if let Some(keywords) = object.get("keywords") {
        let valid = keywords
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_string));
        if !valid {
            return AgentPluginClass::Invalid;
        }
    }
    if let Some(author) = object.get("author") {
        let Some(author) = author.as_object() else {
            return AgentPluginClass::Invalid;
        };
        for (key, value) in author {
            if !matches!(key.as_str(), "name" | "email" | "url") || !value.is_string() {
                return AgentPluginClass::Invalid;
            }
        }
    }
    // Unknown top-level fields and non-object `extensions` are only warnings.
    AgentPluginClass::Standard {
        name: name.to_string(),
        real_root,
    }
}

fn is_valid_agent_plugin_name(name: &str) -> bool {
    if name.is_empty() || name.chars().count() > 64 {
        return false;
    }
    if name.contains("--") || name.contains("..") {
        return false;
    }
    let first = name.chars().next().unwrap_or_default();
    let last = name.chars().last().unwrap_or_default();
    let edge = |ch: char| ch.is_ascii_lowercase() || ch.is_ascii_digit();
    if !edge(first) || !edge(last) {
        return false;
    }
    name.chars()
        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '.' || ch == '-')
}

/// Scans the fixed `skills/<name>/SKILL.md` layout of an Agent Plugins
/// standard package. Skills must pass the closed Agent Skills frontmatter
/// schema, and the skill folder name is the skill name.
pub(super) fn scan_agent_plugin_root(real_root: &Path) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    let Ok(real_skills) = fs::canonicalize(real_root.join("skills")) else {
        return candidates;
    };
    if !real_skills.starts_with(real_root) || !real_skills.is_dir() {
        return candidates;
    }
    let Ok(entries) = fs::read_dir(&real_skills) else {
        return candidates;
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| {
            entry
                .file_type()
                .map(|kind| kind.is_dir() || kind.is_symlink())
                .unwrap_or(false)
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    for dir_name in names {
        let skill_md = real_skills.join(&dir_name).join("SKILL.md");
        let Ok(real_md) = fs::canonicalize(&skill_md) else {
            continue;
        };
        if !real_md.starts_with(real_root) {
            continue;
        }
        if !fs::metadata(&real_md)
            .map(|meta| meta.is_file())
            .unwrap_or(false)
        {
            continue;
        }
        let Ok(text) = fs::read_to_string(&real_md) else {
            continue;
        };
        let frontmatter = parse_frontmatter(&text);
        if validate_agent_skill_frontmatter(&frontmatter, &dir_name).is_some() {
            continue;
        }
        let description = frontmatter
            .get("description")
            .map(|value| value.trim().to_string())
            .unwrap_or_default();
        let base_dir = real_md
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| real_root.to_path_buf());
        candidates.push(Candidate {
            raw_name: dir_name,
            description,
            file_path: real_md,
            base_dir,
            content: text,
        });
    }
    candidates.sort_by(|a, b| {
        a.raw_name
            .to_lowercase()
            .cmp(&b.raw_name.to_lowercase())
            .then_with(|| a.raw_name.cmp(&b.raw_name))
            .then_with(|| a.file_path.cmp(&b.file_path))
    });
    candidates
}

/// Validates frontmatter with the closed Agent Skills field set (omp's
/// `validateAgentSkillFrontmatter`). Unknown fields such as `enabled` reject
/// the skill, and `name` must match the skill folder.
fn validate_agent_skill_frontmatter(
    frontmatter: &HashMap<String, String>,
    dir_name: &str,
) -> Option<String> {
    const ALLOWED: [&str; 6] = [
        "name",
        "description",
        "license",
        "allowed-tools",
        "metadata",
        "compatibility",
    ];
    for key in frontmatter.keys() {
        if !ALLOWED.contains(&key.as_str()) {
            return Some(format!("unexpected frontmatter field \"{key}\""));
        }
    }
    let name = frontmatter
        .get("name")
        .map(|value| value.trim())
        .unwrap_or("");
    if name.is_empty() {
        return Some("missing required \"name\"".to_string());
    }
    if name.chars().count() > 64 {
        return Some("\"name\" exceeds 64 characters".to_string());
    }
    if name != name.to_lowercase() {
        return Some("\"name\" must be lowercase".to_string());
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Some("\"name\" cannot start or end with a hyphen".to_string());
    }
    if name.contains("--") {
        return Some("\"name\" cannot contain consecutive hyphens".to_string());
    }
    if !name.chars().all(|ch| ch.is_alphanumeric() || ch == '-') {
        return Some("invalid \"name\"".to_string());
    }
    if name != dir_name {
        return Some("\"name\" does not match the skill folder".to_string());
    }
    let description = frontmatter
        .get("description")
        .map(|value| value.trim())
        .unwrap_or("");
    if description.is_empty() {
        return Some("missing required \"description\"".to_string());
    }
    if frontmatter
        .get("description")
        .is_some_and(|value| value.chars().count() > 1024)
    {
        return Some("\"description\" exceeds 1024 characters".to_string());
    }
    if frontmatter
        .get("compatibility")
        .is_some_and(|value| value.chars().count() > 500)
    {
        return Some("\"compatibility\" exceeds 500 characters".to_string());
    }
    None
}
