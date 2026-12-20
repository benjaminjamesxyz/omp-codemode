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
    io::{self, Write},
    sync::Arc,
};

use anyhow::Result;
use omp_codemode::{
    config,
    host::{self, HostContext},
    mcp_client::{self, redact_url_secrets},
    scheduler::{HostScheduler, max_concurrent_host_calls},
    server::CodemodeServer,
};
use rmcp::{ServiceExt, transport::stdio};
use tracing_subscriber::{self, EnvFilter};

/// Stderr writer that removes URL secrets from every log line. It runs at the
/// writer, so lines logged by rmcp and reqwest are redacted too.
struct RedactingStderr {
    buffer: Vec<u8>,
}

impl RedactingStderr {
    fn new() -> Self {
        Self { buffer: Vec::new() }
    }

    fn emit(&mut self, newline: bool) {
        if self.buffer.is_empty() && !newline {
            return;
        }
        let line = String::from_utf8_lossy(&self.buffer);
        let redacted = redact_url_secrets(&line);
        let mut stderr = io::stderr().lock();
        let _ = stderr.write_all(redacted.as_bytes());
        if newline {
            let _ = stderr.write_all(b"\n");
        }
        let _ = stderr.flush();
        self.buffer.clear();
    }
}

impl Write for RedactingStderr {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        for &byte in data {
            if byte == b'\n' {
                self.emit(true);
            } else {
                self.buffer.push(byte);
            }
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.emit(false);
        io::stderr().flush()
    }
}

impl Drop for RedactingStderr {
    fn drop(&mut self) {
        self.emit(false);
    }
}

const USAGE: &str = "\
omp-codemode - Code Mode MCP server for omp

USAGE:
    omp-codemode [--config <path>]

OPTIONS:
    --config <path>   Extra config file with upstream stdio MCP servers (mcpServers map).
                      Optional: omp's own MCP config files are loaded automatically
                      (.omp/mcp.json, .omp/.mcp.json, mcp.json, .mcp.json, and the
                      agent dir's mcp.json). Defaults to $OMP_CODEMODE_CONFIG, then
                      ./.omp/codemode.json when present. Entries here win on name
                      clashes. A file named by --config or $OMP_CODEMODE_CONFIG
                      must exist and be valid; auto-discovered files are optional.
    -h, --help        Show this help.
    -V, --version     Show the version.";

fn parse_args() -> std::result::Result<(Option<String>, bool), String> {
    let mut config_path = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok((None, true)),
            "-V" | "--version" => {
                println!("omp-codemode {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--config" => {
                let Some(value) = args.next() else {
                    return Err("--config needs a path".to_string());
                };
                config_path = Some(value);
            }
            other if other.starts_with("--config=") => {
                config_path = Some(other["--config=".len()..].to_string());
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok((config_path, false))
}

#[tokio::main]
async fn main() -> Result<()> {
    // Install the ring crypto provider for rustls before any HTTPS client starts.
    // ring is used instead of aws-lc-rs so the build needs no cmake or C toolchain.
    // The rustls deprecation note only warns about missing post-quantum support.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(RedactingStderr::new)
        .with_ansi(false)
        .init();

    let (config_path, help) = match parse_args() {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("omp-codemode: {message}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    if help {
        println!("{USAGE}");
        return Ok(());
    }

    let cwd = std::env::current_dir()?;
    let config = config::load(config_path.as_deref(), &cwd)?;
    let catalog = mcp_client::connect_all(&config).await;

    let host = Arc::new(HostContext {
        cwd,
        catalog,
        handle: tokio::runtime::Handle::current(),
        max_output_chars: 60_000,
        max_result_chars: host::max_result_chars(),
        scheduler: Arc::new(HostScheduler::new(max_concurrent_host_calls())),
    });
    let server = CodemodeServer::new(host);

    tracing::info!(
        "omp-codemode {} serving MCP over stdio",
        env!("CARGO_PKG_VERSION")
    );
    let service = server
        .serve(stdio())
        .await
        .inspect_err(|error| tracing::error!("serve error: {error:?}"))?;
    service.waiting().await?;
    Ok(())
}
