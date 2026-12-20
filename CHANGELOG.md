# Changelog

## 0.1.0

- Standalone MCP server that exposes one `codemode` tool and runs model-written JavaScript in QuickJS (rquickjs 0.15).
- Host helpers: `sh`, `read`, `write`, `list`, `search`, `describe`, `namespaces`, `upstreamErrors`, `skills`, and omp CLI helpers (`omp.read`, `omp.grep`, `omp.find`, `omp.webSearch`).
- Automatic upstream MCP discovery from omp's own MCP config files (native, Claude project, Codex project, root fallback), plus an optional `--config` file.
- Stdio and Streamable HTTP upstream transports; TLS uses rustls with the `ring` provider (no cmake needed).
- omp skill discovery, collision naming, Agent Plugins standard packages, Claude marketplace plugins, and `skill://` reads confined to the skill folder.
- Limits: bounded process output and log capture, process-group kill on `sh` timeout, cell concurrency limit, redacted URL secrets on every log line written to stderr.
- A cell returns at most 16000 characters to the model (`OMP_CODEMODE_MAX_RESULT_CHARS`), so one call cannot flood the model's context with a raw payload.
- Smaller tool description (3725 -> 1543 characters) and trimmed skill descriptions, so the help text and the skill listing stay cheap in the model's context.
- Licensed under the GNU General Public License version 2 only.
- Community docs: `CONTRIBUTING.md`, `SECURITY.md`, bug and feature issue forms, and a pull request template.
