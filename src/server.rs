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
use std::sync::Arc;

use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::*,
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use tokio::sync::Semaphore;

use crate::{exec, host::HostContext};

/// Default limit on cells that run at the same time. Each cell can use up to
/// 128 MiB of QuickJS heap.
pub const DEFAULT_MAX_CONCURRENT_CELLS: usize = 4;

fn max_concurrent_cells() -> usize {
    std::env::var("OMP_CODEMODE_MAX_CONCURRENT")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value >= 1)
        .map(|value| value.min(64))
        .unwrap_or(DEFAULT_MAX_CONCURRENT_CELLS)
}

pub const TOOL_DESCRIPTION: &str = r#"Call as `mcp__codemode_codemode -j '{"code":"async () => { ... }"}'`. Code Mode for omp: use this single tool for tool work. Write ONE JavaScript async arrow function in `code` that calls connectors, loops or filters results, and returns only the final value. The function runs in an embedded QuickJS sandbox (fresh state per call, ES2023, no Node APIs or direct network).

Example:
```js
async () => {
  const found = await sh("grep -rn refreshToken src");
  return found.stdout.split("\n").filter(Boolean).slice(0, 20);
}
```

Available inside the cell:
- `await sh(command, { timeout_ms?, cwd? })` runs a shell command and returns `{ exitCode, stdout, stderr }`. Relative paths use the working directory. A non-zero exit does not throw; check `exitCode`. Very large output is cut and ends with a truncation marker.
- `await read(path)` returns a UTF-8 text file. `await write(path, content)` returns `{ path, bytes }`. `await list(path)` returns `[{ name, kind, size? }]`.
- omp skills: `await skills()` lists skills as `[{ name, description }]`. `await read("skill://<name>")` returns a skill's SKILL.md text and `await read("skill://<name>/<path>")` reads a file inside the skill folder. If a skill matches the task, read it in the same cell and follow it there.
- Upstream MCP servers are exposed as globals automatically: every stdio or HTTP server in omp's own MCP config files (except this Code Mode server) becomes a namespace. Each method is `await <namespace>.<method>(args)` and returns structured content, text, or throws on error. Call `await namespaces()` for the namespace and method names, and `await upstreamErrors()` for servers that failed to connect.
- omp tools through the omp CLI: `await omp.read(path)` runs omp's read tool (files, `:sel` selectors, URLs, archives, `skill://`). `await omp.grep(pattern, { path?, glob?, limit?, context?, files?, count?, no_gitignore? })`, `await omp.find(query, { path?, keyword?, offline? })`, and `await omp.webSearch(query, { limit?, recency?, compact? })` run omp's grep, find, and web search commands. They need `omp` on PATH (or `OMP_CODEMODE_OMP`). Session-only tools (`task`, `todo`, `ask`) cannot be called from inside a cell.
- Discovery: `await search(query)` finds MCP methods and helpers, and `await describe(path)` returns the description and JSON Schema for `namespace.method` or a helper name. Use them before calling unfamiliar methods.
- `console.log(...)` and `print(...)` capture text into the returned output. The function's returned value is printed as text or pretty JSON.

Rules:
- Put the whole plan in one function: use loops and branches, keep intermediate data in code, and return a small final value. The result is clipped at 16000 characters, so return a summary, not raw payloads.
- `code` must be one function (`async () => { ... }`) or a body with `return`.
- Pass `timeout_ms` for slow work. The default is 30000 ms; the maximum is 600000 ms.
- MCP tools and helpers throw JavaScript errors on failure; catch them in code if you want to handle the failure."#;

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct CodemodeParams {
    /// One JavaScript async arrow function (or a body with `return`). Its return value is printed back.
    pub code: String,
    /// Timeout in milliseconds for this call. Default 30000; maximum 600000.
    pub timeout_ms: Option<u64>,
}

#[derive(Clone)]
pub struct CodemodeServer {
    host: Arc<HostContext>,
    cell_slots: Arc<Semaphore>,
    #[allow(dead_code)]
    tool_router: ToolRouter<CodemodeServer>,
}

#[tool_router]
impl CodemodeServer {
    pub fn new(host: Arc<HostContext>) -> Self {
        Self {
            host,
            cell_slots: Arc::new(Semaphore::new(max_concurrent_cells())),
            tool_router: Self::tool_router(),
        }
    }

    #[tool(description = TOOL_DESCRIPTION)]
    async fn codemode(
        &self,
        Parameters(params): Parameters<CodemodeParams>,
    ) -> Result<CallToolResult, McpError> {
        let timeout_ms = params.timeout_ms.unwrap_or(30_000).clamp(100, 600_000);
        // Hold a slot for the whole cell so concurrent calls are bounded.
        let _slot = match self.cell_slots.clone().acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => {
                return Ok(CallToolResult::error(vec![ContentBlock::text(
                    "Code Mode: server is shutting down".to_string(),
                )]));
            }
        };
        let host = self.host.clone();
        let code = params.code;
        let result =
            tokio::task::spawn_blocking(move || exec::run_cell(&code, timeout_ms, host)).await;
        match result {
            Ok(Ok(output)) => Ok(CallToolResult::success(vec![ContentBlock::text(output)])),
            Ok(Err(message)) => Ok(CallToolResult::error(vec![ContentBlock::text(message)])),
            Err(error) => Ok(CallToolResult::error(vec![ContentBlock::text(format!(
                "Code Mode task failed: {error}"
            ))])),
        }
    }
}

#[tool_handler]
impl ServerHandler for CodemodeServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("omp-codemode", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Code Mode MCP server: one `codemode` tool runs model-written JavaScript against shell commands, files, omp skills, and the MCP servers configured for omp."
                    .to_string(),
            )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult {
            tools: self.tool_router.list_all(),
            ..Default::default()
        })
    }
}
