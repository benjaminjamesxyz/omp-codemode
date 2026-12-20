# Security Policy

## Supported versions

| Version | Supported |
| --- | --- |
| 0.1.x | yes |
| < 0.1 | no |

## Reporting a vulnerability

Report privately by email to **github@benjaminjames.xyz**. Do not open a public issue for a suspected vulnerability.

Include:

- what you ran and what you observed,
- `omp-codemode --version` and the omp version you were running,
- the configuration involved (`.omp/mcp.json`, `.omp/config.yml`, …) with secrets removed.

You can expect an acknowledgement within 3 working days, an assessment within 10 working days, and — for a confirmed issue — a fix or a coordinated disclosure plan.

## What counts as a vulnerability

`omp-codemode` runs model-written JavaScript with the same privileges as the omp process. That is by design and documented in the README. The following are in scope:

- escaping the QuickJS sandbox into the host process beyond the documented helpers;
- reaching files outside what the host process can already reach — for example through a `skill://` URI that leaves the skill folder;
- secrets (tokens, keys, credentials) leaking into a cell's return value, into the tool output, or into stderr logs;
- unbounded resource use from a single cell (memory, output size, elapsed time) that can take the host down;
- bypassing the documented limits on `sh`, `read`, `write`, or `list`.

These are **not** vulnerabilities:

- the cell running shell commands with the user's own permissions — `sh` is documented as unsandboxed;
- `omp-codemode` starting the MCP servers that the user configured in their own config files;
- anything reachable by running arbitrary code as the same user outside this tool.
