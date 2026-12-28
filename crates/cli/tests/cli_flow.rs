//! C6 end-to-end CLI tests against real collector subprocesses and real HTTP.

use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use anyhow::{anyhow, Context, Result};
use serde_json::Value;

const BIN: &str = env!("CARGO_BIN_EXE_virtax-meter");

fn spawn_collector(
    db: &std::path::Path,
    token_file: Option<&std::path::Path>,
) -> Result<(Child, String)> {
    let mut cmd = Command::new(BIN);
    cmd.args([
        "collector",
        "--db",
        db.to_str().expect("utf8 db path"),
        "--listen",
        "127.0.0.1:0",
    ]);
    if let Some(token) = token_file {
        cmd.arg("--token-file").arg(token);
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .context("spawning collector subprocess")?;
    let stdout = child.stdout.take().expect("piped stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let url = line
        .split_whitespace()
        .find(|word| word.starts_with("http://"))
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("collector did not print a URL; first line was {line:?}"))?;
    Ok((child, url))
}

fn sample_json() -> Value {
    serde_json::json!({
        "machine_id": "m-cli",
        "agent_id": "a1",
        "epoch": 1,
        "seq": 0,
        "ts_ms": 1000,
        "mono_ns": 1_000_000_000u64,
        "state": "running",
        "state_lost": false,
        "readings": [
            {"kind": "cpu", "key": "pid=1,start=1", "gen": "pid=1,start=1", "value": 123},
            {"kind": "mem", "key": "pid=1,start=1", "gen": "pid=1,start=1", "value": 1000},
            {"kind": "net", "key": "rx:tap0", "gen": "if=1,name=virtax-xa", "value": 456},
            {"kind": "net", "key": "tx:tap0", "gen": "if=1,name=virtax-xa", "value": 78}
        ]
    })
}

fn parse_json(response: ureq::Response) -> Result<Value> {
    let text = response.into_string()?;
    Ok(serde_json::from_str(&text)?)
}

#[allow(clippy::result_large_err)]
fn post_sample(url: &str, token: Option<&str>) -> std::result::Result<ureq::Response, ureq::Error> {
    let mut req = ureq::post(&format!("{url}/samples")).set("Content-Type", "application/json");
    if let Some(token) = token {
        req = req.set("Authorization", &format!("Bearer {token}"));
    }
    req.send_string(&sample_json().to_string())
}

#[test]
fn collector_subprocess_auth_usage_cli_and_restart_durability() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("meter.db");
    let token_path = dir.path().join("token");
    fs::write(&token_path, "tok-cli\n")?;

    let (mut collector, url) = spawn_collector(&db, Some(&token_path))?;

    // Collector requires the bearer token for ingest; /healthz stays open.
    assert!(ureq::get(&format!("{url}/healthz")).call().is_ok());
    match post_sample(&url, None) {
        Err(ureq::Error::Status(401, _)) => {}
        other => panic!("expected 401 without token, got {other:?}"),
    }
    let response = post_sample(&url, Some("tok-cli"))?;
    let body: Value = parse_json(response)?;
    assert_eq!(body["status"], "accepted");

    // CLI JSON output must match the API contract exactly.
    let output = Command::new(BIN)
        .args([
            "usage",
            "m-cli",
            "--json",
            "--collector",
            &url,
            "--token-file",
            token_path.to_str().unwrap(),
        ])
        .output()?;
    assert!(
        output.status.success(),
        "usage failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let usage: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(usage["machine_id"], "m-cli");
    assert_eq!(usage["cpu_ns"], 123);
    assert_eq!(usage["memory_byte_seconds"], 0);
    assert_eq!(usage["net_rx_bytes"], 456);
    assert_eq!(usage["net_tx_bytes"], 78);
    assert_eq!(usage["samples_accepted"], 1);
    assert_eq!(usage["updated_at_ms"], 1000);
    assert_eq!(usage["running_ms"], 0);
    assert_eq!(usage["hibernated_ms"], 0);
    assert_eq!(usage["unobserved_ms"], 0);
    assert_eq!(usage["max_lost_ms"], 0);

    // Human output prints every field with clear labels.
    let human = Command::new(BIN)
        .args([
            "usage",
            "m-cli",
            "--collector",
            &url,
            "--token-file",
            token_path.to_str().unwrap(),
        ])
        .output()?;
    assert!(human.status.success());
    let text = String::from_utf8(human.stdout)?;
    for expected in [
        "machine: m-cli",
        "cpu_ns: 123",
        "net_rx_bytes: 456",
        "net_tx_bytes: 78",
        "samples_accepted: 1",
        "updated_at_ms: 1000",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }

    // Missing token and unknown machine are non-zero exits with useful errors.
    let no_token = Command::new(BIN)
        .args(["usage", "m-cli", "--collector", &url])
        .output()?;
    assert!(!no_token.status.success());
    assert!(
        String::from_utf8_lossy(&no_token.stderr).contains("HTTP 401"),
        "stderr: {}",
        String::from_utf8_lossy(&no_token.stderr)
    );
    let unknown = Command::new(BIN)
        .args([
            "usage",
            "m-missing",
            "--collector",
            &url,
            "--token-file",
            token_path.to_str().unwrap(),
        ])
        .output()?;
    assert!(!unknown.status.success());
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("HTTP 404"),
        "stderr: {}",
        String::from_utf8_lossy(&unknown.stderr)
    );

    // Range filtering is passed through to the API.
    let ranged = Command::new(BIN)
        .args([
            "usage",
            "m-cli",
            "--json",
            "--collector",
            &url,
            "--token-file",
            token_path.to_str().unwrap(),
            "--from",
            "0",
            "--to",
            "999",
        ])
        .output()?;
    assert!(ranged.status.success());
    let ranged: Value = serde_json::from_slice(&ranged.stdout)?;
    assert_eq!(ranged["cpu_ns"], 0);
    assert_eq!(ranged["samples_accepted"], 0);

    // SIGKILL the collector mid-life, then reopen the same DB on a new port:
    // committed usage must survive and duplicates must still be rejected.
    collector.kill()?;
    collector.wait()?;
    let (mut restarted, url2) = spawn_collector(&db, Some(&token_path))?;
    let dup = post_sample(&url2, Some("tok-cli"))?;
    let dup_body: Value = parse_json(dup)?;
    assert_eq!(dup_body["status"], "duplicate");
    let after: Value = parse_json(
        ureq::get(&format!("{url2}/machines/m-cli/usage"))
            .set("Authorization", "Bearer tok-cli")
            .call()?,
    )?;
    assert_eq!(after["cpu_ns"], 123);
    assert_eq!(after["samples_accepted"], 1);
    restarted.kill()?;
    restarted.wait()?;
    Ok(())
}

#[test]
fn collector_refuses_exposed_bind_without_token() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let output = Command::new(BIN)
        .args([
            "collector",
            "--db",
            dir.path().join("x.db").to_str().unwrap(),
            "--listen",
            "0.0.0.0:0",
        ])
        .output()?;
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("token-file"), "stderr: {stderr}");
    Ok(())
}

#[test]
fn invalid_agent_duration_is_rejected_before_startup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let output = Command::new(BIN)
        .args([
            "agent",
            "--interval",
            "0s",
            "--state-dir",
            dir.path().join("state").to_str().unwrap(),
        ])
        .output()?;
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("must be positive"), "stderr: {stderr}");
    Ok(())
}
