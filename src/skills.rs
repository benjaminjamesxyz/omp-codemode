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
    ffi::OsString,
    fs,
    path::{Component, Path, PathBuf},
};

use serde_json::Value;

mod agent_plugins;
mod plugins;
mod settings;
#[cfg(test)]
mod tests;

use agent_plugins::{
    AgentPluginClass, agent_plugin_specs, classify_agent_plugin_root, scan_agent_plugin_root,
};
use plugins::{
    claude_plugin_configured_skills, claude_plugin_roots, extension_roots,
    marketplace_root_manifest, plugin_child_path, plugins_dir, project_plugins_dir,
};
use settings::read_setting;

/// One omp skill found on disk (`<root>/<dir>/SKILL.md`).
pub struct Skill {
    pub name: String,
    pub description: String,
    pub file_path: PathBuf,
    pub base_dir: PathBuf,
}

/// A skill candidate before name-collision resolution.
struct Candidate {
    raw_name: String,
    description: String,
    file_path: PathBuf,
    base_dir: PathBuf,
    content: String,
}

/// A directory of skills and the omp provider that owns it.
struct RootSpec {
    path: PathBuf,
    provider: &'static str,
    plugin_name: Option<String>,
    include_self: bool,
    only_self: bool,
    custom: bool,
    /// True for an Agent Plugins standard package root.
    standard: bool,
}

/// A skill admitted under a registered name, used for collision resolution.
struct Slot {
    skill: Skill,
    raw_name: String,
    content: String,
    namespace: String,
    custom: bool,
}

fn ancestors(cwd: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut current = Some(cwd);
    while let Some(dir) = current {
        if home == Some(dir) {
            break;
        }
        out.push(dir.to_path_buf());
        current = dir.parent();
    }
    out
}

fn read_text(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn read_json(path: &Path) -> Option<Value> {
    read_text(path).and_then(|text| serde_json::from_str(&text).ok())
}

fn expand_tilde(raw: &str, home: Option<&Path>) -> PathBuf {
    if raw == "~"
        && let Some(home) = home
    {
        return home.to_path_buf();
    }
    if let (Some(rest), Some(home)) = (
        raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")),
        home,
    ) {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

/// Finds omp skills from the same places omp reads, highest priority first:
/// 1. native: `.omp/skills` in the working directory and its ancestors, then `<agent dir>/skills`
/// 2. omp extension packages: `extensions:` from settings and installed plugins (`<plugins>/node_modules`)
/// 3. Claude: `.claude/skills` in the working directory and its ancestors
/// 4. Agent Plugins standard packages from the Claude plugin registries and omp extension packages
/// 5. Claude marketplace plugins: `installed_plugins.json` (project, then user), including
///    `marketplace.json` root `skills` paths
/// 6. Agents: `.agent/skills` and `.agents/skills` (project and home)
/// 7. Codex: `.codex/skills` (project)
/// 8. OpenCode: `.opencode/skills` (project)
/// 9. custom: `skills.customDirectories` from settings (highest priority on name collisions)
/// 10. managed: `<agent dir>/managed-skills`
///
/// A skill needs a `description` in its frontmatter; `enabled: false` hides it.
/// The first skill with a name keeps the bare name. A later skill with the
/// same name is dropped when its content is identical, or gets a namespaced
/// name `<owner>/<name>` (for example `claude/demo`) when the content differs,
/// matching omp's collision rule. A custom-directory skill always takes the
/// bare name and moves the earlier bare holder to its own namespace.
pub fn discover(cwd: &Path) -> Vec<Skill> {
    let home = crate::config::home_dir();
    let agent_dir = crate::config::agent_dir();
    discover_with(cwd, home.as_deref(), agent_dir.as_deref())
}

fn discover_with(cwd: &Path, home: Option<&Path>, agent_dir: Option<&Path>) -> Vec<Skill> {
    let project_dirs = ancestors(cwd, home);
    let project_plugins = project_plugins_dir(&project_dirs);
    let user_plugins = plugins_dir(agent_dir);

    let custom_dirs = read_setting(cwd, agent_dir, &["skills", "customDirectories"]);
    let configured_extensions = read_setting(cwd, agent_dir, &["extensions"]);
    let claude_roots = claude_plugin_roots(project_plugins.as_deref(), user_plugins.as_deref());
    let extensions = extension_roots(
        cwd,
        home,
        &configured_extensions,
        user_plugins.as_deref(),
        project_plugins.as_deref(),
        &claude_roots,
    );
    let claude_classes: Vec<AgentPluginClass> = claude_roots
        .iter()
        .map(|root| classify_agent_plugin_root(&root.path))
        .collect();
    let extension_classes: Vec<AgentPluginClass> = extensions
        .iter()
        .map(|root| classify_agent_plugin_root(&root.path))
        .collect();

    let mut specs: Vec<RootSpec> = Vec::new();
    // 1. Native: project ancestors, then user agent dir.
    for dir in &project_dirs {
        specs.push(provider_root(dir.join(".omp").join("skills"), "native"));
    }
    if let Some(agent_dir) = agent_dir {
        specs.push(provider_root(agent_dir.join("skills"), "native"));
    }
    // 2. OMP extension packages. Legacy loader skips roots governed by the
    // Agent Plugins standard (loaded below) and invalid standard packages.
    for (root, class) in extensions.iter().zip(&extension_classes) {
        if !matches!(class, AgentPluginClass::None) {
            continue;
        }
        specs.push(RootSpec {
            plugin_name: Some(root.name.clone()),
            ..provider_root(root.path.join("skills"), "omp-plugins")
        });
    }
    // 3. Claude project skills.
    for dir in &project_dirs {
        specs.push(provider_root(dir.join(".claude").join("skills"), "claude"));
    }
    // 4. Agent Plugins standard packages from Claude plugin registries, then
    // omp extension packages. The plugin manifest name is the namespace.
    let mut agent_seen: HashSet<PathBuf> = HashSet::new();
    agent_plugin_specs(&mut specs, &mut agent_seen, &claude_classes);
    agent_plugin_specs(&mut specs, &mut agent_seen, &extension_classes);
    // 5. Claude marketplace plugins. Legacy loader skips standard roots.
    for (root, class) in claude_roots.iter().zip(&claude_classes) {
        if !matches!(class, AgentPluginClass::None) {
            continue;
        }
        let marketplace_manifest = marketplace_root_manifest(root);
        let mut configured = claude_plugin_configured_skills(&root.path);
        if let Some(entries) = &marketplace_manifest {
            configured.extend(entries.iter().cloned());
        }
        let declared = !configured.is_empty();
        let fallback = root.path.join("skills");
        let plugin_name = Some(root.plugin.clone());
        if !declared && !fallback.is_dir() && root.path.join("SKILL.md").is_file() {
            specs.push(RootSpec {
                path: root.path.clone(),
                provider: "claude-plugins",
                plugin_name,
                include_self: true,
                only_self: true,
                custom: false,
                standard: false,
            });
            continue;
        }
        let mut dirs: Vec<PathBuf> = Vec::new();
        if !declared {
            dirs.push(fallback);
        } else {
            // A marketplace root entry replaces the shared `skills/` fallback.
            if marketplace_manifest.is_none() {
                dirs.push(fallback);
            }
            for entry in configured {
                if let Some(path) = plugin_child_path(&root.path, &entry)
                    && !dirs.contains(&path)
                {
                    dirs.push(path);
                }
            }
        }
        for dir in dirs {
            specs.push(RootSpec {
                path: dir,
                provider: "claude-plugins",
                plugin_name: plugin_name.clone(),
                include_self: true,
                only_self: false,
                custom: false,
                standard: false,
            });
        }
    }
    // 6. Agents project and user skills.
    for dir in &project_dirs {
        specs.push(provider_root(dir.join(".agent").join("skills"), "agents"));
        specs.push(provider_root(dir.join(".agents").join("skills"), "agents"));
    }
    if let Some(home) = home {
        specs.push(provider_root(home.join(".agent").join("skills"), "agents"));
        specs.push(provider_root(home.join(".agents").join("skills"), "agents"));
    }
    // 7. Codex and 8. OpenCode project skills.
    for dir in &project_dirs {
        specs.push(provider_root(dir.join(".codex").join("skills"), "codex"));
        specs.push(provider_root(
            dir.join(".opencode").join("skills"),
            "opencode",
        ));
    }
    // 9. Custom directories.
    if let Some(dirs) = custom_dirs {
        for raw in dirs {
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
            specs.push(RootSpec {
                path,
                provider: "custom",
                plugin_name: None,
                include_self: false,
                only_self: false,
                custom: true,
                standard: false,
            });
        }
    }
    // 10. Managed skills.
    if let Some(agent_dir) = agent_dir {
        specs.push(provider_root(
            agent_dir.join("managed-skills"),
            "omp-managed",
        ));
    }

    let mut slots: Vec<Option<Slot>> = Vec::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    let mut admitted: HashMap<String, Vec<usize>> = HashMap::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();

    for spec in specs {
        let candidates = if spec.standard {
            scan_agent_plugin_root(&spec.path)
        } else {
            scan_root(&spec.path, spec.include_self, spec.only_self)
        };
        for candidate in candidates {
            let real_path = fs::canonicalize(&candidate.file_path)
                .unwrap_or_else(|_| candidate.file_path.clone());
            if !seen_paths.insert(real_path) {
                continue;
            }
            let namespace = skill_namespace(
                &candidate.file_path,
                spec.provider,
                spec.plugin_name.as_deref(),
            );
            let content = candidate.content.trim().to_string();
            if spec.provider == "omp-managed" {
                // Managed skills never take a name that another skill owns.
                if !admitted.contains_key(&candidate.raw_name) {
                    let raw = candidate.raw_name.clone();
                    push_slot(
                        &mut slots,
                        &mut by_name,
                        &mut admitted,
                        candidate,
                        raw,
                        namespace,
                        content,
                        false,
                    );
                }
                continue;
            }
            admit(
                &mut slots,
                &mut by_name,
                &mut admitted,
                candidate,
                namespace,
                content,
                spec.custom,
            );
        }
    }
    let mut skills: Vec<Skill> = slots.into_iter().flatten().map(|slot| slot.skill).collect();
    skills.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.file_path.cmp(&b.file_path))
    });
    skills
}

fn provider_root(path: PathBuf, provider: &'static str) -> RootSpec {
    RootSpec {
        path,
        provider,
        plugin_name: None,
        include_self: false,
        only_self: false,
        custom: false,
        standard: false,
    }
}

/// Resolves a candidate's name against the admitted skills, mirroring omp's
/// `resolveCollision`: identical copies are dropped, a custom-directory skill
/// displaces the bare holder, and other colliding skills get a namespaced name.
fn admit(
    slots: &mut Vec<Option<Slot>>,
    by_name: &mut HashMap<String, usize>,
    admitted: &mut HashMap<String, Vec<usize>>,
    candidate: Candidate,
    namespace: String,
    content: String,
    custom: bool,
) {
    let raw_name = candidate.raw_name.clone();
    let existing: Vec<usize> = admitted.get(&raw_name).cloned().unwrap_or_default();
    if existing.is_empty() {
        push_slot(
            slots, by_name, admitted, candidate, raw_name, namespace, content, custom,
        );
        return;
    }
    let identical: Vec<usize> = existing
        .iter()
        .copied()
        .filter(|index| {
            slots[*index]
                .as_ref()
                .is_some_and(|slot| slot.content == content)
        })
        .collect();
    let bare_index = by_name.get(&raw_name).copied();
    let overrides = bare_index
        .is_some_and(|index| custom && !slots[index].as_ref().is_some_and(|slot| slot.custom));
    if overrides {
        let bare = bare_index.unwrap();
        if identical.contains(&bare) {
            for index in &identical {
                remove_slot(slots, by_name, admitted, *index);
            }
            push_slot(
                slots, by_name, admitted, candidate, raw_name, namespace, content, custom,
            );
            return;
        }
        for index in &identical {
            remove_slot(slots, by_name, admitted, *index);
        }
        // Move the earlier bare holder into its own namespace.
        let bare_namespace = slots[bare]
            .as_ref()
            .map(|slot| slot.namespace.clone())
            .unwrap_or_default();
        let base = format!("{bare_namespace}/{raw_name}");
        let displaced = unique_name(&base, by_name);
        if let Some(slot) = slots[bare].as_mut() {
            slot.skill.name = displaced.clone();
        }
        by_name.remove(&raw_name);
        by_name.insert(displaced, bare);
        push_slot(
            slots, by_name, admitted, candidate, raw_name, namespace, content, custom,
        );
        return;
    }
    // A duplicate of an admitted skill is dropped silently.
    if !identical.is_empty() {
        return;
    }
    let base = format!("{namespace}/{raw_name}");
    let name = unique_name(&base, by_name);
    push_slot(
        slots, by_name, admitted, candidate, name, namespace, content, custom,
    );
}

#[allow(clippy::too_many_arguments)]
fn push_slot(
    slots: &mut Vec<Option<Slot>>,
    by_name: &mut HashMap<String, usize>,
    admitted: &mut HashMap<String, Vec<usize>>,
    candidate: Candidate,
    name: String,
    namespace: String,
    content: String,
    custom: bool,
) {
    let raw_name = candidate.raw_name.clone();
    let index = slots.len();
    by_name.insert(name.clone(), index);
    admitted.entry(raw_name.clone()).or_default().push(index);
    slots.push(Some(Slot {
        skill: Skill {
            name,
            description: candidate.description,
            file_path: candidate.file_path,
            base_dir: candidate.base_dir,
        },
        raw_name,
        content,
        namespace,
        custom,
    }));
}

fn remove_slot(
    slots: &mut [Option<Slot>],
    by_name: &mut HashMap<String, usize>,
    admitted: &mut HashMap<String, Vec<usize>>,
    index: usize,
) {
    if let Some(slot) = slots[index].take() {
        by_name.remove(&slot.skill.name);
        let mut empty = false;
        if let Some(list) = admitted.get_mut(&slot.raw_name) {
            list.retain(|item| *item != index);
            empty = list.is_empty();
        }
        if empty {
            admitted.remove(&slot.raw_name);
        }
    }
}

/// Returns `base`, or `base~2`, `base~3`, ... when that name is already taken.
fn unique_name(base: &str, by_name: &HashMap<String, usize>) -> String {
    let mut name = base.to_string();
    let mut counter = 2;
    while by_name.contains_key(&name) {
        name = format!("{base}~{counter}");
        counter += 1;
    }
    name
}

/// omp's `skillNamespace`: a plugin name when the provider supplies one, else
/// the folder above `skills/` (or holding the skill), then the provider name.
fn skill_namespace(file_path: &Path, provider: &str, plugin_name: Option<&str>) -> String {
    let root = match plugin_name {
        Some(name) => name.to_string(),
        None => path_namespace_root(file_path),
    };
    if root.is_empty() || root.starts_with('.') {
        return provider.to_string();
    }
    let safe = sanitize_namespace(&root);
    if safe.is_empty() {
        provider.to_string()
    } else {
        safe
    }
}

fn path_namespace_root(file_path: &Path) -> String {
    let full = file_path.to_string_lossy();
    let segments: Vec<&str> = full.split(['/', '\\']).collect();
    let skills_index = segments.iter().rposition(|segment| *segment == "skills");
    let path_root = match skills_index {
        Some(index) if index > 0 => segments.get(index - 1).copied(),
        _ if segments.len() >= 3 => segments.get(segments.len() - 3).copied(),
        _ => None,
    };
    let Some(path_root) = path_root else {
        return String::new();
    };
    let cached: Vec<&str> = path_root.split("___").collect();
    if cached.len() == 3 {
        cached[1].to_string()
    } else {
        path_root.to_string()
    }
}

fn sanitize_namespace(value: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for ch in value.chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '-' {
            if gap {
                out.push('-');
                gap = false;
            }
            out.push(ch);
        } else {
            gap = true;
        }
    }
    out.trim_matches('-').to_string()
}

fn scan_root(root: &Path, include_self: bool, only_self: bool) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    if include_self && let Some(candidate) = load_candidate(&root.join("SKILL.md")) {
        candidates.push(candidate);
    }
    if !only_self && let Ok(entries) = fs::read_dir(root) {
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| {
                let name = entry.file_name();
                !name.to_string_lossy().starts_with('.')
            })
            .filter(|entry| {
                entry
                    .file_type()
                    .map(|kind| kind.is_dir() || kind.is_symlink())
                    .unwrap_or(false)
            })
            .map(|entry| entry.path())
            .collect();
        dirs.sort();
        for dir in dirs {
            if let Some(candidate) = load_candidate(&dir.join("SKILL.md")) {
                candidates.push(candidate);
            }
        }
    }
    // Match omp's stable order for skills from one root.
    candidates.sort_by(|a, b| {
        a.raw_name
            .to_lowercase()
            .cmp(&b.raw_name.to_lowercase())
            .then_with(|| a.raw_name.cmp(&b.raw_name))
            .then_with(|| a.file_path.cmp(&b.file_path))
    });
    candidates
}

fn load_candidate(file_path: &Path) -> Option<Candidate> {
    let text = fs::read_to_string(file_path).ok()?;
    let frontmatter = parse_frontmatter(&text);
    if frontmatter
        .get("enabled")
        .is_some_and(|value| value.eq_ignore_ascii_case("false"))
    {
        return None;
    }
    // omp requires a description to load a skill.
    let description = frontmatter.get("description")?.trim().to_string();
    if description.is_empty() {
        return None;
    }
    let dir = file_path.parent()?.to_path_buf();
    let dir_name = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let raw_name = frontmatter
        .get("name")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or(dir_name);
    if raw_name.contains('/') || raw_name.contains('\\') {
        return None;
    }
    Some(Candidate {
        raw_name,
        description,
        file_path: file_path.to_path_buf(),
        base_dir: dir,
        content: text,
    })
}

/// Parses simple `key: value` frontmatter between the first two `---` lines.
/// Folded (`>`) and literal (`|`) block values join their indented lines.
pub fn parse_frontmatter(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return map;
    };
    if first.trim_end_matches('\r').trim() != "---" {
        return map;
    }
    // Key of a block value (`key: >` or `key: |`) and its collected text.
    let mut block_key: Option<String> = None;
    let mut block_value = String::new();
    for line in lines {
        let line = line.trim_end_matches('\r');
        if line.trim() == "---" {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            let trimmed = line.trim();
            if block_key.is_some() && !trimmed.is_empty() {
                if !block_value.is_empty() {
                    block_value.push(' ');
                }
                block_value.push_str(trimmed);
            }
            continue;
        }
        if let Some(key) = block_key.take() {
            map.insert(key, unquote(block_value.trim()));
            block_value.clear();
        }
        if let Some((key, value)) = line.split_once(':') {
            let key = key.trim();
            if key.is_empty() {
                continue;
            }
            let value = value.trim();
            if value == ">" || value == "|" {
                block_key = Some(key.to_string());
            } else {
                map.insert(key.to_string(), unquote(value));
            }
        }
    }
    if let Some(key) = block_key {
        map.insert(key, unquote(block_value.trim()));
    }
    map
}

fn unquote(value: &str) -> String {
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

/// Resolves a `skill://<name>[/<path>]` or `skill://<namespace>/<name>[/<path>]`
/// URI to a file path inside a discovered skill. An empty path addresses
/// `SKILL.md`. Returns `None` when `input` is not a `skill://` URI.
pub fn resolve_uri(cwd: &Path, input: &str) -> Option<Result<(PathBuf, bool), String>> {
    let home = crate::config::home_dir();
    let agent_dir = crate::config::agent_dir();
    resolve_uri_with(cwd, input, home.as_deref(), agent_dir.as_deref())
}

fn resolve_uri_with(
    cwd: &Path,
    input: &str,
    home: Option<&Path>,
    agent_dir: Option<&Path>,
) -> Option<Result<(PathBuf, bool), String>> {
    let rest = input.strip_prefix("skill://")?;
    let skills = discover_with(cwd, home, agent_dir);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));

    // Namespaced skill (`<namespace>/<name>`) wins over a relative file of a
    // bare skill named `<namespace>`, matching omp's skill:// resolution.
    let mut skill_name = host.to_string();
    let mut relative = path;
    if !path.is_empty() {
        let first_segment = path.split_once('/').map(|(first, _)| first).unwrap_or(path);
        let namespaced = format!("{host}/{first_segment}");
        if skills.iter().any(|skill| skill.name == namespaced) {
            skill_name = namespaced;
            relative = path.split_once('/').map(|(_, rest)| rest).unwrap_or("");
        }
    }

    let Some(skill) = skills.iter().find(|skill| skill.name == skill_name) else {
        let available = if skills.is_empty() {
            "none".to_string()
        } else {
            skills
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        return Some(Err(format!(
            "unknown skill `{skill_name}`; available: {available}"
        )));
    };
    let Some(base) = fs::canonicalize(&skill.base_dir).ok() else {
        return Some(Err(format!("skill `{}` is not accessible", skill.name)));
    };
    if relative.is_empty() || relative == "." {
        let resolved =
            fs::canonicalize(&skill.file_path).unwrap_or_else(|_| skill.file_path.clone());
        if !resolved.starts_with(&base) {
            return Some(Err(format!(
                "skill path `SKILL.md` is outside skill `{}`",
                skill.name
            )));
        }
        return Some(Ok((resolved, false)));
    }
    let relative_path = Path::new(relative);
    if relative_path.is_absolute()
        || relative_path
            .components()
            .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return Some(Err(format!(
            "skill path `{relative}` is outside skill `{}`",
            skill.name
        )));
    }
    // Resolve the existing parts so symlinks inside the skill folder cannot
    // point outside it.
    let target = base.join(relative_path);
    let mut existing = target.as_path();
    let mut tail: Vec<OsString> = Vec::new();
    let resolved = loop {
        if let Ok(canonical) = fs::canonicalize(existing) {
            let mut resolved = canonical;
            for part in tail.iter().rev() {
                resolved.push(part);
            }
            break resolved;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                existing = parent;
            }
            _ => {
                return Some(Err(format!(
                    "skill path `{relative}` is outside skill `{}`",
                    skill.name
                )));
            }
        }
    };
    if !resolved.starts_with(&base) {
        return Some(Err(format!(
            "skill path `{relative}` is outside skill `{}`",
            skill.name
        )));
    }
    Some(Ok((resolved, true)))
}
