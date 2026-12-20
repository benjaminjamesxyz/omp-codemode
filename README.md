# omp-codemode (Rust)

[![CI](https://github.com/benjaminjamesxyz/omp-codemode/actions/workflows/ci.yml/badge.svg)](https://github.com/benjaminjamesxyz/omp-codemode/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/omp-codemode.svg)](https://crates.io/crates/omp-codemode)
[![license](https://img.shields.io/crates/l/omp-codemode.svg)](https://github.com/benjaminjamesxyz/omp-codemode/blob/main/LICENSE)

Code Mode for the [omp](https://github.com/can1357/oh-my-pi) coding agent, written in Rust (MSRV 1.89, tested on stable 1.100.1).

omp loads extensions only from TypeScript/JavaScript, so the Rust build runs as a **standalone MCP server** that omp starts from its MCP config. The server exposes one tool, `codemode` (omp shows it as `mcp__codemode_codemode`). The model writes one JavaScript async function per call; the server runs it in an embedded QuickJS sandbox and gives that code access to:

- shell commands (`sh`),
- files (`read`, `write`, `list`),
- omp skills (`skills()`, `read("skill://<name>")`),
- every tool from the stdio and HTTP (streamable HTTP) MCP servers already configured for omp, as JavaScript namespaces,
- omp's own CLI tools (`omp.read`, `omp.grep`, `omp.find`, `omp.webSearch`).

The model can combine skills, shell, files, and MCP tools, loop and branch in one cell, and return only the final value, so raw tool output stays out of the model context. This also saves tokens: the model sees one small tool definition instead of every upstream tool schema, and gets one small result instead of every raw tool output. After the one entry in `.omp/mcp.json`, no other config change is needed: the server reads omp's own MCP and skill setup automatically.

## Install

```sh
cargo install omp-codemode
```

The binary lands in `~/.cargo/bin/omp-codemode`. It needs no cmake or C toolchain: TLS uses rustls with the `ring` provider.

To build from source instead:

```sh
git clone https://github.com/benjaminjamesxyz/omp-codemode
cd omp-codemode
cargo build --release
```

The binary is `target/release/omp-codemode`. It uses `rmcp` 3 (official Rust MCP SDK) and `rquickjs` 0.15 (QuickJS bindings).

## Connect it to omp

Add the server to your omp MCP config (`.omp/mcp.json` in the project, or the user-level `~/.omp/agent/mcp.json`):

```json
{
  "mcpServers": {
    "codemode": {
      "command": "/home/you/.cargo/bin/omp-codemode"
    }
  }
}
```

Use the absolute path of your installed binary (`~/.cargo/bin/omp-codemode` after `cargo install`, or `target/release/omp-codemode` from a source build).

That is the only entry you need. The other MCP servers in the same file, your user-level MCP config, your skills, and shell commands are all available inside the cell automatically; the Code Mode entry itself is skipped as an upstream server.

omp then lists `mcp__codemode_codemode`. omp 19.8.4 mounts MCP tools as bash tool commands by default: the name is listed under "MCP Tool Commands" in the system prompt, and the model runs it inside `bash` as `mcp__codemode_codemode -j '{"code":"..."}'`. To expose it as a top-level API tool instead, add this to the project's `.omp/config.yml`:

```yaml
tools:
  commands: false
```

Note: this setting also makes omp hide its own review tools. Leave the block out if you want to keep them.

With that setting, `mcp__codemode_codemode` appears in the tool list the model receives, and the model calls it directly with `{ "code": "..." }`.

Code Mode works best when the model uses this one tool for other tools too. That is a prompt-level choice: no config change is required. If you want to push it further, tell the model to always use `mcp__codemode_codemode`.

## Upstream MCP servers (automatic)

The server loads upstream MCP servers from omp's own config files, so you do not have to copy or repeat them. It reads these files in this order; when two files define the same server name, the earlier file wins:

1. `--config <path>`, `$OMP_CODEMODE_CONFIG`, or `./.omp/codemode.json` (optional extra file; if you name one with `--config` or `$OMP_CODEMODE_CONFIG` and it does not exist or is invalid, startup fails)
2. project `.omp/mcp.json` and `.omp/.mcp.json` (omp native)
3. user `mcp.json` and `.mcp.json` in the omp agent dir (`$PI_CODING_AGENT_DIR`, or `~/.omp/agent`, or `~/.omp/profiles/<profile>/agent` for a named profile)
4. project `.claude/.mcp.json` and `.claude/mcp.json` (Claude project config)
5. project `.codex/config.toml` (`[mcp_servers.<name>]` tables)
6. project root `mcp.json` and `.mcp.json`

The JSON format is the same `mcpServers` map omp uses:

```json
{
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-github"],
      "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "${GH_TOKEN}" }
    },
    "remote": {
      "type": "http",
      "url": "https://mcp.example.com/mcp",
      "headers": { "Authorization": "Bearer ${MCP_TOKEN}" }
    }
  }
}
```

- Supported fields: `command`, `args`, `env`, `cwd`, `enabled` (`false`, `"false"`, or `"0"` skips it), `type` (`"stdio"` default, or `"http"`), `url`, `headers`.
- `type: "http"` uses Streamable HTTP; an entry with only `url` is treated as HTTP too. Static `headers` are sent on every request. `type: "sse"` (legacy HTTP+SSE) is not supported by rmcp and is skipped with a message on stderr.
- `command`, `args`, `env` values, `cwd`, `url`, and header values expand `${VAR}` and `${VAR:-default}` from the server's environment.
- Top-level `disabledServers` removes a server; `enabledServers` turns an `enabled: false` entry back on. `disabledServers` wins.
- Code Mode entries (command name `omp-codemode` or this binary) are skipped, so the server never starts itself.
- A missing auto-discovered file is ignored, and a malformed auto-discovered file is skipped with a warning on stderr. An explicit `--config <path>` or `$OMP_CODEMODE_CONFIG` file must exist and be valid: a missing or malformed explicit file is fatal and the server exits with an error.
- If a server fails to start, the others still work; the failure is logged to stderr. Use `await namespaces()` to see what connected and `await upstreamErrors()` to see which servers failed and why.
- Each server becomes a JavaScript global named after the server; each tool becomes a method. Names are sanitized to valid identifiers: `list-pull.requests` becomes `list_pull_requests`, `3d-render` becomes `_3d_render`, reserved words get a trailing `_`.
- The cell also gets omp's skills automatically (see below), the `sh`, `read`, `write`, and `list` helpers, and the omp CLI helpers.

## What the model can write

`code` is one JavaScript async arrow function (or a body with `return`). Put the whole task in that one function; the cell makes all the tool calls and the model gets back only the return value:

```js
async () => {
  // 1. shell command
  const found = await sh("grep -rln refreshToken src");
  const files = found.stdout.split("\n").filter(Boolean);
  // 2. one upstream MCP call per file, chained in a loop
  const issues = [];
  for (const file of files) {
    const result = await github.search_issues({ query: `repo:acme/web ${file}` });
    issues.push({ file, hits: result.length });
  }
  // 3. write the summary, read it back, return a small final value
  await write("refresh-token-report.json", JSON.stringify(issues));
  const saved = await read("refresh-token-report.json");
  return { files: files.length, issues, savedBytes: saved.length };
}
```

Inside the cell:

| Helper | Result |
| --- | --- |
| `await sh(command, { timeout_ms?, cwd? })` | `{ exitCode, stdout, stderr }`. Non-zero exit does not throw. Default timeout 30000 ms. |
| `await read(path)` | UTF-8 text of a file. Also accepts `skill://<name>` and `skill://<name>/<path>`. |
| `await write(path, content)` | `{ path, bytes }` (creates parent folders). |
| `await list(path)` | `[{ name, kind, size? }]`, sorted by name. Also accepts `skill://<name>`. |
| `await skills()` | `[{ name, description }]` for omp skills found on disk; descriptions are trimmed to 120 characters — read the full one with `read("skill://<name>")`. |
| `await omp.read(path)` | Runs omp's read tool through the omp CLI. Accepts files, `:sel` selectors, URLs, archives, and `skill://` URIs. |
| `await omp.grep(pattern, { path?, glob?, limit?, context?, files?, count?, no_gitignore? })` | Runs `omp grep` and returns the matches as text. |
| `await omp.find(query, { path?, keyword?, hidden?, json?, offline?, quiet? })` | Runs `omp find` (semantic search). |
| `await omp.webSearch(query, { limit?, recency?, model?, compact? })` | Runs `omp search` (web search). |
| `await namespaces()` | `[{ namespace, server, tools: ["method", ...] }]` for connected MCP servers. |
| `await upstreamErrors()` | `[string]`: one message for each upstream MCP server that failed to connect. |
| `await search(query)` | `{ results: [{ path, description }], total, truncated }` over MCP tools and helpers. |
| `await describe(path)` | `{ path, description, inputSchema }` for `namespace.method` or a helper name. |
| `await <namespace>.<method>(args)` | Upstream MCP tool result (structured content, text, or throws on error). |
| `console.log(...)`, `print(...)` | Captured into the returned output. |

The returned value is printed as plain text or compact JSON. Thrown JavaScript errors are returned as MCP tool errors (`isError: true`) with the message and stack.

Independent calls run at the same time. `sh`, upstream MCP methods, and `omp.*` return promises that start work as soon as they are called, so `await Promise.all([sh("a"), sh("b")])` runs both at once. The other helpers (`read`, `write`, `list`, `search`, `describe`, `namespaces`, `upstreamErrors`, `skills`) finish before they return.

Use `Promise.all` only for calls that do not depend on each other and do not write the same files or state. Calls that need another call's result, or must happen in a set order, stay as separate `await` lines; they run one after another.

```js
async () => {
  // independent: all three run at the same time
  const [issues, users, log] = await Promise.all([
    github.list_issues({ repo: "acme/web" }),
    slack.list_users({}),
    sh("git log -5 --oneline"),
  ]);
  // dependent: the commit message needs the issue title
  const title = issues[0].title;
  return await sh(`git commit -m ${JSON.stringify(title)}`);
}
```

## Skills

The cell can use omp skills in the same call as other tools. `skills()` lists the skills found on disk, and `read("skill://<name>")` returns the skill's `SKILL.md`; `read("skill://<name>/<path>")` reads a file inside the skill folder. `list("skill://<name>")` lists the skill folder.

Skill lookup follows omp's priority order:

1. `.omp/skills/<dir>/SKILL.md` in the working directory and its ancestors, then `<agent dir>/skills` (native)
2. omp extension packages: `extensions:` from omp settings and enabled plugins in `<plugins>/node_modules` (`omp-plugins`)
3. `.claude/skills/<dir>/SKILL.md` in the working directory and its ancestors
4. Agent Plugins standard packages from the Claude plugin registries and omp extension packages (`agent-plugins`). A root `plugin.json` with `$schema` `https://agent-plugins.org/schemas/1.0.0/plugin.schema.json` selects this source. It loads `skills/<name>/SKILL.md`, checks the closed Agent Skills frontmatter fields, uses the skill folder as the name, and uses the manifest `name` as the namespace. Invalid standard packages are skipped.
5. Claude marketplace plugins from `installed_plugins.json` (`claude-plugins`). A root `marketplace.json` entry with `source: "./"` can list `skills` paths; those paths replace the shared `skills/` folder scan.
6. `.agent/skills` and `.agents/skills` (project and home)
7. `.codex/skills` (project)
8. `.opencode/skills` (project)
9. `skills.customDirectories` from omp settings (`.omp/config.yml`, `.omp/settings.json`, then the agent dir files)
10. `<agent dir>/managed-skills` (managed skills)

A skill needs a `description` in its frontmatter and `enabled: false` hides it. The first skill with a name keeps the bare name. Identical copies are dropped. A later skill with the same name and different content gets a namespaced name such as `claude/demo`, plugin skills use their plugin or package name (`my-plugin/demo`), and custom-directory skills use their folder name. A custom-directory skill always takes the bare name and moves the earlier holder to its own namespace (for example `native/demo`). `read("skill://claude/demo")` or `read("skill://claude/demo/<path>")` reaches a namespaced skill. Paths that leave the skill folder are rejected.

The cell does not resolve `skill://` inside `sh`; read the skill with `read("skill://<name>")` and pass what you need to shell commands.

## Access and security

The cell runs with the same permissions as the omp process. It is not a sandbox for the host:

- `read`, `write`, and `list` accept absolute paths and `..`, so they can reach any file the omp process can access. `skill://` URIs are the exception: they stay inside the skill folder, and symlinks that point outside it are rejected.
- `sh` runs shell commands without a sandbox or a command allowlist. Use the same care as you use with the model's own shell tool.
- `omp-codemode` reads omp's MCP config files automatically, including files in the project repository: `.omp/mcp.json`, `.omp/.mcp.json`, `.claude/.mcp.json`, `.claude/mcp.json`, `.codex/config.toml`, `mcp.json`, and `.mcp.json`. The server starts those commands and uses their `env` and `headers` with your privileges. Run it only in projects you trust.
- Every log line written to stderr (including lines from rmcp and reqwest) has URL query strings and URL userinfo redacted.

## Limits

- At most 4 cells run at the same time (set `OMP_CODEMODE_MAX_CONCURRENT`, 1 to 64, to change it). Extra calls wait for a free slot.
- At most one host call per CPU core runs at the same time across all cells (shell commands, upstream MCP calls, `omp.*`), with a minimum of 4 and a maximum of 64. The core count is read from the machine at runtime; the minimum of 4 keeps parallel I/O calls moving on small machines.
- Host calls are async tasks, not threads: a call holds a slot only while it runs a process or waits on the network. A chain of dependent calls starts each call after the previous one finishes, so the chain holds one slot at a time. When all slots are busy, a scheduler queues the calls: calls the cell is waiting on go before queued batch calls, cells take turns so one large `Promise.all` cannot starve another cell, and calls inside one cell keep their start order.
- Fresh QuickJS runtime per call: no state carries over between calls.
- Modern JavaScript as shipped by quickjs-ng (ES2023 features such as `Object.groupBy` and `Promise.withResolvers` work): no Node APIs, no `fetch`, no direct network access (use `sh` or MCP tools for network work).
- Memory limit 128 MiB, stack limit 1 MiB.
- Default time duration `timeout_ms`: 30000; range 100–600000 ms. Infinite loops are interrupted. The timeout also fires when the code waits on an async promise that never settles.
- One call returns at most 8000 characters to the model (logs plus return value); set `OMP_CODEMODE_MAX_RESULT_CHARS` (200–600000) to change it. A cell can still read a large file or a large API payload — it just cannot hand all of it back.
- Output inside a cell is truncated at 60000 characters per stream and per file. `sh` output and `read` store at most 240000 bytes (4 bytes per character limit); extra output is read and discarded, and the text ends with a truncation marker.
- `console.log` and `print` keep at most 2000 lines and 1 MiB of text per cell. More output is dropped.
- A timed-out `sh` command kills its whole process group and stops waiting for output after 500 ms.
- A JavaScript error is clipped to the same limit as a normal result (8000 characters by default), so a thrown string or long stack trace cannot flood the model's context.
- When a cell ends or times out, host calls it started and did not wait for are stopped. A stopped `sh` command or `omp.*` call kills its whole process group; an upstream MCP request is cancelled. Its result is dropped.
- Upstream MCP tool calls default to a 120000 ms timeout. Upstream servers connect in parallel at startup, with a 10 s initialize timeout and a 20 s `tools/list` timeout each. The server starts answering MCP requests after this connection phase ends, so a hanging upstream can delay startup by up to 10 s (or up to 30 s if it answers initialize but hangs on `tools/list`).
- No built-in shell restriction: `sh` runs with the same permissions as the omp process.
- Remote MCP servers must use Streamable HTTP (`type: "http"`); legacy `type: "sse"` and OAuth flows are not supported.
- omp CLI helpers need an `omp` executable on PATH, in `node_modules/.bin/omp` above the working directory, or named by `$OMP_CODEMODE_OMP`. Session-only tools (`task`, `todo`, `ask`) cannot be called from an MCP child process; `omp.read`, `omp.grep`, `omp.find`, and `omp.webSearch` cover the tools omp ships as CLI commands.
- MCP config from omp plugins, installed marketplaces, and OpenCode files is not loaded; native, Claude project, Codex project, and root fallback files are loaded.

## CLI

```
omp-codemode [--config <path>]
  -h, --help       Show help.
  -V, --version    Show version.
```

Logs go to stderr only; stdout is the MCP stdio protocol.

## Tests

```sh
cargo test
```

- Unit tests cover name sanitizing, config/env expansion, code fence stripping, function-vs-body detection, skill discovery/frontmatter parsing, parallel calls against a slow in-process MCP echo server (parallel `Promise.all`, mixed upstream and shell calls, and the per-core host-call cap), and scheduler fairness (critical calls first, cell turn-taking, slot limit).
- Integration tests (`tests/run_cell.rs`) run real cells: shell, files, skills, discovery, errors, timeouts, parallel `Promise.all` calls, the host-call cap, scheduler sharing between two cells, error clipping, cancellation of pending shell calls on timeout, and one cell that chains several commands, a loop, and file helpers.
- `tests/redact_logs.rs` runs the server as a child process and checks that URL secrets never reach stderr.

## Layout

- `src/main.rs` — CLI, config, startup, MCP stdio serve.
- `src/lib.rs` — crate root; the modules shared by the binary and the tests.
- `src/server.rs` — `CodemodeServer` with the `codemode` tool and its description.
- `src/exec.rs` — QuickJS runtime, host bridge, prelude, code normalization.
- `src/host.rs` — `sh`, `read`, `write`, `list`, upstream MCP calls, `search`, `describe`, `namespaces`, `skills`, omp CLI helpers.
- `src/omp_cli.rs` — finds and runs the `omp` CLI (`read`, `grep`, `find`, `search`) for the cell.
- `src/skills.rs` — omp skill discovery order, name collision rules, frontmatter parsing, `skill://` URI resolution.
- `src/skills/plugins.rs` — Claude plugin registries, omp extension roots, marketplace root `skills` paths.
- `src/skills/agent_plugins.rs` — Agent Plugins standard manifest classification and skill validation.
- `src/skills/settings.rs` — omp project and user settings (`config.yml`, `settings.json`) reading.
- `src/skills/tests.rs` — skill discovery unit tests.
- `src/mcp_client.rs` — connects upstream stdio and Streamable HTTP MCP servers and builds the tool catalog.
- `src/config.rs` — config loading (omp native, Claude, Codex, and root MCP files plus the optional explicit file), enable/disable lists, self-entry skipping, and env expansion.
- `src/sanitize.rs` — JavaScript identifier sanitizing.
- `tests/` — integration tests (`run_cell.rs`, `redact_logs.rs`).

## Contributing

Development workflow and pull request checklist: [CONTRIBUTING.md](CONTRIBUTING.md).

Report a vulnerability privately: [SECURITY.md](SECURITY.md). Issues and feature requests: [the tracker](https://github.com/benjaminjamesxyz/omp-codemode/issues).

## License

GNU General Public License version 2 only — the full text is in [LICENSE](LICENSE).

Copyright (C) 2026 Benjamin James.
