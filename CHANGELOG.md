# Changelog

## 0.1.0

- Standalone MCP server that exposes one `codemode` tool and runs model-written JavaScript in QuickJS (rquickjs 0.15).
- Host helpers: `sh`, `read`, `write`, `list`, `search`, `describe`, `namespaces`, `upstreamErrors`, `skills`, and omp CLI helpers (`omp.read`, `omp.grep`, `omp.find`, `omp.webSearch`).
- Automatic upstream MCP discovery from omp's own MCP config files (native, Claude project, Codex project, root fallback), plus an optional `--config` file.
- Stdio and Streamable HTTP upstream transports; TLS uses rustls with the `ring` provider (no cmake needed).
- omp skill discovery, collision naming, Agent Plugins standard packages, Claude marketplace plugins, and `skill://` reads confined to the skill folder.
- Limits: bounded process output and log capture, process-group kill on `sh` timeout, cell concurrency limit, redacted URL secrets on every log line written to stderr.
- A cell returns at most 8000 characters to the model (`OMP_CODEMODE_MAX_RESULT_CHARS`), so one call cannot flood the model's context with a raw payload. Returned objects are serialized as compact JSON (about 13% fewer tokens than pretty JSON).
- Shell commands, upstream MCP calls, and `omp.*` helpers run fully async: tokio process and timers, async pipe reads, and no `block_on`. The 15 ms wait poll for shell commands is gone, so `sh("true")` dropped from about 17 ms to about 1.8 ms.
- Parallel calls in one cell: `sh`, upstream MCP calls, and `omp.*` are now async on the host, so `Promise.all([...])` runs independent calls at the same time instead of one after another. At most one host call per CPU core runs at once across all cells (the core count is read from the machine, clamped to 4–64), and a scheduler shares those slots: dependent calls the cell is waiting on go before queued batch calls, cells take turns so one large batch cannot starve another cell, and calls in one cell keep their start order. The tool description tells the model to use `Promise.all` for independent calls and keep dependent calls in order.
- Pending host calls are cancelled when a cell ends or times out, so no shell command or upstream request is left running.
- Error text is clipped to the result limit (`OMP_CODEMODE_MAX_RESULT_CHARS`), so a thrown string cannot send an unbounded payload back to the model.
- Smaller tool surface: tool description 1543 -> 1361 characters (430 -> 387 tokens), tool listing 563 -> 513 tokens per turn, shorter parameter docs and server instructions.
- Smaller tool description (3725 -> 1543 characters) and trimmed skill descriptions, so the help text and the skill listing stay cheap in the model's context.
- Licensed under the GNU General Public License version 2 only.
- Community docs: `CONTRIBUTING.md`, `SECURITY.md`, bug and feature issue forms, and a pull request template.
