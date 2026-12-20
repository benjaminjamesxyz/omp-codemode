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
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use rquickjs::{Context, Ctx, Function, Runtime};

use crate::host::HostContext;

/// Caps on buffered log output from one cell.
const MAX_LOG_LINES: usize = 2000;
const MAX_LOG_BYTES: usize = 1024 * 1024;

#[derive(Default)]
struct ExecState {
    result: Option<String>,
    error: Option<String>,
    logs: Vec<String>,
    log_bytes: usize,
    done: bool,
}

fn truncate_to_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Removes one surrounding Markdown code fence and returns the trimmed source.
pub fn strip_code_fences(input: &str) -> String {
    let trimmed = input.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        // Skip the optional language tag up to the first newline.
        if let Some(newline) = rest.find('\n') {
            let body = &rest[newline + 1..];
            if let Some(inner) = body.strip_suffix("```") {
                return inner.trim().to_string();
            }
        }
    }
    trimmed.to_string()
}

/// Returns true when `source` is one function expression (arrow or `function`)
/// rather than a statement body.
pub fn is_function_expression(source: &str) -> bool {
    let source = source.trim_start();
    if let Some(rest) = source.strip_prefix("async")
        && rest
            .chars()
            .next()
            .is_none_or(|ch| ch.is_whitespace() || ch == '(' || ch == 'f')
    {
        let rest = rest.trim_start();
        if rest.starts_with("function")
            && rest[8..]
                .chars()
                .next()
                .is_none_or(|ch| !ch.is_ascii_alphanumeric() && ch != '_' && ch != '$')
        {
            return true;
        }
        if rest.starts_with('(') {
            return paren_group_followed_by_arrow(rest);
        }
        return identifier_followed_by_arrow(rest);
    }
    if source.starts_with("function")
        && source[8..]
            .chars()
            .next()
            .is_none_or(|ch| !ch.is_ascii_alphanumeric() && ch != '_' && ch != '$')
    {
        return true;
    }
    if source.starts_with('(') {
        if paren_group_followed_by_arrow(source) {
            return true;
        }
        // A whole expression wrapped in parentheses, e.g. `(async () => x)`.
        if let Some(inner) = strip_wrapping_parens(source) {
            return is_function_expression(inner);
        }
        return false;
    }
    identifier_followed_by_arrow(source)
}

fn paren_group_followed_by_arrow(source: &str) -> bool {
    let mut depth = 0usize;
    for (index, ch) in source.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return source[index + 1..].trim_start().starts_with("=>");
                }
            }
            _ => {}
        }
    }
    false
}

/// If the first `(` matches the last character, returns the text inside.
fn strip_wrapping_parens(source: &str) -> Option<&str> {
    let mut depth = 0usize;
    let mut close_index = None;
    for (index, ch) in source.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    close_index = Some(index);
                    break;
                }
            }
            _ => {}
        }
    }
    let close_index = close_index?;
    if source[close_index + 1..].trim().is_empty() && close_index > 1 {
        Some(&source[1..close_index])
    } else {
        None
    }
}

fn identifier_followed_by_arrow(source: &str) -> bool {
    let mut end = 0;
    for (index, ch) in source.char_indices() {
        let valid = ch.is_ascii_alphanumeric() || ch == '_' || ch == '$';
        if !valid {
            break;
        }
        end = index + ch.len_utf8();
    }
    if end == 0 {
        return false;
    }
    let first = source.chars().next().unwrap_or('0');
    if first.is_ascii_digit() {
        return false;
    }
    source[end..].trim_start().starts_with("=>")
}

fn strip_trailing_semicolons(source: &str) -> &str {
    source.trim_end().trim_end_matches(';').trim_end()
}

/// Builds the QuickJS prelude: host helpers, MCP namespaces, and logging.
pub fn build_prelude(host: &HostContext) -> String {
    let mut js = String::new();
    js.push_str(
        r#"(function () {
  const __serialize = (value) => {
    if (value === undefined) return undefined;
    if (typeof value === "string") return value;
    try {
      const text = JSON.stringify(value, null, 2);
      return text === undefined ? String(value) : text;
    } catch {
      return String(value);
    }
  };
  globalThis.__omp_serialize = __serialize;
  const host = (action, payload) => {
    const raw = __omp_host(action, JSON.stringify(payload === undefined ? {} : payload));
    const envelope = JSON.parse(raw);
    if (!envelope.ok) throw new Error(envelope.error || "host call failed");
    return envelope.value;
  };
  globalThis.sh = (command, options) => host("sh", Object.assign({ command: String(command) }, options || {}));
  globalThis.read = (path) => host("read", { path: String(path) });
  globalThis.write = (path, content) => host("write", { path: String(path), content: String(content) });
  globalThis.list = (path) => host("list", { path: String(path === undefined ? "." : path) });
  globalThis.search = (query) => host("search", { query: String(query === undefined ? "" : query) });
  globalThis.describe = (path) => host("describe", { path: String(path) });
  globalThis.namespaces = () => host("namespaces", {});
  globalThis.upstreamErrors = () => host("upstream_errors", {});
  globalThis.skills = () => host("skills", {});
  globalThis.omp = Object.freeze({
    read: (path) => host("omp_read", { path: String(path) }),
    grep: (pattern, options) => host("omp_grep", Object.assign({ pattern: String(pattern) }, options || {})),
    find: (query, options) => host("omp_find", Object.assign({ query: String(query) }, options || {})),
    webSearch: (query, options) => host("omp_search", Object.assign({ query: String(query) }, options || {})),
  });
  const log = (...args) => __omp_log(args.map((arg) => {
    const text = __serialize(arg);
    return text === undefined ? "undefined" : text;
  }).join(" "));
  globalThis.print = log;
  globalThis.console = { log, info: log, warn: log, error: log, debug: log };
"#,
    );

    for server in &host.catalog.servers {
        js.push_str(&format!(
            "  globalThis[{}] = Object.freeze({{\n",
            serde_json::to_string(&server.namespace).unwrap_or_else(|_| "\"\"".to_string())
        ));
        for tool in &server.tools {
            js.push_str(&format!(
                "    {}: (args) => host(\"mcp\", {{ namespace: {}, method: {}, args: args === undefined ? {{}} : args }}),\n",
                serde_json::to_string(&tool.method).unwrap_or_else(|_| "\"\"".to_string()),
                serde_json::to_string(&server.namespace).unwrap_or_else(|_| "\"\"".to_string()),
                serde_json::to_string(&tool.method).unwrap_or_else(|_| "\"\"".to_string()),
            ));
        }
        js.push_str("  });\n");
    }

    js.push_str("})();");
    js
}

/// Builds the full QuickJS script for one Code Mode call.
pub fn build_script(raw_code: &str, host: &HostContext) -> Result<String, String> {
    let source = strip_code_fences(raw_code);
    if source.is_empty() {
        return Err(
            "Code Mode: `code` is empty. Write one JavaScript async arrow function that returns the final value."
                .to_string(),
        );
    }
    let invocation = if is_function_expression(&source) {
        format!("({})()", strip_trailing_semicolons(&source))
    } else {
        format!("(async () => {{\n{source}\n}})()")
    };
    let prelude = build_prelude(host);
    Ok(format!(
        r#"{prelude}
(async () => {{
  try {{
    const __omp_result = await {invocation};
    __omp_done(__omp_serialize(__omp_result));
  }} catch (error) {{
    let __omp_text;
    try {{
      __omp_text = String(error);
      if (error && error.stack && !String(error.stack).startsWith(__omp_text)) {{
        __omp_text += "\n" + error.stack;
      }}
    }} catch {{
      __omp_text = "JavaScript error: unknown thrown value";
    }}
    __omp_error(__omp_text);
  }}
}})();"#
    ))
}

fn describe_js_error(ctx: &Ctx<'_>, error: rquickjs::Error) -> String {
    match error {
        rquickjs::Error::Exception => {
            let caught = ctx.catch();
            let message = caught
                .as_exception()
                .and_then(|exception| exception.message())
                .or_else(|| caught.as_string().and_then(|value| value.to_string().ok()))
                .unwrap_or_else(|| "JavaScript exception".to_string());
            format!("JavaScript error: {message}")
        }
        other => format!("JavaScript error: {other}"),
    }
}

/// Runs one Code Mode call in a fresh QuickJS runtime and returns its output.
///
/// The model code may be an async arrow function (`async () => { ... }`) or a
/// statement body with `return`.
pub fn run_cell(raw_code: &str, timeout_ms: u64, host: Arc<HostContext>) -> Result<String, String> {
    let script = build_script(raw_code, &host)?;
    let runtime =
        Runtime::new().map_err(|error| format!("Code Mode: failed to start JS engine: {error}"))?;
    runtime.set_memory_limit(128 * 1024 * 1024);
    runtime.set_max_stack_size(1024 * 1024);

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let timed_out = Arc::new(AtomicBool::new(false));
    let timeout_flag = timed_out.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        if Instant::now() >= deadline {
            timeout_flag.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    })));

    let state = Arc::new(Mutex::new(ExecState::default()));
    let context = Context::full(&runtime)
        .map_err(|error| format!("Code Mode: failed to create JS context: {error}"))?;

    let eval_result: Result<(), String> = context.with(|ctx| {
        let globals = ctx.globals();

        {
            let host = host.clone();
            let bridge = Function::new(
                ctx.clone(),
                move |action: String, payload: String| -> String {
                    crate::host::dispatch(&action, &payload, &host)
                },
            )
            .map_err(|error| format!("Code Mode: failed to register host bridge: {error}"))?;
            globals
                .set("__omp_host", bridge)
                .map_err(|error| format!("Code Mode: failed to register host bridge: {error}"))?;
        }
        {
            let state = state.clone();
            let log_fn = Function::new(ctx.clone(), move |line: String| {
                let mut state = state.lock().unwrap();
                if state.logs.len() >= MAX_LOG_LINES || state.log_bytes >= MAX_LOG_BYTES {
                    return;
                }
                let remaining = MAX_LOG_BYTES - state.log_bytes;
                if line.len() <= remaining {
                    state.log_bytes += line.len();
                    state.logs.push(line);
                } else {
                    let part = truncate_to_bytes(&line, remaining).to_string();
                    state.log_bytes = MAX_LOG_BYTES;
                    if !part.is_empty() {
                        state.logs.push(part);
                    }
                    if state.logs.len() < MAX_LOG_LINES {
                        state.logs.push("… [logs truncated]".to_string());
                    }
                }
            })
            .map_err(|error| format!("Code Mode: failed to register log bridge: {error}"))?;
            globals
                .set("__omp_log", log_fn)
                .map_err(|error| format!("Code Mode: failed to register log bridge: {error}"))?;
        }
        {
            let state = state.clone();
            let done_fn = Function::new(ctx.clone(), move |value: Option<String>| {
                let mut state = state.lock().unwrap();
                state.result = Some(value.unwrap_or_default());
                state.done = true;
            })
            .map_err(|error| format!("Code Mode: failed to register result bridge: {error}"))?;
            globals
                .set("__omp_done", done_fn)
                .map_err(|error| format!("Code Mode: failed to register result bridge: {error}"))?;
        }
        {
            let state = state.clone();
            let error_fn = Function::new(ctx.clone(), move |message: String| {
                let mut state = state.lock().unwrap();
                state.error = Some(message);
                state.done = true;
            })
            .map_err(|error| format!("Code Mode: failed to register error bridge: {error}"))?;
            globals
                .set("__omp_error", error_fn)
                .map_err(|error| format!("Code Mode: failed to register error bridge: {error}"))?;
        }

        if let Err(error) = ctx.eval::<(), _>(script) {
            if timed_out.load(Ordering::SeqCst) {
                return Err(format!(
                    "Code Mode: execution timed out after {timeout_ms} ms"
                ));
            }
            return Err(describe_js_error(&ctx, error));
        }

        loop {
            let finished = {
                let state = state.lock().unwrap();
                state.done || state.error.is_some()
            };
            if finished {
                break;
            }
            if timed_out.load(Ordering::SeqCst) || Instant::now() >= deadline {
                return Err(format!(
                    "Code Mode: execution timed out after {timeout_ms} ms"
                ));
            }
            match ctx.drain_jobs() {
                Ok(()) => {}
                Err(_) => break,
            }
            // A pending promise that never settles leaves no job to run. Wait
            // for the deadline instead of spinning.
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    });

    eval_result?;

    let state = state.lock().unwrap();
    if let Some(error) = &state.error {
        return Err(error.clone());
    }
    if timed_out.load(Ordering::SeqCst) && !state.done {
        return Err(format!(
            "Code Mode: execution timed out after {timeout_ms} ms"
        ));
    }

    let mut output = state.logs.join("\n");
    if let Some(result) = &state.result
        && !result.is_empty()
    {
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(result);
    }
    if output.is_empty() {
        output.push_str("(no output)");
    }
    let total = output.chars().count();
    if total > host.max_result_chars {
        let clipped: String = output.chars().take(host.max_result_chars).collect();
        return Ok(format!("{clipped}\n… [truncated, {total} chars total]"));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::{is_function_expression, strip_code_fences};

    #[test]
    fn strips_fences() {
        assert_eq!(
            strip_code_fences("```js\nasync () => 1\n```"),
            "async () => 1"
        );
        assert_eq!(strip_code_fences("```\nreturn 1;\n```"), "return 1;");
        assert_eq!(strip_code_fences("  return 1;  "), "return 1;");
    }

    #[test]
    fn detects_function_expressions() {
        assert!(is_function_expression("async () => 1"));
        assert!(is_function_expression("async x => x + 1"));
        assert!(is_function_expression("(x) => x"));
        assert!(is_function_expression("x => x"));
        assert!(is_function_expression("async function run() {}"));
        assert!(is_function_expression("function () { return 1; }"));
        assert!(is_function_expression("(async () => ({ ok: true }))"));
        assert!(is_function_expression("async\n() => 1"));
    }

    #[test]
    fn rejects_statement_bodies() {
        assert!(!is_function_expression("const x = 1;\nreturn x;"));
        assert!(!is_function_expression(
            "return await tool.read({ path: 'a' });"
        ));
        assert!(!is_function_expression("asyncThing(1)"));
        assert!(!is_function_expression("(await read('a')).text"));
    }
}
