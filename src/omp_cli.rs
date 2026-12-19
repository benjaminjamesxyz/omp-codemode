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
//! Helpers that run omp's own CLI tools (`omp read`, `omp grep`, `omp find`,
//! `omp search`) from inside a Code Mode cell. Session-only tools such as
//! `task`, `todo`, and `ask` need omp's live session and are not reachable
//! from an MCP child process; the CLI covers the tools omp ships as commands.

use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use serde_json::Value;

use crate::host::{
    isolate_process_group, kill_process_tree, output_byte_limit, payload_str, read_pipe, truncate,
};

/// Finds the omp executable: `$OMP_CODEMODE_OMP` first, then `omp` on PATH,
/// then `node_modules/.bin/omp` in the working directory and its parents.
pub fn resolve_omp(cwd: &Path) -> Option<PathBuf> {
    if let Some(value) = env::var_os("OMP_CODEMODE_OMP").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(value));
    }
    let exe = if cfg!(windows) { "omp.exe" } else { "omp" };
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(exe);
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    let mut current = Some(cwd);
    while let Some(dir) = current {
        let candidate = dir.join("node_modules").join(".bin").join(exe);
        if is_executable(&candidate) {
            return Some(candidate);
        }
        current = dir.parent();
    }
    None
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn flag_value(payload: &Value, key: &str) -> Option<String> {
    match payload.get(key) {
        Some(Value::String(value)) => Some(value.clone()),
        Some(Value::Number(value)) => Some(value.to_string()),
        Some(Value::Bool(true)) => Some(String::new()),
        _ => None,
    }
}

fn truthy(payload: &Value, key: &str) -> bool {
    payload.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Builds the argv for one `omp` CLI invocation from a host action payload.
pub fn build_args(action: &str, payload: &Value) -> Result<Vec<String>, String> {
    match action {
        "omp_read" => {
            let path = payload_str(payload, "path")
                .ok_or_else(|| "omp.read: `path` must be a string".to_string())?;
            Ok(vec!["read".to_string(), path.to_string()])
        }
        "omp_grep" => {
            let pattern = payload_str(payload, "pattern")
                .ok_or_else(|| "omp.grep: `pattern` must be a string".to_string())?;
            let mut args = vec!["grep".to_string(), pattern.to_string()];
            if let Some(path) = payload_str(payload, "path") {
                args.push(path.to_string());
            }
            if let Some(glob) = payload_str(payload, "glob") {
                args.push("-g".to_string());
                args.push(glob.to_string());
            }
            if let Some(limit) = flag_value(payload, "limit").filter(|value| !value.is_empty()) {
                args.push("-l".to_string());
                args.push(limit);
            }
            if let Some(context) = flag_value(payload, "context").filter(|value| !value.is_empty())
            {
                args.push("-C".to_string());
                args.push(context);
            }
            if truthy(payload, "files") {
                args.push("-f".to_string());
            }
            if truthy(payload, "count") {
                args.push("-c".to_string());
            }
            if truthy(payload, "no_gitignore") {
                args.push("--no-gitignore".to_string());
            }
            Ok(args)
        }
        "omp_find" => {
            let query = payload_str(payload, "query")
                .ok_or_else(|| "omp.find: `query` must be a string".to_string())?;
            let mut args = vec!["find".to_string(), query.to_string()];
            if let Some(path) = payload_str(payload, "path") {
                args.push(path.to_string());
            }
            if let Some(keyword) = payload_str(payload, "keyword") {
                args.push("-k".to_string());
                args.push(keyword.to_string());
            }
            if truthy(payload, "hidden") {
                args.push("--hidden".to_string());
            }
            if truthy(payload, "json") {
                args.push("--json".to_string());
            }
            if truthy(payload, "offline") {
                args.push("--offline".to_string());
            }
            if truthy(payload, "quiet") {
                args.push("-q".to_string());
            }
            Ok(args)
        }
        "omp_search" => {
            let query = payload_str(payload, "query")
                .ok_or_else(|| "omp.webSearch: `query` must be a string".to_string())?;
            let mut args = vec!["search".to_string(), query.to_string()];
            if let Some(limit) = flag_value(payload, "limit").filter(|value| !value.is_empty()) {
                args.push("--limit".to_string());
                args.push(limit);
            }
            if let Some(recency) = payload_str(payload, "recency") {
                args.push("--recency".to_string());
                args.push(recency.to_string());
            }
            if let Some(model) = payload_str(payload, "model") {
                args.push("--model".to_string());
                args.push(model.to_string());
            }
            if truthy(payload, "compact") {
                args.push("--compact".to_string());
            }
            Ok(args)
        }
        other => Err(format!("unknown omp CLI action `{other}`")),
    }
}

/// Runs one `omp` CLI command in `cwd` and returns its trimmed stdout. A
/// non-zero exit, a timeout, or a missing `omp` binary returns an error string
/// that the JavaScript helper throws.
pub fn run(
    cwd: &Path,
    action: &str,
    payload: &Value,
    max_output_chars: usize,
    default_timeout_ms: u64,
) -> Result<String, String> {
    let args = build_args(action, payload)?;
    let omp = resolve_omp(cwd).ok_or_else(|| {
        "omp CLI not found on PATH. Install omp or set OMP_CODEMODE_OMP to its executable path."
            .to_string()
    })?;
    let timeout_ms = payload
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(default_timeout_ms)
        .clamp(1, 600_000);
    let label = format!("omp {}", args.first().cloned().unwrap_or_default());

    let mut cmd = Command::new(&omp);
    cmd.args(&args)
        .current_dir(cwd)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    isolate_process_group(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|error| format!("{label}: failed to start `{}`: {error}", omp.display()))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let limit = output_byte_limit(max_output_chars);
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = stdout_tx.send(read_pipe(stdout_pipe, limit));
    });
    std::thread::spawn(move || {
        let _ = stderr_tx.send(read_pipe(stderr_pipe, limit));
    });

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_process_tree(&mut child);
                    break None;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(error) => {
                kill_process_tree(&mut child);
                return Err(format!("{label}: wait failed: {error}"));
            }
        }
    };

    let drain_timeout = if status.is_some() {
        Duration::from_secs(5)
    } else {
        Duration::from_millis(500)
    };
    let stdout = stdout_rx.recv_timeout(drain_timeout).unwrap_or_default();
    let stderr = stderr_rx.recv_timeout(drain_timeout).unwrap_or_default();
    let Some(status) = status else {
        return Err(format!(
            "{label}: timed out after {timeout_ms} ms\nstdout:\n{}\nstderr:\n{}",
            truncate(&stdout, max_output_chars),
            truncate(&stderr, max_output_chars)
        ));
    };
    if !status.success() {
        let code = status.code().unwrap_or(-1);
        let stdout = truncate(stdout.trim(), max_output_chars);
        let stderr = truncate(stderr.trim(), max_output_chars);
        return Err(format!(
            "{label} failed (exit {code})\nstderr:\n{stderr}\nstdout:\n{stdout}"
        ));
    }
    let text = stdout.trim_end();
    if text.is_empty() {
        let stderr = stderr.trim();
        return Ok(truncate(stderr, max_output_chars));
    }
    Ok(truncate(text, max_output_chars))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn builds_read_args() {
        assert_eq!(
            build_args("omp_read", &json!({ "path": "skill://demo" })).unwrap(),
            vec!["read", "skill://demo"]
        );
        assert!(build_args("omp_read", &json!({})).is_err());
    }

    #[test]
    fn builds_grep_args_with_flags() {
        assert_eq!(
            build_args(
                "omp_grep",
                &json!({ "pattern": "TODO", "path": "src", "glob": "*.rs", "limit": 5, "context": 1, "files": true, "no_gitignore": true })
            )
            .unwrap(),
            vec![
                "grep", "TODO", "src", "-g", "*.rs", "-l", "5", "-C", "1", "-f", "--no-gitignore"
            ]
        );
        assert_eq!(
            build_args("omp_grep", &json!({ "pattern": "x", "count": true })).unwrap(),
            vec!["grep", "x", "-c"]
        );
    }

    #[test]
    fn builds_find_and_search_args() {
        assert_eq!(
            build_args(
                "omp_find",
                &json!({ "query": "auth flow", "path": "src", "keyword": "login", "json": true, "offline": true })
            )
            .unwrap(),
            vec!["find", "auth flow", "src", "-k", "login", "--json", "--offline"]
        );
        assert_eq!(
            build_args(
                "omp_search",
                &json!({ "query": "rust async", "limit": 3, "recency": "week", "compact": true })
            )
            .unwrap(),
            vec![
                "search",
                "rust async",
                "--limit",
                "3",
                "--recency",
                "week",
                "--compact"
            ]
        );
    }
}
