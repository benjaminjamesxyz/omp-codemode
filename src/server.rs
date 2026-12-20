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

pub const TOOL_DESCRIPTION: &str = r#"Call as `mcp__codemode_codemode -j '{"code":"async () => { ... }"}'`. Write ONE JavaScript async arrow function in `code` that does all the work and returns only the final value; do not probe first. Each call gets a fresh QuickJS sandbox (ES2023, no Node APIs, no direct network).

Helpers (await inside the cell):
- `sh(cmd, {timeout_ms?, cwd?})` -> {exitCode, stdout, stderr}; a non-zero exit does not throw
- `read(path)` -> text; `write(path, content)` -> {path, bytes}; `list(path)` -> [{name, kind, size?}]
- `skills()` -> [{name, description}]; `read("skill://<name>")` -> skill text; `read("skill://<name>/<path>")` -> a file in the skill folder
- `namespaces()` -> upstream MCP namespaces and methods; `upstreamErrors()` -> servers that failed to connect; each upstream method is `await <namespace>.<method>(args)`
- `search(q)` / `describe(path)` -> find MCP methods and helpers; `describe` returns the JSON Schema
- `omp.read(p)`, `omp.grep(re, opts)`, `omp.find(q, opts)`, `omp.webSearch(q, opts)` -> omp's own tools; `omp` must be on PATH
- `console.log(...)` / `print(...)` -> captured into the output

Example:
```js
async () => {
  const found = await sh("grep -rn refreshToken src");
  return found.stdout.split("\n").filter(Boolean).slice(0, 20);
}
```

Rules: `code` is one function (`async () => { ... }`) or a body with `return`; the result is clipped at 16000 characters, so return a summary, not raw payloads; default timeout 30000 ms, max 600000 ms; helpers and MCP tools throw JavaScript errors, so catch them in code."#;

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
