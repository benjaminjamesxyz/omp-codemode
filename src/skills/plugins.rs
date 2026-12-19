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
    collections::HashSet,
    fs,
    path::{Component, Path, PathBuf},
};

use serde_json::Value;

use super::{expand_tilde, read_json, read_text};

pub(super) struct PluginRoot {
    pub(super) plugin: String,
    pub(super) path: PathBuf,
    id: String,
}

pub(super) struct ExtensionRoot {
    pub(super) path: PathBuf,
    pub(super) name: String,
}

pub(super) fn plugins_dir(agent_dir: Option<&Path>) -> Option<PathBuf> {
    let parent = agent_dir?.parent()?;
    Some(parent.join("plugins"))
}

pub(super) fn project_plugins_dir(project_dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in project_dirs {
        let plugins = dir.join(".omp").join("plugins");
        if plugins.is_dir() {
            return Some(plugins);
        }
    }
    None
}

fn parse_plugin_registry(text: &str) -> Vec<PluginRoot> {
    let mut out = Vec::new();
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return out;
    };
    let Some(plugins) = value.get("plugins").and_then(Value::as_object) else {
        return out;
    };
    for (id, entries) in plugins {
        let Some(at) = id.rfind('@') else {
            continue;
        };
        let plugin = id[..at].to_string();
        let Some(entries) = entries.as_array() else {
            continue;
        };
        for entry in entries {
            let Some(entry) = entry.as_object() else {
                continue;
            };
            if entry.get("enabled").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let Some(install) = entry.get("installPath").and_then(Value::as_str) else {
                continue;
            };
            if install.is_empty() {
                continue;
            }
            out.push(PluginRoot {
                id: id.clone(),
                plugin: plugin.clone(),
                path: PathBuf::from(install),
            });
        }
    }
    out
}

/// Claude marketplace plugin roots. Project entries shadow user entries with
/// the same plugin id.
pub(super) fn claude_plugin_roots(
    project_plugins: Option<&Path>,
    user_plugins: Option<&Path>,
) -> Vec<PluginRoot> {
    let mut project_roots = Vec::new();
    if let Some(dir) = project_plugins
        && let Some(text) = read_text(&dir.join("installed_plugins.json"))
    {
        project_roots = parse_plugin_registry(&text);
    }
    let mut user_roots: Vec<PluginRoot> = Vec::new();
    if let Some(dir) = user_plugins
        && let Some(text) = read_text(&dir.join("installed_plugins.json"))
    {
        for root in parse_plugin_registry(&text) {
            if user_roots
                .iter()
                .any(|existing| existing.id == root.id && existing.path == root.path)
            {
                continue;
            }
            user_roots.push(root);
        }
    }
    let project_ids: HashSet<String> = project_roots.iter().map(|root| root.id.clone()).collect();
    let mut roots = project_roots;
    roots.extend(
        user_roots
            .into_iter()
            .filter(|root| !project_ids.contains(&root.id)),
    );
    roots
}

pub(super) fn claude_plugin_configured_skills(root: &Path) -> Vec<String> {
    let Some(manifest) = read_json(&root.join(".claude-plugin").join("plugin.json")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    match manifest.get("skills") {
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        }
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(value) = item.as_str() {
                    let trimmed = value.trim();
                    if !trimmed.is_empty() {
                        out.push(trimmed.to_string());
                    }
                }
            }
        }
        _ => {}
    }
    out
}

pub(super) fn plugin_child_path(root: &Path, entry: &str) -> Option<PathBuf> {
    let entry = Path::new(entry);
    let joined = if entry.is_absolute() {
        entry.to_path_buf()
    } else {
        root.join(entry)
    };
    let normalized = normalize_lexical(&joined);
    let root_normalized = normalize_lexical(root);
    if normalized.starts_with(&root_normalized) {
        Some(normalized)
    } else {
        None
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Reads the marketplace catalog entry that names this plugin at the catalog
/// root (`source: "./"`). `Some(paths)` means the catalog named skill paths
/// for the root (possibly none), which replaces the shared `skills/` scan.
pub(super) fn marketplace_root_manifest(root: &PluginRoot) -> Option<Vec<String>> {
    for catalog in [
        root.path.join("marketplace.json"),
        root.path.join(".omp-plugin").join("marketplace.json"),
        root.path.join(".claude-plugin").join("marketplace.json"),
    ] {
        let Some(value) = read_json(&catalog) else {
            continue;
        };
        let Some(plugins) = value.get("plugins").and_then(Value::as_array) else {
            continue;
        };
        let Some(entry) = plugins.iter().find(|candidate| {
            candidate.get("name").and_then(Value::as_str) == Some(root.plugin.as_str())
                && candidate.get("source").and_then(Value::as_str) == Some("./")
        }) else {
            continue;
        };
        let paths = match entry.get("skills") {
            Some(Value::String(value)) => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    Vec::new()
                } else {
                    vec![trimmed.to_string()]
                }
            }
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect(),
            _ => Vec::new(),
        };
        return Some(paths);
    }
    None
}

fn project_disabled_plugins(cwd: &Path) -> HashSet<String> {
    let mut disabled = HashSet::new();
    for dir in [cwd.join(".omp"), cwd.join(".pi")] {
        if let Some(value) = read_json(&dir.join("plugin-overrides.json"))
            && let Some(items) = value.get("disabled").and_then(Value::as_array)
        {
            for item in items {
                if let Some(name) = item.as_str() {
                    disabled.insert(name.to_string());
                }
            }
        }
    }
    disabled
}

/// OMP extension package roots: `extensions:` from settings, then enabled
/// npm/link plugins under `<plugins>/node_modules`. Marketplace plugin roots
/// are left to the Claude plugin source.
pub(super) fn extension_roots(
    cwd: &Path,
    home: Option<&Path>,
    configured: &Option<Vec<String>>,
    user_plugins: Option<&Path>,
    project_plugins: Option<&Path>,
    claude_roots: &[PluginRoot],
) -> Vec<ExtensionRoot> {
    let marketplace: HashSet<PathBuf> = claude_roots
        .iter()
        .map(|root| fs::canonicalize(&root.path).unwrap_or_else(|_| root.path.clone()))
        .collect();
    let project_disabled = project_disabled_plugins(cwd);
    let mut out = Vec::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    if let Some(entries) = configured {
        for raw in entries {
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let expanded = expand_tilde(raw, home);
            let path = if expanded.is_absolute() {
                expanded
            } else {
                cwd.join(expanded)
            };
            if !path.is_dir() {
                continue;
            }
            let real = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen_paths.insert(real) {
                continue;
            }
            out.push(ExtensionRoot {
                name: path_name(&path),
                path,
            });
        }
    }
    let mut installed: Vec<(String, PathBuf)> = Vec::new();
    for root in [user_plugins, project_plugins].into_iter().flatten() {
        for (name, path) in installed_plugin_dirs(root, &project_disabled) {
            if let Some(existing) = installed.iter_mut().find(|(item, _)| *item == name) {
                existing.1 = path;
            } else {
                installed.push((name, path));
            }
        }
    }
    for (_, path) in installed {
        let real = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if marketplace.contains(&real) || !seen_paths.insert(real) {
            continue;
        }
        out.push(ExtensionRoot {
            name: path_name(&path),
            path,
        });
    }
    out
}

fn path_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn installed_plugin_dirs(
    plugins_root: &Path,
    project_disabled: &HashSet<String>,
) -> Vec<(String, PathBuf)> {
    let node_modules = plugins_root.join("node_modules");
    if !node_modules.is_dir() {
        return Vec::new();
    }
    let package = read_json(&plugins_root.join("package.json"));
    let has_manifest = package.is_some();
    let deps: Vec<String> = package
        .as_ref()
        .and_then(|pkg| pkg.get("dependencies"))
        .and_then(Value::as_object)
        .map(|deps| deps.keys().cloned().collect())
        .unwrap_or_default();
    let lock = read_json(&plugins_root.join("omp-plugins.lock.json"));
    let mut names = deps.clone();
    if let Some(plugins) = lock.as_ref().and_then(|value| value.get("plugins"))
        && let Some(plugins) = plugins.as_object()
    {
        for name in plugins.keys() {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
    }
    let mut out = Vec::new();
    for name in names {
        let path = node_modules.join(&name);
        if has_manifest && !deps.contains(&name) {
            let is_link = fs::symlink_metadata(&path)
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false);
            if !is_link {
                continue;
            }
        }
        let Some(pkg) = read_json(&path.join("package.json")) else {
            continue;
        };
        let has_omp_manifest = pkg.get("omp").is_some_and(Value::is_object)
            || pkg.get("pi").is_some_and(Value::is_object);
        if !has_omp_manifest {
            continue;
        }
        if let Some(state) = lock
            .as_ref()
            .and_then(|value| value.get("plugins"))
            .and_then(|plugins| plugins.get(&name))
            && state.get("enabled").and_then(Value::as_bool) == Some(false)
        {
            continue;
        }
        if project_disabled.contains(&name) {
            continue;
        }
        out.push((name, path));
    }
    out
}
