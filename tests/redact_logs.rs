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
use std::io::Read;
use std::process::{Command, Stdio};

#[test]
fn stderr_redacts_url_secrets_from_library_logs() {
    let dir = std::env::temp_dir().join(format!("omp-codemode-redact-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("config.json");
    std::fs::write(
        &config,
        r#"{
            "mcpServers": {
                "remote": {
                    "type": "http",
                    "url": "http://127.0.0.1:9/mcp?token=SUPERSECRETVALUE"
                }
            }
        }"#,
    )
    .unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_omp-codemode"))
        .args(["--config", config.to_str().unwrap()])
        .env("HOME", &dir)
        .env("PI_CODING_AGENT_DIR", dir.join("agent"))
        .env_remove("RUST_LOG")
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stderr = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let _ = child.kill();
    let _ = child.wait();
    let text = reader.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        !text.contains("SUPERSECRETVALUE"),
        "secret leaked to stderr: {text}"
    );
    assert!(
        text.contains("mcp?<redacted>"),
        "expected redacted URL in stderr: {text}"
    );
}
