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
use std::{collections::HashMap, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use http::header::{HeaderName, HeaderValue};
use rmcp::{
    RoleClient, ServiceExt,
    service::{Peer, RunningService},
    transport::{
        StreamableHttpClientTransport, TokioChildProcess,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use tokio::process::Command;

use crate::{config::Config, sanitize::js_identifier};

pub struct UpstreamTool {
    /// JavaScript method name (sanitized).
    pub method: String,
    /// Tool name as the upstream server knows it.
    pub original_name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

pub struct UpstreamServer {
    /// JavaScript global name (sanitized).
    pub namespace: String,
    pub original_name: String,
    pub peer: Peer<RoleClient>,
    pub tools: Vec<UpstreamTool>,
    /// Keeps the client service and its transport alive.
    _service: RunningService<RoleClient, ()>,
}

/// All connected upstream MCP servers and their tool catalogs.
pub struct Catalog {
    pub servers: Vec<UpstreamServer>,
    pub errors: Vec<String>,
}

impl Catalog {
    pub fn empty() -> Self {
        Self {
            servers: Vec::new(),
            errors: Vec::new(),
        }
    }
}

/// Connects every enabled server in the config. A server that fails to connect
/// is reported in `errors` and skipped; the others stay available.
pub async fn connect_all(config: &Config) -> Arc<Catalog> {
    // Connect servers in parallel so one slow or hanging server does not delay
    // the others.
    let mut jobs = tokio::task::JoinSet::new();
    for (index, (name, server_config)) in config.mcp_servers.iter().enumerate() {
        if server_config.enabled == Some(false) {
            continue;
        }
        let name = name.clone();
        let server_config = server_config.clone();
        jobs.spawn(async move {
            let result = connect_one(&name, &server_config).await;
            (index, name, result)
        });
    }

    let mut results: Vec<(usize, String, Result<UpstreamServer>)> = Vec::new();
    while let Some(joined) = jobs.join_next().await {
        match joined {
            Ok(item) => results.push(item),
            Err(error) => tracing::warn!("upstream MCP connection task failed: {error}"),
        }
    }
    results.sort_by_key(|(index, _, _)| *index);

    let mut servers = Vec::new();
    let mut errors = Vec::new();
    let mut used_namespaces = std::collections::HashSet::new();
    for (_, name, result) in results {
        match result {
            Ok(mut server) => {
                // Two server names can sanitize to the same JavaScript name.
                // Keep both by adding a suffix to the later one.
                let original_namespace = server.namespace.clone();
                while !used_namespaces.insert(server.namespace.clone()) {
                    server.namespace.push('_');
                }
                if server.namespace != original_namespace {
                    tracing::warn!(
                        "upstream MCP server `{}` shares JavaScript namespace `{}`; renamed to `{}`",
                        name,
                        original_namespace,
                        server.namespace
                    );
                }
                tracing::info!(
                    "connected upstream MCP server `{}` as `{}` ({} tools)",
                    name,
                    server.namespace,
                    server.tools.len()
                );
                servers.push(server);
            }
            Err(error) => {
                let message =
                    redact_url_secrets(&format!("upstream MCP server `{name}` failed: {error:#}"));
                tracing::warn!("{message}");
                errors.push(message);
            }
        }
    }

    Arc::new(Catalog { servers, errors })
}

/// Removes secrets that can appear in transport errors: URL query strings and
/// URL userinfo.
pub fn redact_url_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let next = ["http://", "https://"]
            .iter()
            .filter_map(|scheme| rest.find(scheme))
            .min();
        let Some(start) = next else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let end = after
            .char_indices()
            .find(|(_, ch)| ch.is_whitespace() || matches!(ch, '"' | '\'' | '`' | ')' | ']' | '}'))
            .map(|(index, _)| index)
            .unwrap_or(after.len());
        let token = &after[..end];
        out.push_str(&redact_url(token));
        rest = &after[end..];
    }
    out
}

fn redact_url(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let prefix_end = scheme_end + 3;
    let rest = &url[prefix_end..];
    let authority_end = rest.find(&['/', '?', '#'][..]).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    let authority = match authority.rfind('@') {
        Some(at) => format!("<redacted>@{}", &authority[at + 1..]),
        None => authority.to_string(),
    };
    let tail = match tail.find(&['?', '#'][..]) {
        Some(index) => format!("{}<redacted>", &tail[..index + 1]),
        None => tail.to_string(),
    };
    format!("{}{authority}{tail}", &url[..prefix_end])
}

fn is_http_type(transport: Option<&str>) -> bool {
    matches!(
        transport
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref(),
        Some("http" | "streamable-http" | "streamablehttp" | "streamable_http")
    )
}

fn is_sse_type(transport: Option<&str>) -> bool {
    matches!(
        transport
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref(),
        Some("sse")
    )
}

/// Starts one upstream server (stdio child process or streamable HTTP endpoint)
/// and lists its tools.
async fn connect_one(
    name: &str,
    config: &crate::config::McpServerConfig,
) -> Result<UpstreamServer> {
    let explicit_type = config.transport.as_deref();
    let remote = config.url.is_some() || is_http_type(explicit_type);
    if is_sse_type(explicit_type) {
        anyhow::bail!(
            "legacy SSE (`type: \"sse\"`) is not supported; use `type: \"http\"` if the server offers streamable HTTP"
        );
    }
    if explicit_type
        .is_some_and(|kind| !is_http_type(Some(kind)) && !kind.trim().eq_ignore_ascii_case("stdio"))
    {
        anyhow::bail!(
            "unsupported transport type `{}`",
            explicit_type.unwrap_or("")
        );
    }
    if remote && config.command.is_some() && config.url.is_none() {
        anyhow::bail!("server `{name}` sets `type: \"http\"` but has no `url`");
    }

    let service: RunningService<RoleClient, ()> = if remote {
        let raw_url = config
            .url
            .as_deref()
            .with_context(|| format!("server `{name}` has no `url`"))?;
        let url = crate::config::expand_env(raw_url);
        let mut headers: HashMap<HeaderName, HeaderValue> = HashMap::new();
        for (key, value) in &config.headers {
            let expanded = crate::config::expand_env(value);
            let header_name = HeaderName::from_bytes(key.trim().as_bytes())
                .with_context(|| format!("server `{name}` has an invalid header name `{key}`"))?;
            let header_value = HeaderValue::from_str(&expanded).with_context(|| {
                format!("server `{name}` has an invalid value for header `{key}`")
            })?;
            headers.insert(header_name, header_value);
        }
        let mut transport_config = StreamableHttpClientTransportConfig::with_uri(url);
        if !headers.is_empty() {
            transport_config = transport_config.custom_headers(headers);
        }
        let transport = StreamableHttpClientTransport::from_config(transport_config);
        tokio::time::timeout(Duration::from_millis(10_000), ().serve(transport))
            .await
            .map_err(|_| anyhow::anyhow!("MCP initialize timed out after 10000 ms"))?
            .context("MCP initialize failed")?
    } else {
        let raw_command = config
            .command
            .as_deref()
            .with_context(|| format!("server `{name}` has no `command`"))?;
        let command = crate::config::expand_env(raw_command);

        let mut process = Command::new(&command);
        for arg in &config.args {
            process.arg(crate::config::expand_env(arg));
        }
        for (key, value) in &config.env {
            process.env(key, crate::config::expand_env(value));
        }
        if let Some(cwd) = &config.cwd {
            process.current_dir(crate::config::expand_env(cwd));
        }

        let transport = TokioChildProcess::new(process)
            .with_context(|| format!("failed to start `{command}` for server `{name}`"))?;
        tokio::time::timeout(Duration::from_millis(10_000), ().serve(transport))
            .await
            .map_err(|_| anyhow::anyhow!("MCP initialize timed out after 10000 ms"))?
            .context("MCP initialize failed")?
    };

    attach(name, service).await
}

/// Lists the tools of a connected client service and builds its catalog entry.
pub(crate) async fn attach(
    name: &str,
    service: RunningService<RoleClient, ()>,
) -> Result<UpstreamServer> {
    let listed = tokio::time::timeout(
        Duration::from_millis(20_000),
        service.list_tools(Default::default()),
    )
    .await
    .map_err(|_| anyhow::anyhow!("tools/list timed out after 20000 ms"))?
    .context("tools/list failed")?;

    let mut used = std::collections::HashSet::new();
    let mut tools = Vec::new();
    for tool in listed.tools {
        let original_name = tool.name.to_string();
        let mut method = js_identifier(&original_name);
        while !used.insert(method.clone()) {
            method.push('_');
        }
        let description = tool.description.as_deref().unwrap_or("").to_string();
        let input_schema = serde_json::Value::Object((*tool.input_schema).clone());
        tools.push(UpstreamTool {
            method,
            original_name,
            description,
            input_schema,
        });
    }

    let peer = service.peer().clone();
    Ok(UpstreamServer {
        namespace: js_identifier(name),
        original_name: name.to_string(),
        peer,
        tools,
        _service: service,
    })
}

#[cfg(test)]
mod tests {
    use super::redact_url_secrets;

    #[test]
    fn redacts_url_query_and_userinfo() {
        let text = "connect failed for url (https://mcp.example.com/mcp?token=SECRET&x=1): timeout";
        let redacted = redact_url_secrets(text);
        assert!(!redacted.contains("SECRET"), "redacted was: {redacted}");
        assert!(
            redacted.contains("https://mcp.example.com/mcp?<redacted>"),
            "redacted was: {redacted}"
        );

        let with_user = "error https://user:pass@host.example/path?key=abc done";
        let redacted = redact_url_secrets(with_user);
        assert!(
            !redacted.contains("pass") && !redacted.contains("abc"),
            "redacted was: {redacted}"
        );
        assert!(
            redacted.contains("https://<redacted>@host.example/path?<redacted>"),
            "redacted was: {redacted}"
        );

        assert_eq!(redact_url_secrets("no urls here"), "no urls here");
    }
}
