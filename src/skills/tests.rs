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
use super::*;
use std::env;
use std::sync::atomic::{AtomicUsize, Ordering};

fn skill_dir(name: &str, text: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = env::temp_dir().join(format!(
        "omp-codemode-skills-{}-{}-{name}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    let skill_dir = dir.join(".omp").join("skills").join(name);
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(skill_dir.join("SKILL.md"), text).unwrap();
    dir
}

fn write_skill(dir: &Path, text: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("SKILL.md"), text).unwrap();
}

fn isolated_discover(dir: &Path) -> Vec<Skill> {
    discover_with(dir, None, None)
}

fn isolated_resolve(cwd: &Path, input: &str) -> Option<Result<(PathBuf, bool), String>> {
    resolve_uri_with(cwd, input, None, None)
}

#[test]
fn parses_frontmatter_values_and_blocks() {
    let map = parse_frontmatter(
        "---\nname: \"demo-skill\"\ndescription: >\n  first line\n  second line\nenabled: true\n---\n# Body\ntext: not frontmatter\n",
    );
    assert_eq!(map.get("name").map(String::as_str), Some("demo-skill"));
    assert_eq!(
        map.get("description").map(String::as_str),
        Some("first line second line")
    );
    assert_eq!(map.get("enabled").map(String::as_str), Some("true"));
    assert!(!map.contains_key("text"));
}

#[test]
fn discovers_project_skills() {
    let dir = skill_dir(
        "fallback-name",
        "---\nname: demo\ndescription: Does demo work.\n---\n# Demo\n",
    );
    let skills = isolated_discover(&dir);
    let demo = skills.iter().find(|skill| skill.name == "demo").unwrap();
    assert_eq!(demo.description, "Does demo work.");
    assert!(demo.file_path.ends_with("SKILL.md"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn uses_directory_name_without_frontmatter_name() {
    let dir = skill_dir("dir-skill", "---\ndescription: From dir.\n---\nBody\n");
    let skills = isolated_discover(&dir);
    assert!(skills.iter().any(|skill| skill.name == "dir-skill"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn skips_skills_without_description_or_disabled() {
    let dir = skill_dir("no-desc", "---\nname: no-desc\n---\nBody\n");
    let skills = isolated_discover(&dir);
    assert!(!skills.iter().any(|skill| skill.name == "no-desc"));
    let _ = fs::remove_dir_all(&dir);

    let dir = skill_dir(
        "off-skill",
        "---\ndescription: Off.\nenabled: false\n---\nBody\n",
    );
    let skills = isolated_discover(&dir);
    assert!(!skills.iter().any(|skill| skill.name == "off-skill"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn resolves_skill_uris_and_rejects_traversal() {
    let dir = skill_dir("demo", "---\ndescription: Demo.\n---\n# Demo\n");
    let nested = dir.join(".omp/skills/demo/reference.md");
    fs::write(&nested, "ref").unwrap();
    let cwd = dir.join("sub");
    fs::create_dir_all(&cwd).unwrap();

    let (path, _) = isolated_resolve(&cwd, "skill://demo").unwrap().unwrap();
    assert!(path.ends_with(".omp/skills/demo/SKILL.md"));
    let (path, _) = isolated_resolve(&cwd, "skill://demo/reference.md")
        .unwrap()
        .unwrap();
    assert!(path.ends_with("reference.md"));

    let error = isolated_resolve(&cwd, "skill://demo/../demo/SKILL.md")
        .unwrap()
        .unwrap_err();
    assert!(error.contains("outside skill"), "error was: {error}");
    let error = isolated_resolve(&cwd, "skill://missing")
        .unwrap()
        .unwrap_err();
    assert!(error.contains("unknown skill"), "error was: {error}");
    assert!(isolated_resolve(&cwd, "plain.txt").is_none());
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn rejects_symlinks_that_escape_the_skill_folder() {
    let dir = skill_dir("demo", "---\ndescription: Demo.\n---\n# Demo\n");
    let outside = dir.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "secret").unwrap();
    let link = dir.join(".omp/skills/demo/link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let cwd = dir.join("sub");
    fs::create_dir_all(&cwd).unwrap();

    let error = isolated_resolve(&cwd, "skill://demo/link/secret.txt")
        .unwrap()
        .unwrap_err();
    assert!(error.contains("outside skill"), "error was: {error}");
    let error = isolated_resolve(&cwd, "skill://demo/link")
        .unwrap()
        .unwrap_err();
    assert!(error.contains("outside skill"), "error was: {error}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn discovers_claude_agents_codex_and_opencode_skills() {
    let dir = env::temp_dir().join(format!("omp-codemode-skills-import-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (root, name) in [
        (".claude/skills/claude-skill", "claude-skill"),
        (".agent/skills/agent-skill", "agent-skill"),
        (".agents/skills/agents-skill", "agents-skill"),
        (".codex/skills/codex-skill", "codex-skill"),
        (".opencode/skills/opencode-skill", "opencode-skill"),
    ] {
        let skill_dir = dir.join(root);
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\ndescription: {name} desc.\n---\n# {name}\n"),
        )
        .unwrap();
    }
    let skills = isolated_discover(&dir);
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    for expected in [
        "claude-skill",
        "agent-skill",
        "agents-skill",
        "codex-skill",
        "opencode-skill",
    ] {
        assert!(names.contains(&expected), "missing {expected} in {names:?}");
    }
    // The same skills are visible from a nested working directory.
    let nested = dir.join("src").join("deep");
    fs::create_dir_all(&nested).unwrap();
    let nested_skills = isolated_discover(&nested);
    assert!(
        nested_skills
            .iter()
            .any(|skill| skill.name == "claude-skill")
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn collapses_identical_copies_and_suffixes_namespace_conflicts() {
    let project = "---\nname: demo\ndescription: Project demo.\n---\n# Project demo\n";
    let dir = skill_dir("collapse-demo", project);
    let claude = dir.join(".claude/skills/demo");
    fs::create_dir_all(&claude).unwrap();
    fs::write(claude.join("SKILL.md"), project).unwrap();
    let agent_one = "---\ndescription: Agent one.\n---\n# Agent one\n";
    for (root, text) in [
        (".agent/skills/demo", agent_one),
        (
            ".agents/skills/demo",
            "---\ndescription: Agent two.\n---\n# Agent two\n",
        ),
        // A copy identical to a namespaced skill also collapses.
        (".codex/skills/demo", agent_one),
    ] {
        let path = dir.join(root);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("SKILL.md"), text).unwrap();
    }

    let skills = isolated_discover(&dir);
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert!(names.contains(&"demo"), "names: {names:?}");
    assert!(!names.contains(&"claude/demo"), "names: {names:?}");
    assert!(names.contains(&"agents/demo"), "names: {names:?}");
    assert!(names.contains(&"agents/demo~2"), "names: {names:?}");
    assert!(!names.contains(&"codex/demo"), "names: {names:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn namespaces_colliding_skills_and_resolves_them() {
    let dir = skill_dir(
        "demo",
        "---\ndescription: Project demo.\n---\n# Project demo\n",
    );
    let claude_dir = dir.join(".claude/skills/demo");
    fs::create_dir_all(&claude_dir).unwrap();
    fs::write(
        claude_dir.join("SKILL.md"),
        "---\ndescription: Claude demo.\n---\n# Claude demo\nref\n",
    )
    .unwrap();
    fs::write(claude_dir.join("extra.txt"), "extra").unwrap();

    let skills = isolated_discover(&dir);
    assert!(skills.iter().any(|skill| skill.name == "demo"));
    assert!(skills.iter().any(|skill| skill.name == "claude/demo"));

    // Project skill keeps the bare name.
    let (path, _) = isolated_resolve(&dir, "skill://demo").unwrap().unwrap();
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "---\ndescription: Project demo.\n---\n# Project demo\n"
    );
    // Namespaced address reaches the Claude skill and its files.
    let (path, _) = isolated_resolve(&dir, "skill://claude/demo")
        .unwrap()
        .unwrap();
    assert!(path.ends_with(".claude/skills/demo/SKILL.md"));
    let (path, _) = isolated_resolve(&dir, "skill://claude/demo/extra.txt")
        .unwrap()
        .unwrap();
    assert!(path.ends_with("extra.txt"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn custom_directories_override_bare_names() {
    let dir = skill_dir(
        "demo",
        "---\nname: demo\ndescription: Project demo.\n---\n# Project demo\n",
    );
    let custom_root = dir.join("my-custom-skills");
    write_skill(
        &custom_root.join("demo"),
        "---\nname: demo\ndescription: Custom demo.\n---\n# Custom demo\n",
    );
    write_skill(
        &custom_root.join("only-custom"),
        "---\ndescription: Only custom.\n---\n# Only custom\n",
    );
    fs::create_dir_all(dir.join(".omp")).unwrap();
    fs::write(
        dir.join(".omp/config.yml"),
        format!(
            "skills:\n  customDirectories:\n    - {}\n",
            custom_root.display()
        ),
    )
    .unwrap();

    let skills = isolated_discover(&dir);
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert!(names.contains(&"demo"), "names: {names:?}");
    assert!(names.contains(&"native/demo"), "names: {names:?}");
    assert!(names.contains(&"only-custom"), "names: {names:?}");

    // The custom-directory file holds the bare name; the project skill moved.
    let demo = skills.iter().find(|skill| skill.name == "demo").unwrap();
    assert_eq!(demo.description, "Custom demo.");
    let moved = skills
        .iter()
        .find(|skill| skill.name == "native/demo")
        .unwrap();
    assert_eq!(moved.description, "Project demo.");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn discovers_plugin_skills_with_plugin_namespaces() {
    let dir = skill_dir(
        "demo",
        "---\nname: demo\ndescription: Project demo.\n---\n# Project demo\n",
    );
    // OMP extension package configured through settings.
    let ext = dir.join("my-ext");
    write_skill(
        &ext.join("skills/demo"),
        "---\nname: demo\ndescription: Ext demo.\n---\n# Ext demo\n",
    );
    write_skill(
        &ext.join("skills/ext-only"),
        "---\ndescription: Ext only.\n---\n# Ext only\n",
    );
    // Installed OMP plugin in the project plugins root.
    let plugins_root = dir.join(".omp/plugins");
    fs::create_dir_all(&plugins_root).unwrap();
    fs::write(
        plugins_root.join("package.json"),
        r#"{ "dependencies": { "@scope/omp-plug": "1.0.0" } }"#,
    )
    .unwrap();
    let installed = plugins_root.join("node_modules/@scope/omp-plug");
    write_skill(
        &installed.join("skills/demo"),
        "---\nname: demo\ndescription: Installed demo.\n---\n# Installed demo\n",
    );
    fs::write(
        installed.join("package.json"),
        r#"{ "name": "@scope/omp-plug", "version": "1.0.0", "omp": {} }"#,
    )
    .unwrap();
    // Claude marketplace plugin in the project registry.
    let claude_plugin = dir.join("claude-plug");
    write_skill(
        &claude_plugin.join("skills/demo"),
        "---\nname: demo\ndescription: Claude plugin demo.\n---\n# Claude plugin demo\n",
    );
    fs::create_dir_all(claude_plugin.join(".claude-plugin")).unwrap();
    fs::write(
        claude_plugin.join(".claude-plugin/plugin.json"),
        r#"{ "name": "claude-plug" }"#,
    )
    .unwrap();
    fs::write(
        plugins_root.join("installed_plugins.json"),
        format!(
            r#"{{ "version": 2, "plugins": {{ "myplugin@market": [ {{ "installPath": "{}" }} ] }} }}"#,
            claude_plugin.display()
        ),
    )
    .unwrap();
    fs::write(dir.join(".omp/config.yml"), "extensions:\n  - my-ext\n").unwrap();

    let skills = isolated_discover(&dir);
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert!(names.contains(&"demo"), "names: {names:?}");
    assert!(names.contains(&"my-ext/demo"), "names: {names:?}");
    assert!(names.contains(&"ext-only"), "names: {names:?}");
    assert!(names.contains(&"omp-plug/demo"), "names: {names:?}");
    assert!(names.contains(&"myplugin/demo"), "names: {names:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn discovers_agent_plugin_standard_packages() {
    let dir = skill_dir(
        "demo",
        "---\nname: demo\ndescription: Project demo.\n---\n# Project demo\n",
    );
    // A package whose root plugin.json targets the Agent Plugins standard.
    let plugin = dir.join("agent-standard");
    write_skill(
        &plugin.join("skills/demo"),
        "---\nname: demo\ndescription: Standard demo.\n---\n# Standard demo\n",
    );
    // Unknown frontmatter field: rejected by the closed schema.
    write_skill(
        &plugin.join("skills/extra"),
        "---\nname: extra\ndescription: Extra.\nenabled: true\n---\n# Extra\n",
    );
    // Frontmatter name must match the folder name.
    write_skill(
        &plugin.join("skills/notes"),
        "---\nname: other\ndescription: Notes.\n---\n# Notes\n",
    );
    fs::write(
        plugin.join("plugin.json"),
        r#"{ "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json", "name": "acme-tools", "version": "1.0.0" }"#,
    )
    .unwrap();
    let plugins_root = dir.join(".omp/plugins");
    fs::create_dir_all(&plugins_root).unwrap();
    fs::write(
        plugins_root.join("installed_plugins.json"),
        format!(
            r#"{{ "version": 2, "plugins": {{ "registry-name@market": [ {{ "installPath": "{}" }} ] }} }}"#,
            plugin.display()
        ),
    )
    .unwrap();

    let skills = isolated_discover(&dir);
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert!(names.contains(&"demo"), "names: {names:?}");
    // Namespace is the plugin manifest name, not the registry id name.
    assert!(names.contains(&"acme-tools/demo"), "names: {names:?}");
    assert!(!names.contains(&"registry-name/demo"), "names: {names:?}");
    assert!(!names.contains(&"acme-tools/extra"), "names: {names:?}");
    assert!(!names.contains(&"acme-tools/notes"), "names: {names:?}");
    // The legacy Claude provider must not load the standard package again.
    // Compare canonical paths: on macOS the temp dir is behind a symlink
    // (/var -> /private/var), so the scanned path and the path built here
    // differ even though they point at the same file.
    let plugin_root = fs::canonicalize(&plugin).unwrap();
    let from_plugin = skills
        .iter()
        .filter(|skill| {
            fs::canonicalize(&skill.file_path)
                .map(|path| path.starts_with(&plugin_root))
                .unwrap_or(false)
        })
        .count();
    assert_eq!(from_plugin, 1, "names: {names:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn marketplace_root_manifest_replaces_default_skills_dir() {
    let dir = skill_dir(
        "alpha",
        "---\nname: alpha\ndescription: Project alpha.\n---\n# Project alpha\n",
    );
    let plugins_root = dir.join(".omp/plugins");
    fs::create_dir_all(&plugins_root).unwrap();

    // Plugin manifest skills and marketplace root entry skills both apply.
    let plugin = dir.join("market-plugin");
    write_skill(
        &plugin.join("plugin-skills/alpha"),
        "---\nname: alpha\ndescription: Plugin alpha.\n---\n# Plugin alpha\n",
    );
    write_skill(
        &plugin.join("market-skills/beta"),
        "---\ndescription: Market beta.\n---\n# Market beta\n",
    );
    write_skill(
        &plugin.join("skills/default-skill"),
        "---\ndescription: Default skill.\n---\n# Default\n",
    );
    fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
    fs::write(
        plugin.join(".claude-plugin/plugin.json"),
        r#"{ "name": "myplugin", "skills": ["plugin-skills"] }"#,
    )
    .unwrap();
    fs::write(
        plugin.join("marketplace.json"),
        r#"{ "plugins": [ { "name": "myplugin", "source": "./", "skills": ["market-skills"] } ] }"#,
    )
    .unwrap();

    // Marketplace entry with a single string skill path.
    let single = dir.join("single-plugin");
    write_skill(
        &single.join("only"),
        "---\ndescription: Only skill.\n---\n# Only\n",
    );
    write_skill(
        &single.join("skills/hidden"),
        "---\ndescription: Hidden skill.\n---\n# Hidden\n",
    );
    fs::write(
        single.join("marketplace.json"),
        r#"{ "plugins": [ { "name": "single", "source": "./", "skills": "only" } ] }"#,
    )
    .unwrap();

    fs::write(
        plugins_root.join("installed_plugins.json"),
        format!(
            r#"{{ "version": 2, "plugins": {{ "myplugin@market": [ {{ "installPath": "{}" }} ], "single@market": [ {{ "installPath": "{}" }} ] }} }}"#,
            plugin.display(),
            single.display()
        ),
    )
    .unwrap();

    let skills = isolated_discover(&dir);
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert!(names.contains(&"alpha"), "names: {names:?}");
    assert!(names.contains(&"myplugin/alpha"), "names: {names:?}");
    assert!(names.contains(&"beta"), "names: {names:?}");
    assert!(!names.contains(&"default-skill"), "names: {names:?}");
    assert!(names.contains(&"only"), "names: {names:?}");
    assert!(!names.contains(&"hidden"), "names: {names:?}");
    let alpha = skills.iter().find(|skill| skill.name == "alpha").unwrap();
    assert_eq!(alpha.description, "Project alpha.");
    let plugin_alpha = skills
        .iter()
        .find(|skill| skill.name == "myplugin/alpha")
        .unwrap();
    assert_eq!(plugin_alpha.description, "Plugin alpha.");
    let _ = fs::remove_dir_all(&dir);
}
