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
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

use rmcp::model::CallToolRequestParams;
use serde_json::{Map, Value, json};

use crate::{mcp_client::Catalog, scheduler::HostScheduler};

/// Default cap on the characters one cell may hand back to the model. A cell
/// can read a large file or fetch a large API payload, but the value it
/// returns should stay small enough to keep the model's context cheap.
pub const DEFAULT_MAX_RESULT_CHARS: usize = 8_000;

/// Reads the cap from `OMP_CODEMODE_MAX_RESULT_CHARS`, falling back to
/// [`DEFAULT_MAX_RESULT_CHARS`].
pub fn max_result_chars() -> usize {
    std::env::var("OMP_CODEMODE_MAX_RESULT_CHARS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value >= 200)
        .map(|value| value.min(600_000))
        .unwrap_or(DEFAULT_MAX_RESULT_CHARS)
}

/// Host-side capabilities available to the JavaScript sandbox.
pub struct HostContext {
    /// Working directory for relative paths and `sh` commands.
    pub cwd: PathBuf,
    pub catalog: Arc<Catalog>,
    /// Tokio runtime handle used to spawn async host calls and MCP requests.
    pub handle: tokio::runtime::Handle,
    /// Maximum characters returned for one output stream or file.
    pub max_output_chars: usize,
    /// Maximum characters returned to the model for one whole cell (logs plus
    /// return value). Lower than `max_output_chars` on purpose: a cell may read
    /// a large file or a large API payload, but what it hands back should stay
    /// small enough to keep the model's context cheap.
    pub max_result_chars: usize,
    /// Shares host-call slots between all cells of this server.
    pub scheduler: Arc<HostScheduler>,
}

const BUILTINS: &[(&str, &str)] = &[
    (
        "sh",
        "Run a shell command. `await sh(command, { timeout_ms?, cwd? })` returns { exitCode, stdout, stderr }.",
    ),
    (
        "read",
        "Read a UTF-8 text file. `await read(path)` returns its content. Relative paths use the working directory.",
    ),
    (
        "write",
        "Write a text file. `await write(path, content)` returns { path, bytes }.",
    ),
    (
        "list",
        "List a directory. `await list(path)` returns [{ name, kind, size? }].",
    ),
    (
        "search",
        "Find MCP tools and helpers by keywords. `await search(query)` returns [{ path, description }].",
    ),
    (
        "describe",
        "Get the description and JSON Schema of one method. `await describe(path)` accepts `namespace.method` or a helper name.",
    ),
    (
        "namespaces",
        "List upstream MCP namespaces and their method names. `await namespaces()` returns [{ namespace, server, tools }].",
    ),
    (
        "upstreamErrors",
        "List upstream MCP servers that failed to connect. `await upstreamErrors()` returns [string] with one message per failed server.",
    ),
    (
        "skills",
        "List omp skills. `await skills()` returns [{ name, description }]. Read one with `await read(\"skill://<name>\")`.",
    ),
    (
        "omp.read",
        "Run omp's read tool through the omp CLI. `await omp.read(path)` accepts files, `:sel` line selectors, URLs, archives, and `skill://` URIs.",
    ),
    (
        "omp.grep",
        "Run omp's grep CLI. `await omp.grep(pattern, { path?, glob?, limit?, context?, files?, count?, no_gitignore? })` returns the matches as text.",
    ),
    (
        "omp.find",
        "Run omp's semantic find CLI. `await omp.find(query, { path?, keyword?, hidden?, json?, offline?, quiet? })` returns what it finds.",
    ),
    (
        "omp.webSearch",
        "Run omp's web search CLI. `await omp.webSearch(query, { limit?, recency?, model?, compact? })` returns search results as text.",
    ),
];

/// Runs one fast host action on the cell thread and returns a JSON envelope:
/// `{"ok": true, "value": ...}` or `{"ok": false, "error": "..."}`.
pub fn dispatch(action: &str, payload: &str, host: &HostContext) -> String {
    let payload = match parse_payload(payload) {
        Ok(value) => value,
        Err(error) => return error_envelope(error),
    };
    let result = match action {
        "read" => read_file(host, &payload),
        "write" => write_file(host, &payload),
        "list" => list_dir(host, &payload),
        "search" => search(host, &payload),
        "describe" => describe(host, &payload),
        "namespaces" => Ok(namespaces(host)),
        "upstream_errors" => Ok(json!(host.catalog.errors)),
        "skills" => Ok(skills_list(host)),
        other => Err(format!("unknown host action `{other}`")),
    };
    envelope(result)
}

/// Runs one slow host action (shell command, upstream MCP call, omp CLI) as a
/// tokio task. Waiting happens with timers and async I/O, so no thread sits
/// blocked on the call.
pub async fn dispatch_async(action: &str, payload: &str, host: &HostContext) -> String {
    let payload = match parse_payload(payload) {
        Ok(value) => value,
        Err(error) => return error_envelope(error),
    };
    let result = match action {
        "sh" => run_shell(host, &payload).await,
        "mcp" => call_mcp_tool(host, &payload).await,
        "omp_read" | "omp_grep" | "omp_find" | "omp_search" => {
            crate::omp_cli::run(&host.cwd, action, &payload, host.max_output_chars, 60_000)
                .await
                .map(Value::String)
        }
        other => Err(format!("unknown host action `{other}`")),
    };
    envelope(result)
}

fn parse_payload(payload: &str) -> Result<Value, String> {
    if payload.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(payload).map_err(|error| format!("invalid host payload: {error}"))
}

fn envelope(result: Result<Value, String>) -> String {
    match result {
        Ok(value) => json!({ "ok": true, "value": value }).to_string(),
        Err(error) => error_envelope(error),
    }
}

pub(crate) fn error_envelope(error: String) -> String {
    json!({ "ok": false, "error": error }).to_string()
}

fn resolve_path(base: &Path, input: &str) -> PathBuf {
    let path = PathBuf::from(input);
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

pub(crate) fn payload_str<'a>(payload: &'a Value, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

pub(crate) fn truncate(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(max_chars).collect();
    clipped.push_str(&format!("\n… [truncated, {total} chars total]"));
    clipped
}

fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").arg(command);
        cmd
    }
    #[cfg(not(windows))]
    {
        let shell = if Path::new("/bin/bash").exists() {
            "/bin/bash"
        } else {
            "/bin/sh"
        };
        let mut cmd = Command::new(shell);
        cmd.arg("-c").arg(command);
        cmd
    }
}

async fn run_shell(host: &HostContext, payload: &Value) -> Result<Value, String> {
    let command = payload_str(payload, "command")
        .ok_or_else(|| "sh: `command` must be a string".to_string())?;
    let cwd = payload_str(payload, "cwd")
        .map(|path| resolve_path(&host.cwd, path))
        .unwrap_or_else(|| host.cwd.clone());
    let timeout_ms = payload
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(30_000)
        .clamp(1, 600_000);

    let mut cmd = shell_command(command);
    cmd.current_dir(&cwd);
    let output = run_process(cmd, timeout_ms, host.max_output_chars)
        .await
        .map_err(|error| match error {
            ProcessError::Spawn(error) => format!("sh: failed to start `{command}`: {error}"),
            ProcessError::Wait(error) => format!("sh: wait failed: {error}"),
        })?;

    let Some(status) = output.status else {
        return Err(format!(
            "sh: command timed out after {timeout_ms} ms\nstdout:\n{}\nstderr:\n{}",
            truncate(&output.stdout, host.max_output_chars),
            truncate(&output.stderr, host.max_output_chars)
        ));
    };

    Ok(json!({
        "exitCode": status.code().unwrap_or(-1),
        "stdout": truncate(&output.stdout, host.max_output_chars),
        "stderr": truncate(&output.stderr, host.max_output_chars),
    }))
}

/// Result of one child command started by [`run_process`].
pub(crate) struct ProcessOutput {
    /// Exit status, or `None` when the timeout fired.
    pub status: Option<std::process::ExitStatus>,
    pub stdout: String,
    pub stderr: String,
}

/// Why [`run_process`] failed before producing a result.
pub(crate) enum ProcessError {
    Spawn(std::io::Error),
    Wait(std::io::Error),
}

/// Runs `cmd` with piped output, a timeout, and process-group cleanup. On
/// timeout the whole process group is killed and `status` is `None`. Dropping
/// the future early also kills the process group, so an aborted cell does not
/// leave commands behind.
pub(crate) async fn run_process(
    mut cmd: Command,
    timeout_ms: u64,
    max_output_chars: usize,
) -> Result<ProcessOutput, ProcessError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    isolate_process_group(&mut cmd);
    let mut child = cmd.spawn().map_err(ProcessError::Spawn)?;
    let mut guard = ProcessGroupGuard::new(&child);
    let limit = output_byte_limit(max_output_chars);
    let stdout_task = tokio::spawn(read_pipe_async(child.stdout.take(), limit));
    let stderr_task = tokio::spawn(read_pipe_async(child.stderr.take(), limit));

    let status = match tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait()).await {
        Ok(Ok(status)) => {
            guard.disarm();
            Some(status)
        }
        Ok(Err(error)) => {
            guard.disarm();
            kill_process_tree(&mut child).await;
            return Err(ProcessError::Wait(error));
        }
        Err(_) => {
            guard.disarm();
            kill_process_tree(&mut child).await;
            None
        }
    };

    // On timeout the whole process group is killed; wait only a short time for
    // the pipes to close so a stuck descendant cannot block the call.
    let drain_timeout = if status.is_some() {
        Duration::from_secs(5)
    } else {
        Duration::from_millis(500)
    };
    let stdout = drain_pipe_task(stdout_task, drain_timeout).await;
    let stderr = drain_pipe_task(stderr_task, drain_timeout).await;
    Ok(ProcessOutput {
        status,
        stdout,
        stderr,
    })
}

/// Kills the process group on drop unless disarmed, so a cancelled host call
/// does not leave its command running.
struct ProcessGroupGuard {
    #[cfg(unix)]
    pid: Option<i32>,
}

impl ProcessGroupGuard {
    fn new(child: &tokio::process::Child) -> Self {
        #[cfg(unix)]
        {
            Self {
                pid: child.id().and_then(|pid| i32::try_from(pid).ok()),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = child;
            Self {}
        }
    }

    fn disarm(&mut self) {
        #[cfg(unix)]
        {
            self.pid = None;
        }
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            // A negative pid targets the process group from isolate_process_group.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
}

/// Byte limit for one captured output stream: four bytes per output character,
/// enough for any UTF-8 text up to the character limit.
pub(crate) fn output_byte_limit(max_output_chars: usize) -> usize {
    max_output_chars.saturating_mul(4).max(1)
}

/// Text added when an output stream hits its byte limit.
pub(crate) fn truncation_marker(max_bytes: usize) -> String {
    format!("\n… [output truncated at {max_bytes} bytes]")
}

/// Reads a pipe into memory but stores at most `max_bytes` bytes. The rest is
/// read and discarded so the child never blocks on a full pipe. When the limit
/// is hit, a truncation marker is appended so the reader can see the cut.
pub(crate) async fn read_pipe_async(
    pipe: Option<impl AsyncRead + Unpin>,
    max_bytes: usize,
) -> String {
    let Some(mut pipe) = pipe else {
        return String::new();
    };
    let mut stored = Vec::new();
    let mut truncated = false;
    let mut buffer = [0u8; 8192];
    loop {
        match pipe.read(&mut buffer).await {
            Ok(0) => break,
            Ok(read) => {
                if stored.len() < max_bytes {
                    let room = max_bytes - stored.len();
                    let take = read.min(room);
                    stored.extend_from_slice(&buffer[..take]);
                    if take < read {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let mut text = String::from_utf8_lossy(&stored).into_owned();
    if truncated {
        text.push_str(&truncation_marker(max_bytes));
    }
    text
}

/// Waits for a pipe reader task, giving up after `timeout`.
pub(crate) async fn drain_pipe_task(
    task: tokio::task::JoinHandle<String>,
    timeout: Duration,
) -> String {
    match tokio::time::timeout(timeout, task).await {
        Ok(Ok(text)) => text,
        _ => String::new(),
    }
}

/// Starts a command in its own process group so timeout cleanup can kill the
/// shell and the commands it started.
pub(crate) fn isolate_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    #[cfg(not(unix))]
    {
        let _ = cmd;
    }
}

/// Kills a child and, on Unix, its whole process group, then reaps it.
pub(crate) async fn kill_process_tree(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    {
        if let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
            // A negative pid targets the process group from isolate_process_group.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
}

/// Resolves a `read`/`list` path. `skill://<name>[/<path>]` URIs point into
/// an omp skill; any other value is a normal file system path.
fn resolve_read_path(host: &HostContext, input: &str) -> Result<PathBuf, String> {
    match crate::skills::resolve_uri(&host.cwd, input) {
        Some(resolved) => resolved.map(|(path, _)| path),
        None => Ok(resolve_path(&host.cwd, input)),
    }
}

fn read_file(host: &HostContext, payload: &Value) -> Result<Value, String> {
    let input =
        payload_str(payload, "path").ok_or_else(|| "read: `path` must be a string".to_string())?;
    let path = resolve_read_path(host, input)?;
    let file =
        std::fs::File::open(&path).map_err(|error| format!("read: {}: {error}", path.display()))?;
    let limit = output_byte_limit(host.max_output_chars);
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("read: {}: {error}", path.display()))?;
    let truncated = bytes.len() > limit;
    if truncated {
        bytes.truncate(limit);
    }
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if truncated {
        text.push_str(&truncation_marker(limit));
    }
    Ok(Value::String(truncate(&text, host.max_output_chars)))
}

fn write_file(host: &HostContext, payload: &Value) -> Result<Value, String> {
    let input =
        payload_str(payload, "path").ok_or_else(|| "write: `path` must be a string".to_string())?;
    let content = payload_str(payload, "content")
        .ok_or_else(|| "write: `content` must be a string".to_string())?;
    let path = resolve_path(&host.cwd, input);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("write: {}: {error}", parent.display()))?;
    }
    std::fs::write(&path, content)
        .map_err(|error| format!("write: {}: {error}", path.display()))?;
    Ok(json!({ "path": path.display().to_string(), "bytes": content.len() }))
}

fn list_dir(host: &HostContext, payload: &Value) -> Result<Value, String> {
    let input = payload_str(payload, "path").unwrap_or(".");
    let path = match crate::skills::resolve_uri(&host.cwd, input) {
        // `list("skill://name")` lists the skill folder; a sub-path lists that folder.
        Some(Ok((path, explicit))) => {
            if explicit {
                path
            } else {
                path.parent().map(Path::to_path_buf).unwrap_or(path)
            }
        }
        Some(Err(error)) => return Err(error),
        None => resolve_path(&host.cwd, input),
    };
    let entries =
        std::fs::read_dir(&path).map_err(|error| format!("list: {}: {error}", path.display()))?;
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let metadata = entry.metadata().ok();
        let kind = match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => "dir",
            Ok(file_type) if file_type.is_file() => "file",
            _ => "other",
        };
        let mut item = json!({ "name": entry.file_name().to_string_lossy(), "kind": kind });
        if let Some(size) = metadata.and_then(|meta| meta.is_file().then_some(meta.len())) {
            item["size"] = json!(size);
        }
        items.push(item);
    }
    items.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .cmp(b["name"].as_str().unwrap_or(""))
    });
    Ok(Value::Array(items))
}

async fn call_mcp_tool(host: &HostContext, payload: &Value) -> Result<Value, String> {
    let namespace = payload_str(payload, "namespace")
        .ok_or_else(|| "mcp: `namespace` must be a string".to_string())?;
    let method = payload_str(payload, "method")
        .ok_or_else(|| "mcp: `method` must be a string".to_string())?;
    let server = host
        .catalog
        .servers
        .iter()
        .find(|server| server.namespace == namespace)
        .ok_or_else(|| {
            format!("unknown MCP namespace `{namespace}`; call namespaces() to list them")
        })?;
    let tool = server
        .tools
        .iter()
        .find(|tool| tool.method == method)
        .ok_or_else(|| {
            format!(
                "unknown MCP method `{namespace}.{method}`; call namespaces() or search() to find tools"
            )
        })?;

    let args = payload.get("args").cloned().unwrap_or(Value::Null);
    let arguments: Map<String, Value> = match args {
        Value::Object(map) => map,
        Value::Null => Map::new(),
        other => {
            let mut map = Map::new();
            map.insert("input".to_string(), other);
            map
        }
    };

    let timeout_ms = payload
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(120_000)
        .clamp(100, 600_000);
    let name = tool.original_name.clone();
    let peer = server.peer.clone();
    let request = CallToolRequestParams::new(name).with_arguments(arguments);

    let response = tokio::time::timeout(Duration::from_millis(timeout_ms), peer.call_tool(request))
        .await
        .map_err(|_| format!("MCP tool `{namespace}.{method}` timed out after {timeout_ms} ms"))?
        .map_err(|error| format!("MCP tool `{namespace}.{method}` failed: {error}"))?;

    let value = serde_json::to_value(&response).map_err(|error| {
        format!("MCP tool `{namespace}.{method}` returned an unserializable result: {error}")
    })?;
    let is_error = value
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let texts: Vec<String> = value
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| block.get("text").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();

    if is_error {
        let message = if texts.is_empty() {
            "MCP tool returned an error".to_string()
        } else {
            texts.join("\n")
        };
        return Err(truncate(&message, host.max_output_chars));
    }
    if let Some(structured) = value.get("structuredContent")
        && !structured.is_null()
    {
        return Ok(structured.clone());
    }
    Ok(match texts.len() {
        0 => Value::Null,
        1 => Value::String(truncate(&texts[0], host.max_output_chars)),
        _ => Value::String(truncate(&texts.join("\n"), host.max_output_chars)),
    })
}

fn search(host: &HostContext, payload: &Value) -> Result<Value, String> {
    let query = payload_str(payload, "query").unwrap_or("").to_lowercase();
    let tokens: Vec<&str> = query.split_whitespace().collect();

    let mut entries: Vec<(String, String)> = Vec::new();
    for server in &host.catalog.servers {
        for tool in &server.tools {
            entries.push((
                format!("{}.{}", server.namespace, tool.method),
                tool.description.clone(),
            ));
        }
    }
    for (name, description) in BUILTINS {
        entries.push(((*name).to_string(), (*description).to_string()));
    }

    let mut results: Vec<(i32, String, String)> = Vec::new();
    for (path, description) in entries {
        let path_lower = path.to_lowercase();
        let description_lower = description.to_lowercase();
        let score: i32 = if tokens.is_empty() {
            1
        } else {
            tokens
                .iter()
                .map(|token| {
                    let mut score = 0;
                    if path_lower.contains(token) {
                        score += 3;
                    }
                    if description_lower.contains(token) {
                        score += 1;
                    }
                    score
                })
                .sum()
        };
        if score > 0 {
            results.push((score, path, description));
        }
    }
    results.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let total = results.len();
    let items: Vec<Value> = results
        .into_iter()
        .take(50)
        .map(|(_, path, description)| json!({ "path": path, "description": description }))
        .collect();
    Ok(json!({ "results": items, "total": total, "truncated": total > 50 }))
}

fn describe(host: &HostContext, payload: &Value) -> Result<Value, String> {
    let path = payload_str(payload, "path")
        .ok_or_else(|| "describe: `path` must be a string".to_string())?;

    for server in &host.catalog.servers {
        for tool in &server.tools {
            if path == format!("{}.{}", server.namespace, tool.method) {
                return Ok(json!({
                    "path": path,
                    "description": tool.description,
                    "inputSchema": tool.input_schema,
                }));
            }
        }
    }
    if let Some((name, description)) = BUILTINS.iter().find(|(name, _)| *name == path) {
        return Ok(json!({
            "path": name,
            "description": description,
            "inputSchema": { "type": "object" },
        }));
    }
    Err(format!(
        "unknown target `{path}`; call namespaces() or search(query) to find methods"
    ))
}

fn skills_list(host: &HostContext) -> Value {
    // The listing stays small: the full text of a skill is one `read` away, so
    // long descriptions would only bloat the model's context.
    const MAX_DESCRIPTION_CHARS: usize = 120;
    Value::Array(
        crate::skills::discover(&host.cwd)
            .into_iter()
            .map(|skill| {
                let description = if skill.description.chars().count() > MAX_DESCRIPTION_CHARS {
                    let head: String = skill
                        .description
                        .chars()
                        .take(MAX_DESCRIPTION_CHARS - 1)
                        .collect();
                    format!("{head}…")
                } else {
                    skill.description.clone()
                };
                json!({ "name": skill.name, "description": description })
            })
            .collect(),
    )
}

fn namespaces(host: &HostContext) -> Value {
    let servers: Vec<Value> = host
        .catalog
        .servers
        .iter()
        .map(|server| {
            json!({
                "namespace": server.namespace,
                "server": server.original_name,
                "tools": server.tools.iter().map(|tool| tool.method.clone()).collect::<Vec<_>>(),
            })
        })
        .collect();
    Value::Array(servers)
}

#[cfg(test)]
mod tests {
    use super::{read_pipe_async, truncation_marker};

    #[tokio::test]
    async fn read_pipe_adds_truncation_marker() {
        let data = vec![b'x'; 100];
        let text = read_pipe_async(Some(data.as_slice()), 10).await;
        assert!(text.starts_with("xxxxxxxxxx"), "text was: {text}");
        assert!(text.ends_with(&truncation_marker(10)), "text was: {text}");
        let full = read_pipe_async(Some(data.as_slice()), 100).await;
        assert_eq!(full.len(), 100);
        assert!(!full.contains("truncated"));
    }
}
