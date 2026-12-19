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
    collections::{BTreeMap, BTreeSet},
    env,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer};

/// Configuration for the Code Mode server.
///
/// The format matches the `mcpServers` map that omp and other MCP clients use.
/// Servers found in omp's own MCP config files are loaded automatically, so the
/// same entries omp uses (minus the Code Mode server itself) are available in
/// the cell without extra setup.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Config {
    #[serde(default, rename = "mcpServers")]
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
    /// Server names to skip, from omp's user `mcp.json`. Highest priority.
    #[serde(default, rename = "disabledServers")]
    pub disabled_servers: Vec<String>,
    /// Server names to force on even when their entry has `enabled: false`.
    #[serde(default, rename = "enabledServers")]
    pub enabled_servers: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct McpServerConfig {
    /// `stdio` (default), `http` (streamable HTTP), or `sse` (legacy, unsupported).
    #[serde(rename = "type", default)]
    pub transport: Option<String>,
    /// Executable to start for a local stdio server.
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub cwd: Option<String>,
    /// Endpoint for `http` servers.
    pub url: Option<String>,
    /// Static request headers for `http` servers.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Set `false` (or `"false"`/`"0"`) to keep the entry but skip it.
    #[serde(default, deserialize_with = "deserialize_enabled")]
    pub enabled: Option<bool>,
}

/// Accepts omp's loose `enabled` values: boolean, or the strings
/// `"true"`/`"false"`/`"1"`/`"0"` (case-insensitive).
fn deserialize_enabled<'de, D>(deserializer: D) -> std::result::Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum EnabledValue {
        Bool(bool),
        String(String),
        Null,
    }

    Ok(match EnabledValue::deserialize(deserializer)? {
        EnabledValue::Bool(value) => Some(value),
        EnabledValue::String(value) => match value.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        EnabledValue::Null => None,
    })
}

/// A config file to read, in the format it uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFormat {
    /// `mcpServers` JSON (omp native, Claude project, root fallback).
    McpJson,
    /// Codex `[mcp_servers.*]` TOML.
    CodexToml,
}

#[derive(Debug, Clone)]
pub struct ConfigSource {
    pub path: PathBuf,
    pub format: ConfigFormat,
    /// An explicit `--config` / `$OMP_CODEMODE_CONFIG` file: read errors and
    /// invalid JSON are fatal.
    pub explicit: bool,
}

/// Candidate upstream MCP config files, highest priority first, matching the
/// places omp itself reads:
/// 1. explicit file (`--config` or `$OMP_CODEMODE_CONFIG`), else `./.omp/codemode.json` when present
/// 2. native project `.omp/mcp.json`, `.omp/.mcp.json`
/// 3. native user `<agent dir>/mcp.json`, `<agent dir>/.mcp.json`
/// 4. Claude project `.claude/.mcp.json`, `.claude/mcp.json`
/// 5. Codex project `.codex/config.toml`
/// 6. root fallback `mcp.json`, `.mcp.json`
///
/// The agent dir is `$PI_CODING_AGENT_DIR` when set, else
/// `~/.omp/profiles/<profile>/agent` for a named profile, else `~/.omp/agent`.
pub fn sources(explicit_path: Option<&str>, cwd: &Path) -> Vec<ConfigSource> {
    let mut sources = Vec::new();
    let explicit = explicit_path.map(str::to_owned).or_else(|| {
        env::var("OMP_CODEMODE_CONFIG")
            .ok()
            .filter(|value| !value.trim().is_empty())
    });
    if let Some(path) = explicit {
        sources.push(ConfigSource {
            path: PathBuf::from(path),
            format: ConfigFormat::McpJson,
            explicit: true,
        });
    } else {
        let default_path = cwd.join(".omp").join("codemode.json");
        if default_path.exists() {
            sources.push(ConfigSource {
                path: default_path,
                format: ConfigFormat::McpJson,
                explicit: false,
            });
        }
    }

    fn push_json(sources: &mut Vec<ConfigSource>, path: PathBuf) {
        sources.push(ConfigSource {
            path,
            format: ConfigFormat::McpJson,
            explicit: false,
        });
    }
    // Native project and user files (priority 100 in omp).
    push_json(&mut sources, cwd.join(".omp").join("mcp.json"));
    push_json(&mut sources, cwd.join(".omp").join(".mcp.json"));
    if let Some(agent_dir) = agent_dir() {
        push_json(&mut sources, agent_dir.join("mcp.json"));
        push_json(&mut sources, agent_dir.join(".mcp.json"));
    }
    // Claude project files (priority 80).
    push_json(&mut sources, cwd.join(".claude").join(".mcp.json"));
    push_json(&mut sources, cwd.join(".claude").join("mcp.json"));
    // Codex project config (priority 70).
    let codex = cwd.join(".codex").join("config.toml");
    if codex.exists() {
        sources.push(ConfigSource {
            path: codex,
            format: ConfigFormat::CodexToml,
            explicit: false,
        });
    }
    // Root fallback files (priority 5).
    push_json(&mut sources, cwd.join("mcp.json"));
    push_json(&mut sources, cwd.join(".mcp.json"));
    sources
}

/// omp's agent config directory, for the active profile when one is set.
pub fn agent_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("PI_CODING_AGENT_DIR")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    let home = home_dir()?;
    let profile = env::var("OMP_PROFILE")
        .ok()
        .or_else(|| env::var("PI_PROFILE").ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let root = match profile {
        Some(profile) => home.join(".omp").join("profiles").join(profile),
        None => home.join(".omp"),
    };
    Some(root.join("agent"))
}

/// Home directory from the environment.
pub fn home_dir() -> Option<PathBuf> {
    env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

/// True when a server entry points at this Code Mode binary. Such an entry
/// would make the server start itself as an upstream server and recurse.
pub fn is_self_entry(server: &McpServerConfig) -> bool {
    let Some(command) = server.command.as_deref() else {
        return false;
    };
    let expanded = expand_env(command);
    let file_name = Path::new(expanded.trim())
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let file_stem = file_name
        .strip_suffix(".exe")
        .unwrap_or(&file_name)
        .to_string();
    if file_stem == "omp-codemode" {
        return true;
    }
    // Package runners such as `npx -y omp-codemode` also start this server.
    if server.args.iter().any(|arg| arg_is_self_package(arg)) {
        return true;
    }
    if let Ok(current) = env::current_exe() {
        let candidate = PathBuf::from(&expanded);
        if let (Ok(a), Ok(b)) = (current.canonicalize(), candidate.canonicalize()) {
            return a == b;
        }
    }
    false
}

/// True for an argument that names the `omp-codemode` package or binary, with
/// an optional version (`omp-codemode@0.1.0`) or scope (`@scope/omp-codemode`).
fn arg_is_self_package(arg: &str) -> bool {
    let arg = arg.trim();
    if arg.is_empty() || arg.starts_with('-') {
        return false;
    }
    let without_version = match arg.rsplit_once('@') {
        Some((name, _)) if !name.is_empty() => name,
        _ => arg,
    };
    let last = without_version.rsplit(['/', '\\']).next().unwrap_or("");
    last.eq_ignore_ascii_case("omp-codemode")
}

/// Loads upstream MCP servers from the explicit file, then omp's own MCP
/// config files. A missing explicit file is an error; a missing or malformed
/// auto-discovered file is skipped with a warning on stderr. When server names
/// collide, the earlier file wins. `disabledServers` from any loaded file
/// removes a server; `enabledServers` turns an `enabled: false` entry back on
/// unless it is also disabled.
pub fn load(explicit_path: Option<&str>, cwd: &Path) -> Result<Config> {
    let mut servers = BTreeMap::new();
    let mut disabled: BTreeSet<String> = BTreeSet::new();
    let mut enabled: BTreeSet<String> = BTreeSet::new();

    for source in sources(explicit_path, cwd) {
        let text = match std::fs::read_to_string(&source.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && !source.explicit => {
                continue;
            }
            Err(error) => {
                return Err(anyhow::Error::new(error)).with_context(|| {
                    format!(
                        "failed to read Code Mode config at {}",
                        source.path.display()
                    )
                });
            }
        };
        let parsed = match source.format {
            ConfigFormat::McpJson => match serde_json::from_str::<Config>(&text) {
                Ok(config) => config,
                Err(error) => {
                    if source.explicit {
                        return Err(anyhow::Error::new(error)).with_context(|| {
                            format!(
                                "invalid JSON in Code Mode config at {}",
                                source.path.display()
                            )
                        });
                    }
                    tracing::warn!(
                        "skipping MCP config {}: invalid JSON: {error}",
                        source.path.display()
                    );
                    continue;
                }
            },
            ConfigFormat::CodexToml => match parse_codex_toml(&text) {
                Ok(config) => config,
                Err(error) => {
                    tracing::warn!("skipping MCP config {}: {error}", source.path.display());
                    continue;
                }
            },
        };
        disabled.extend(parsed.disabled_servers);
        enabled.extend(parsed.enabled_servers);
        for (name, server) in parsed.mcp_servers {
            if is_self_entry(&server) {
                tracing::debug!("skipping Code Mode server `{name}` from its own upstream list");
                continue;
            }
            servers.entry(name).or_insert(server);
        }
    }

    for name in &disabled {
        servers.remove(name);
    }
    for name in &enabled {
        if let Some(server) = servers.get_mut(name) {
            server.enabled = Some(true);
        }
    }
    Ok(Config {
        mcp_servers: servers,
        disabled_servers: disabled.into_iter().collect(),
        enabled_servers: enabled.into_iter().collect(),
    })
}

/// Parses Codex `[mcp_servers.<name>]` tables into the shared config shape.
pub fn parse_codex_toml(text: &str) -> std::result::Result<Config, String> {
    let value: toml::Value =
        toml::from_str(text).map_err(|error| format!("invalid TOML: {error}"))?;
    let mut servers = BTreeMap::new();
    let Some(table) = value.get("mcp_servers").and_then(toml::Value::as_table) else {
        return Ok(Config::default());
    };
    for (name, entry) in table {
        let Some(entry) = entry.as_table() else {
            continue;
        };
        let mut server = McpServerConfig {
            command: entry
                .get("command")
                .and_then(toml::Value::as_str)
                .map(str::to_owned),
            ..Default::default()
        };
        if let Some(args) = entry.get("args").and_then(toml::Value::as_array) {
            for arg in args {
                if let Some(arg) = arg.as_str() {
                    server.args.push(arg.to_string());
                }
            }
        }
        if let Some(env) = entry.get("env").and_then(toml::Value::as_table) {
            for (key, value) in env {
                if let Some(value) = value.as_str() {
                    server.env.insert(key.clone(), value.to_string());
                }
            }
        }
        server.cwd = entry
            .get("cwd")
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        if let Some(url) = entry.get("url").and_then(toml::Value::as_str) {
            server.url = Some(url.to_string());
            server.transport = Some("http".to_string());
        }
        server.enabled = entry.get("enabled").and_then(toml::Value::as_bool);
        if server.command.is_some() || server.url.is_some() {
            servers.insert(name.clone(), server);
        }
    }
    Ok(Config {
        mcp_servers: servers,
        ..Default::default()
    })
}

/// Expands `${VAR}` and `${VAR:-default}` in a config value.
pub fn expand_env(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = &after[..end];
        let (name, default) = match inner.find(":-") {
            Some(index) => (&inner[..index], Some(&inner[index + 2..])),
            None => (inner, None),
        };
        match env::var(name) {
            Ok(found) => out.push_str(&found),
            Err(_) => out.push_str(default.unwrap_or("")),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mcp_servers() {
        let config: Config = serde_json::from_str(
            r#"{
                "mcpServers": {
                    "github": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-github"], "env": { "TOKEN": "${GH_TOKEN}" } },
                    "off": { "command": "true", "enabled": false }
                }
            }"#,
        )
        .unwrap();
        assert_eq!(config.mcp_servers.len(), 2);
        let github = &config.mcp_servers["github"];
        assert_eq!(github.command.as_deref(), Some("npx"));
        assert_eq!(github.args.len(), 2);
        assert_eq!(github.env["TOKEN"], "${GH_TOKEN}");
        assert_eq!(config.mcp_servers["off"].enabled, Some(false));
    }

    #[test]
    fn parses_string_enabled_values() {
        let config: Config = serde_json::from_str(
            r#"{
                "mcpServers": {
                    "a": { "command": "x", "enabled": "false" },
                    "b": { "command": "y", "enabled": "1" },
                    "c": { "command": "z", "enabled": "weird" }
                }
            }"#,
        )
        .unwrap();
        assert_eq!(config.mcp_servers["a"].enabled, Some(false));
        assert_eq!(config.mcp_servers["b"].enabled, Some(true));
        assert_eq!(config.mcp_servers["c"].enabled, None);
    }

    #[test]
    fn parses_http_server_fields() {
        let config: Config = serde_json::from_str(
            r#"{
                "mcpServers": {
                    "remote": {
                        "type": "http",
                        "url": "https://mcp.example.com/mcp",
                        "headers": { "Authorization": "Bearer ${TOKEN:-none}" }
                    }
                }
            }"#,
        )
        .unwrap();
        let remote = &config.mcp_servers["remote"];
        assert_eq!(remote.transport.as_deref(), Some("http"));
        assert_eq!(remote.url.as_deref(), Some("https://mcp.example.com/mcp"));
        assert_eq!(remote.headers["Authorization"], "Bearer ${TOKEN:-none}");
    }

    #[test]
    fn parses_codex_toml_servers() {
        let config = parse_codex_toml(
            r#"
[mcp_servers.docs]
command = "npx"
args = ["-y", "docs-server"]
cwd = "/tmp"
[mcp_servers.docs.env]
API_KEY = "abc"

[mcp_servers.remote]
url = "https://mcp.example.com/mcp"
enabled = false
"#,
        )
        .unwrap();
        let docs = &config.mcp_servers["docs"];
        assert_eq!(docs.command.as_deref(), Some("npx"));
        assert_eq!(docs.args, vec!["-y", "docs-server"]);
        assert_eq!(docs.cwd.as_deref(), Some("/tmp"));
        assert_eq!(docs.env["API_KEY"], "abc");
        let remote = &config.mcp_servers["remote"];
        assert_eq!(remote.transport.as_deref(), Some("http"));
        assert_eq!(remote.url.as_deref(), Some("https://mcp.example.com/mcp"));
        assert_eq!(remote.enabled, Some(false));
    }

    #[test]
    fn expands_env_with_defaults() {
        // SAFETY: single-threaded unit test with a unique variable name.
        unsafe { env::set_var("OMP_CODEMODE_TEST_VAR", "value") };
        assert_eq!(expand_env("a-${OMP_CODEMODE_TEST_VAR}-b"), "a-value-b");
        assert_eq!(
            expand_env("${OMP_CODEMODE_TEST_VAR}-${OMP_CODEMODE_MISSING:-fallback}"),
            "value-fallback"
        );
        assert_eq!(expand_env("${OMP_CODEMODE_MISSING:-}"), "");
        assert_eq!(expand_env("plain"), "plain");
        assert_eq!(expand_env("open ${UNCLOSED"), "open ${UNCLOSED");
    }

    #[test]
    fn loads_project_mcp_json_without_extra_config() {
        let dir = env::temp_dir().join(format!("omp-codemode-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".omp")).unwrap();
        std::fs::write(
            dir.join(".omp/mcp.json"),
            r#"{
                "mcpServers": {
                    "codemode": { "command": "/opt/bin/omp-codemode", "args": [] },
                    "mock": { "command": "mock-server" }
                }
            }"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("mcp.json"),
            r#"{ "mcpServers": { "mock": { "command": "lower-priority" }, "other": { "command": "other-server" } } }"#,
        )
        .unwrap();

        let config = load(None, &dir).unwrap();
        assert!(!config.mcp_servers.contains_key("codemode"));
        assert_eq!(
            config.mcp_servers["mock"].command.as_deref(),
            Some("mock-server")
        );
        assert_eq!(
            config.mcp_servers["other"].command.as_deref(),
            Some("other-server")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_config_overrides_discovered_servers() {
        let dir = env::temp_dir().join(format!("omp-codemode-cfg-explicit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".omp")).unwrap();
        std::fs::write(
            dir.join(".omp/mcp.json"),
            r#"{ "mcpServers": { "mock": { "command": "from-omp" } } }"#,
        )
        .unwrap();
        let explicit = dir.join("custom.json");
        std::fs::write(
            &explicit,
            r#"{ "mcpServers": { "mock": { "command": "from-explicit" }, "extra": { "command": "extra" } } }"#,
        )
        .unwrap();

        let config = load(explicit.to_str(), &dir).unwrap();
        assert_eq!(
            config.mcp_servers["mock"].command.as_deref(),
            Some("from-explicit")
        );
        assert_eq!(
            config.mcp_servers["extra"].command.as_deref(),
            Some("extra")
        );
        assert_eq!(config.mcp_servers.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loads_claude_and_codex_project_configs() {
        let dir = env::temp_dir().join(format!("omp-codemode-cfg-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".claude")).unwrap();
        std::fs::create_dir_all(dir.join(".codex")).unwrap();
        std::fs::write(
            dir.join(".claude/.mcp.json"),
            r#"{ "mcpServers": { "claude-srv": { "command": "claude-server" } } }"#,
        )
        .unwrap();
        std::fs::write(
            dir.join(".codex/config.toml"),
            "[mcp_servers.codex-srv]\ncommand = \"codex-server\"\n",
        )
        .unwrap();

        let config = load(None, &dir).unwrap();
        assert_eq!(
            config.mcp_servers["claude-srv"].command.as_deref(),
            Some("claude-server")
        );
        assert_eq!(
            config.mcp_servers["codex-srv"].command.as_deref(),
            Some("codex-server")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn applies_disabled_and_enabled_server_lists() {
        let dir = env::temp_dir().join(format!("omp-codemode-cfg-lists-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".omp")).unwrap();
        std::fs::write(
            dir.join(".omp/mcp.json"),
            r#"{
                "mcpServers": {
                    "forced": { "command": "a", "enabled": false },
                    "denied": { "command": "b", "enabled": false }
                },
                "enabledServers": ["forced", "denied"],
                "disabledServers": ["denied"]
            }"#,
        )
        .unwrap();

        let config = load(None, &dir).unwrap();
        // enabledServers turns `enabled: false` back on; disabledServers wins.
        assert_eq!(config.mcp_servers["forced"].enabled, Some(true));
        assert!(!config.mcp_servers.contains_key("denied"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_self_entries() {
        let self_entry: McpServerConfig = serde_json::from_str(
            r#"{ "command": "/some/path/omp-codemode", "args": ["--config", "x"] }"#,
        )
        .unwrap();
        assert!(is_self_entry(&self_entry));
        let other: McpServerConfig =
            serde_json::from_str(r#"{ "command": "npx", "args": ["server"] }"#).unwrap();
        assert!(!is_self_entry(&other));
        for args in [
            r#"{ "command": "npx", "args": ["-y", "omp-codemode"] }"#,
            r#"{ "command": "npx", "args": ["-y", "omp-codemode@0.1.0"] }"#,
            r#"{ "command": "bunx", "args": ["@scope/omp-codemode"] }"#,
        ] {
            let entry: McpServerConfig = serde_json::from_str(args).unwrap();
            assert!(is_self_entry(&entry), "entry was: {args}");
        }
        let unrelated: McpServerConfig =
            serde_json::from_str(r#"{ "command": "npx", "args": ["-y", "other-mcp"] }"#).unwrap();
        assert!(!is_self_entry(&unrelated));
    }
}
