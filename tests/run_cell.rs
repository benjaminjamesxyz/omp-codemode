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

use omp_codemode::{exec::run_cell, host::HostContext, mcp_client::Catalog};

fn make_host(cwd: std::path::PathBuf) -> Arc<HostContext> {
    Arc::new(HostContext {
        cwd,
        catalog: Arc::new(Catalog::empty()),
        handle: tokio::runtime::Handle::current(),
        max_output_chars: 60_000,
        max_result_chars: omp_codemode::host::DEFAULT_MAX_RESULT_CHARS,
        scheduler: Arc::new(omp_codemode::scheduler::HostScheduler::new(
            omp_codemode::scheduler::max_concurrent_host_calls(),
        )),
    })
}

async fn run(code: &str, host: Arc<HostContext>) -> Result<String, String> {
    let code = code.to_string();
    tokio::task::spawn_blocking(move || run_cell(&code, 10_000, host))
        .await
        .expect("blocking task panicked")
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_shell_and_returns_value() {
    let host = make_host(std::env::current_dir().unwrap());
    let output = run(
        r#"async () => {
            const r = await sh("echo hello-rust");
            return { out: r.stdout.trim(), code: r.exitCode };
        }"#,
        host,
    )
    .await
    .unwrap();
    assert!(output.contains("hello-rust"), "output was: {output}");
    assert!(output.contains("\"code\":0"), "output was: {output}");
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_statement_body_and_logs() {
    let host = make_host(std::env::current_dir().unwrap());
    let output = run(
        r#"
        console.log("starting");
        const value = 21 * 2;
        return { value };
        "#,
        host,
    )
    .await
    .unwrap();
    assert!(output.starts_with("starting"), "output was: {output}");
    assert!(output.contains("\"value\":42"), "output was: {output}");
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_writes_and_lists_files() {
    let dir = std::env::temp_dir().join(format!("omp-codemode-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let host = make_host(dir.clone());
    let output = run(
        r#"async () => {
            await write("nested/hello.txt", "hi there");
            const text = await read("nested/hello.txt");
            const entries = await list("nested");
            return { text, entries };
        }"#,
        host,
    )
    .await
    .unwrap();
    assert!(output.contains("hi there"), "output was: {output}");
    assert!(output.contains("hello.txt"), "output was: {output}");
    assert!(output.contains("\"kind\":\"file\""), "output was: {output}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn chains_commands_files_and_loops_in_one_call() {
    let dir = std::env::temp_dir().join(format!("omp-codemode-chain-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let host = make_host(dir.clone());
    let output = run(
        r#"async () => {
            const first = await sh("printf shell-step-1");
            const base = first.stdout.trim();
            const rows = [];
            for (const suffix of ["alpha", "beta", "gamma"]) {
                const r = await sh(`printf ${base}-${suffix}`);
                rows.push(r.stdout.trim());
            }
            const joined = rows.join("|");
            const saved = await write("chain/out.txt", joined);
            const finalText = await read("chain/out.txt");
            const entries = await list("chain");
            return {
                base,
                rows,
                joined,
                savedBytes: saved.bytes,
                finalText: finalText.trim(),
                names: entries.map((entry) => entry.name),
            };
        }"#,
        host,
    )
    .await
    .unwrap();
    let expected = "shell-step-1-alpha|shell-step-1-beta|shell-step-1-gamma";
    assert!(
        output.contains(&format!("\"joined\":\"{expected}\"")),
        "output was: {output}"
    );
    assert!(
        output.contains(&format!("\"finalText\":\"{expected}\"")),
        "output was: {output}"
    );
    assert!(output.contains("\"savedBytes\":55"), "output was: {output}");
    assert!(output.contains("out.txt"), "output was: {output}");
    // Intermediate command output stays inside the cell; only the return value is printed.
    assert!(output.trim_start().starts_with('{'), "output was: {output}");
    assert_eq!(
        std::fs::read_to_string(dir.join("chain/out.txt")).unwrap(),
        expected
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_omp_skills_and_chains_them_with_other_helpers() {
    let dir = std::env::temp_dir().join(format!("omp-codemode-skill-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let skill_dir = dir.join(".omp").join("skills").join("demo");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo\ndescription: Demo skill for the chain test.\n---\n# Demo Skill\nUse the steps file.\n",
    )
    .unwrap();
    std::fs::write(skill_dir.join("steps.txt"), "skill-step").unwrap();
    let cwd = dir.join("nested");
    std::fs::create_dir_all(&cwd).unwrap();
    let host = make_host(cwd.clone());

    let output = run(
        r#"async () => {
            const available = await skills();
            const skillText = await read("skill://demo");
            const steps = await read("skill://demo/steps.txt");
            const files = await list("skill://demo");
            const token = (await sh("printf " + JSON.stringify(steps.trim()))).stdout.trim();
            const saved = await write("chain/out.txt", token + ":" + skillText.includes("Demo Skill"));
            const finalText = await read("chain/out.txt");
            const found = await search("skill");
            const info = await describe("skills");
            let missing = "";
            try {
                await read("skill://missing");
            } catch (error) {
                missing = String(error.message).split("\n")[0];
            }
            return {
                hasDemo: available.some((skill) => skill.name === "demo"),
                listedSkillMd: files.some((entry) => entry.name === "SKILL.md"),
                token,
                finalText: finalText.trim(),
                savedBytes: saved.bytes,
                searchHasSkills: found.results.some((item) => item.path === "skills"),
                describeHasSchema: typeof info.inputSchema === "object",
                missing,
            };
        }"#,
        host,
    )
    .await
    .unwrap();

    assert!(output.contains("\"hasDemo\":true"), "output was: {output}");
    assert!(
        output.contains("\"listedSkillMd\":true"),
        "output was: {output}"
    );
    assert!(
        output.contains("\"token\":\"skill-step\""),
        "output was: {output}"
    );
    assert!(
        output.contains("\"finalText\":\"skill-step:true\""),
        "output was: {output}"
    );
    assert!(output.contains("\"savedBytes\":15"), "output was: {output}");
    assert!(
        output.contains("\"searchHasSkills\":true"),
        "output was: {output}"
    );
    assert!(
        output.contains("\"describeHasSchema\":true"),
        "output was: {output}"
    );
    assert!(
        output.contains("unknown skill `missing`"),
        "output was: {output}"
    );
    assert_eq!(
        std::fs::read_to_string(cwd.join("chain/out.txt")).unwrap(),
        "skill-step:true"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn discovers_builtins() {
    let host = make_host(std::env::current_dir().unwrap());
    let output = run(
        r#"async () => {
            const found = await search("shell command");
            const info = await describe("sh");
            return { paths: found.results.map((item) => item.path), hasSchema: typeof info.inputSchema === "object" };
        }"#,
        host,
    )
    .await
    .unwrap();
    assert!(output.contains("\"sh\""), "output was: {output}");
    assert!(
        output.contains("\"hasSchema\":true"),
        "output was: {output}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn throws_on_nonzero_shell_exit_only_when_checked() {
    let host = make_host(std::env::current_dir().unwrap());
    let output = run(
        r#"async () => {
            const r = await sh("exit 3");
            return r.exitCode;
        }"#,
        host,
    )
    .await
    .unwrap();
    assert_eq!(output.trim(), "3");
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_unknown_mcp_tool() {
    let host = make_host(std::env::current_dir().unwrap());
    let output = run(
        r#"async () => { const found = await search("zzz-no-such-tool-zzz"); return found.results.length; }"#,
        host.clone(),
    )
    .await
    .unwrap();
    assert_eq!(output.trim(), "0");

    let error = run(
        r#"async () => { try { return await globalThis.missingNs.missingTool({}); } catch (e) { throw new Error("missing namespace"); } }"#,
        host,
    )
    .await
    .unwrap_err();
    assert!(error.contains("missing namespace"), "error was: {error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn stops_infinite_loop_on_timeout() {
    let host = make_host(std::env::current_dir().unwrap());
    let code = "async () => { while (true) {} }".to_string();
    let result = tokio::task::spawn_blocking(move || run_cell(&code, 300, host))
        .await
        .expect("blocking task panicked");
    let error = result.unwrap_err();
    assert!(error.contains("timed out"), "error was: {error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_syntax_errors() {
    let host = make_host(std::env::current_dir().unwrap());
    let error = run("async () => { return ;;; ??? }", host)
        .await
        .unwrap_err();
    assert!(
        error.to_lowercase().contains("error") || error.contains("Syntax"),
        "error was: {error}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn times_out_shell_commands() {
    let host = make_host(std::env::current_dir().unwrap());
    let output = run(
        r#"async () => {
            try {
                await sh("sleep 5", { timeout_ms: 200 });
                return "no-error";
            } catch (e) {
                return String(e.message).includes("timed out") ? "timed-out" : String(e.message);
            }
        }"#,
        host,
    )
    .await
    .unwrap();
    assert_eq!(output.trim(), "timed-out");
}

#[tokio::test(flavor = "multi_thread")]
async fn times_out_idle_promise() {
    let host = make_host(std::env::current_dir().unwrap());
    let code = "async () => { await new Promise(() => {}); }".to_string();
    let result = tokio::task::spawn_blocking(move || run_cell(&code, 300, host))
        .await
        .expect("blocking task panicked");
    let error = result.unwrap_err();
    assert!(error.contains("timed out"), "error was: {error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn shell_timeout_kills_background_children() {
    let host = make_host(std::env::current_dir().unwrap());
    let started = std::time::Instant::now();
    let output = run(
        r#"async () => {
            try {
                await sh("sleep 8; echo done", { timeout_ms: 300 });
                return "no-error";
            } catch (e) {
                return String(e.message).includes("timed out") ? "timed-out" : String(e.message);
            }
        }"#,
        host,
    )
    .await
    .unwrap();
    let elapsed = started.elapsed();
    assert_eq!(output.trim(), "timed-out");
    assert!(
        elapsed < std::time::Duration::from_secs(3),
        "timeout took {elapsed:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn bounds_large_output_and_logs() {
    let dir = std::env::temp_dir().join(format!("omp-codemode-bounds-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("big.txt"), "a".repeat(2 * 1024 * 1024)).unwrap();
    let host = make_host(dir.clone());

    let output = run(
        r#"async () => {
            const shell = await sh("yes x | head -c 2000000");
            const file = await read("big.txt");
            for (let i = 0; i < 6; i++) console.log("b".repeat(1024 * 1024));
            return { shellLen: shell.stdout.length, fileLen: file.length };
        }"#,
        host,
    )
    .await
    .unwrap();
    // Six 1 MiB log lines must not reach the output in full.
    assert!(output.len() < 61_000, "output bytes: {}", output.len());
    assert!(
        output.trim_start().starts_with("bbbb"),
        "output head: {}",
        &output[..output.len().min(40)]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn bounds_large_shell_and_file_output() {
    let dir = std::env::temp_dir().join(format!("omp-codemode-bounds2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("big.txt"), "a".repeat(2 * 1024 * 1024)).unwrap();
    let host = make_host(dir.clone());

    let output = run(
        r#"async () => {
            const shell = await sh("yes x | head -c 2000000");
            const file = await read("big.txt");
            return { shellLen: shell.stdout.length, fileLen: file.length };
        }"#,
        host,
    )
    .await
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
    let shell_len = value["shellLen"].as_u64().unwrap();
    let file_len = value["fileLen"].as_u64().unwrap();
    assert!(
        (60_000..61_000).contains(&shell_len),
        "shell length was {shell_len}"
    );
    assert!(
        (60_000..61_000).contains(&file_len),
        "file length was {file_len}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn clips_a_large_cell_result() {
    let host = make_host(std::env::current_dir().unwrap());
    let output = run(r#"async () => "x".repeat(100_000)"#, host)
        .await
        .unwrap();
    assert!(
        output.chars().count() < 9_000,
        "result was not clipped to the cap: {} chars",
        output.chars().count()
    );
    assert!(
        output.contains("truncated"),
        "clipped result should say so: {output}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_parallel_shell_calls_concurrently() {
    let host = make_host(std::env::current_dir().unwrap());
    let started = std::time::Instant::now();
    let output = run(
        r#"async () => {
            const start = Date.now();
            const results = await Promise.all([
                sh("sleep 0.4"),
                sh("sleep 0.4"),
                sh("sleep 0.4"),
            ]);
            return { ms: Date.now() - start, codes: results.map((r) => r.exitCode) };
        }"#,
        host,
    )
    .await
    .unwrap();
    let elapsed = started.elapsed();
    assert!(output.contains("\"codes\":[0,0,0]"), "output was: {output}");
    assert!(
        elapsed < std::time::Duration::from_millis(1000),
        "three 0.4 s shell calls took {elapsed:?}; they ran one after another"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn keeps_sequential_order_for_awaits() {
    let host = make_host(std::env::current_dir().unwrap());
    let output = run(
        r#"async () => {
            const first = await sh("printf one");
            const second = await sh("printf two-" + first.stdout);
            return second.stdout;
        }"#,
        host,
    )
    .await
    .unwrap();
    assert_eq!(output.trim(), "two-one");
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_host_errors_from_async_calls() {
    let host = make_host(std::env::current_dir().unwrap());
    let output = run(
        r#"async () => {
            try {
                await sh("true", { cwd: "no-such-dir-omp-codemode-test" });
                return "no-error";
            } catch (e) {
                return String(e.message).includes("failed to start") ? "host-error" : "unexpected: " + String(e.message);
            }
        }"#,
        host.clone(),
    )
    .await
    .unwrap();
    assert_eq!(output.trim(), "host-error");

    let error = run(
        r#"async () => {
            await Promise.all([sh("true"), Promise.reject(new Error("boom"))]);
        }"#,
        host,
    )
    .await
    .unwrap_err();
    assert!(error.contains("boom"), "error was: {error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn clips_a_large_error() {
    let host = make_host(std::env::current_dir().unwrap());
    let error = run(r#"async () => { throw "x".repeat(100000); }"#, host)
        .await
        .unwrap_err();
    assert!(
        error.chars().count() < 9_000,
        "error was not clipped: {} chars",
        error.chars().count()
    );
    assert!(error.contains("truncated"), "error was: {error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn timeout_cancels_pending_shell_calls() {
    let dir = std::env::temp_dir().join(format!("omp-codemode-cancel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let marker = dir.join("marker");
    let host = make_host(dir.clone());
    let code = r#"async () => await sh("sleep 0.6; touch marker")"#.to_string();
    let error = tokio::task::spawn_blocking(move || run_cell(&code, 200, host))
        .await
        .expect("blocking task panicked")
        .unwrap_err();
    assert!(error.contains("timed out"), "error was: {error}");
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    assert!(
        !marker.exists(),
        "shell command kept running after the cell timed out"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn bounds_parallel_host_calls() {
    let cap = omp_codemode::scheduler::max_concurrent_host_calls();
    let total = cap + 4;
    let host = make_host(std::env::current_dir().unwrap());
    let started = std::time::Instant::now();
    let code = format!(
        r#"async () => {{
            const calls = [];
            for (let i = 0; i < {total}; i++) {{
                calls.push(sh("sleep 0.3; printf ok"));
            }}
            const results = await Promise.all(calls);
            return results.filter((r) => r.stdout === "ok").length;
        }}"#
    );
    let output = run(&code, host).await.unwrap();
    let elapsed = started.elapsed();
    assert_eq!(output.trim(), total.to_string());
    // `cap` slots run the first `cap` calls; the other 4 wait for a free slot,
    // so the cell needs two 0.3 s rounds, not one and not one per call.
    assert!(
        elapsed >= std::time::Duration::from_millis(550),
        "{total} calls finished in {elapsed:?}; the {cap}-slot limit did not hold"
    );
    let rounds = total.div_ceil(cap) as u64;
    let limit = std::time::Duration::from_millis(300 * rounds + 1500);
    assert!(
        elapsed < limit,
        "{total} calls took {elapsed:?}; the {cap}-slot limit is too strict"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn scheduler_shares_slots_between_cells() {
    // Two slots make one cell's batch fill the pool quickly.
    let host = Arc::new(HostContext {
        cwd: std::env::current_dir().unwrap(),
        catalog: Arc::new(Catalog::empty()),
        handle: tokio::runtime::Handle::current(),
        max_output_chars: 60_000,
        max_result_chars: omp_codemode::host::DEFAULT_MAX_RESULT_CHARS,
        scheduler: Arc::new(omp_codemode::scheduler::HostScheduler::new(2)),
    });
    let batch_host = host.clone();
    let batch = tokio::spawn(async move {
        run(
            r#"async () => {
                const calls = [];
                for (let i = 0; i < 8; i++) {
                    calls.push(sh("sleep 0.3; printf a"));
                }
                const results = await Promise.all(calls);
                return results.length;
            }"#,
            batch_host,
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let started = std::time::Instant::now();
    let quick = run(r#"async () => (await sh("printf b")).stdout"#, host)
        .await
        .unwrap();
    let quick_elapsed = started.elapsed();
    assert_eq!(quick.trim(), "b");
    let batch = batch.await.unwrap().unwrap();
    assert_eq!(batch.trim(), "8");
    // The second cell gets a turn after one round of the batch (~0.3 s), not
    // after all 8 calls (~1.2 s).
    assert!(
        quick_elapsed < std::time::Duration::from_millis(900),
        "a single call waited {quick_elapsed:?} behind another cell's batch"
    );
}
