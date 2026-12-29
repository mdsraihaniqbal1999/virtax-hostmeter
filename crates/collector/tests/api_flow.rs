//! C4/C6 HTTP contract tests: bearer auth, ingest statuses, usage JSON shape,
//! range filtering, 404, malformed input and startup validation.

use std::fs;

use anyhow::Result;
use meter_collector::{spawn_server, Collector, CollectorConfig, IngestResponse, UsageResponse};
use meter_core::{AgentId, Epoch, MachineId, RunState, Sample, Seq, SourceReading};

fn sample(seq: u64, ts_ms: i64, mono_ns: u64, cpu: u64, mem: u64) -> Sample {
    Sample {
        machine_id: MachineId::from("m-api"),
        agent_id: AgentId::from("a1"),
        epoch: Epoch(1),
        seq: Seq(seq),
        ts_ms,
        mono_ns,
        state: RunState::Running,
        state_lost: false,
        readings: vec![
            SourceReading::cpu("pid=1,start=1", "pid=1,start=1", cpu),
            SourceReading::memory("pid=1,start=1", "pid=1,start=1", mem),
            SourceReading::net_rx("tap0", "if=1,name=virtax-xa", cpu * 10),
            SourceReading::net_tx("tap0", "if=1,name=virtax-xa", cpu * 2),
        ],
    }
}

fn status_of<T>(result: std::result::Result<T, ureq::Error>) -> u16 {
    match result {
        Ok(_) => 200,
        Err(ureq::Error::Status(code, _)) => code,
        Err(ureq::Error::Transport(error)) => panic!("transport error: {error}"),
    }
}

#[allow(clippy::result_large_err)]
fn post(
    agent: &ureq::Agent,
    url: &str,
    token: Option<&str>,
    body: &str,
) -> std::result::Result<ureq::Response, ureq::Error> {
    let mut req = agent.post(url).set("Content-Type", "application/json");
    if let Some(token) = token {
        req = req.set("Authorization", &format!("Bearer {token}"));
    }
    req.send_string(body)
}

#[allow(clippy::result_large_err)]
fn get(
    agent: &ureq::Agent,
    url: &str,
    token: Option<&str>,
) -> std::result::Result<ureq::Response, ureq::Error> {
    let mut req = agent.get(url);
    if let Some(token) = token {
        req = req.set("Authorization", &format!("Bearer {token}"));
    }
    req.call()
}

fn parse_json<T: serde::de::DeserializeOwned>(response: ureq::Response) -> Result<T> {
    let text = response.into_string()?;
    Ok(serde_json::from_str(&text)?)
}

#[test]
fn http_api_contract_auth_ingest_query_range_and_errors() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let token_path = dir.path().join("token");
    fs::write(&token_path, "s3cret-token\n")?;
    let db_path = dir.path().join("meter.db");
    let config = CollectorConfig {
        db_path: db_path.clone(),
        listen: "127.0.0.1:0".parse()?,
        token_file: Some(token_path),
        ..CollectorConfig::default()
    };
    let server = spawn_server(config)?;
    let base = server.url();
    let agent = ureq::AgentBuilder::new().build();

    // health is unauthenticated.
    let health: serde_json::Value = parse_json(agent.get(&format!("{base}/healthz")).call()?)?;
    assert_eq!(health["status"], "ok");

    // Both ingest and query require the exact bearer token.
    let s0 = sample(0, 1_000, 1_000_000_000, 100, 1_000);
    let body0 = serde_json::to_string(&s0)?;
    assert_eq!(
        status_of(post(&agent, &format!("{base}/samples"), None, &body0)),
        401
    );
    assert_eq!(
        status_of(post(
            &agent,
            &format!("{base}/samples"),
            Some("wrong"),
            &body0
        )),
        401
    );
    assert_eq!(
        status_of(get(&agent, &format!("{base}/machines/m-api/usage"), None)),
        401
    );

    // Malformed JSON is a 400, not a panic or partial write.
    assert_eq!(
        status_of(post(
            &agent,
            &format!("{base}/samples"),
            Some("s3cret-token"),
            "{not json"
        )),
        400
    );

    // Accepted sample + duplicate + seq gap + stale out-of-order key.
    let post_sample = |s: &Sample| -> Result<IngestResponse> {
        let response = post(
            &agent,
            &format!("{base}/samples"),
            Some("s3cret-token"),
            &serde_json::to_string(s)?,
        )?;
        assert_eq!(response.status(), 200);
        parse_json::<IngestResponse>(response)
    };
    assert_eq!(post_sample(&s0)?.status, "accepted");
    assert_eq!(post_sample(&s0)?.status, "duplicate");

    let s2 = sample(2, 6_000, 6_000_000_000, 150, 1_200);
    assert_eq!(post_sample(&s2)?.status, "accepted");
    let s1 = sample(1, 5_500, 5_500_000_000, 120, 1_100);
    assert_eq!(post_sample(&s1)?.status, "stale_seq");

    // Full usage: totals equal the pure-core expectations for s0 + s2.
    let usage: UsageResponse = parse_json(get(
        &agent,
        &format!("{base}/machines/m-api/usage"),
        Some("s3cret-token"),
    )?)?;
    assert_eq!(usage.machine_id, "m-api");
    assert_eq!(usage.cpu_ns, 150);
    // CPU delta for s2 is 50; memory trapezoid = (1000+1200)/2 * 5s = 5.5e12
    // byte-ns = 5.5e9 byte-ms = 5_500 byte-seconds (floor after byte-ms).
    assert_eq!(usage.net_rx_bytes, 1_500);
    assert_eq!(usage.net_tx_bytes, 300);
    assert_eq!(usage.memory_byte_seconds, 5_500);
    assert_eq!(usage.samples_accepted, 2);
    assert_eq!(usage.updated_at_ms, 6_000);
    // Gap seq 1 is bounded at one interval (5000 ms); lost-state notes are
    // bounded at one interval too (not larger here).
    assert_eq!(usage.max_lost_ms, 5_000);
    // C5: two running observations at 1_000 and 6_000 cover 5_000 ms of
    // running time (step function between observations), with no overlap.
    assert_eq!(usage.running_ms, 5_000);
    assert_eq!(usage.hibernated_ms, 0);
    assert_eq!(usage.unobserved_ms, 0);

    // Inclusive range filter: only s0's timestamp falls in [0, 1000].
    let ranged: UsageResponse = parse_json(get(
        &agent,
        &format!("{base}/machines/m-api/usage?from=0&to=1000"),
        Some("s3cret-token"),
    )?)?;
    assert_eq!(ranged.cpu_ns, 100);
    assert_eq!(ranged.net_rx_bytes, 1_000);
    assert_eq!(
        ranged.memory_byte_seconds, 0,
        "first sample has no prior gauge"
    );
    assert_eq!(ranged.samples_accepted, 1);
    assert_eq!(ranged.updated_at_ms, 1_000);
    // A single state observation inside the window covers zero duration.
    assert_eq!(ranged.running_ms, 0);
    assert_eq!(ranged.hibernated_ms, 0);
    assert_eq!(ranged.unobserved_ms, 0);

    // Empty range returns the machine with zero totals, not 404.
    let empty: UsageResponse = parse_json(get(
        &agent,
        &format!("{base}/machines/m-api/usage?from=99999&to=100000"),
        Some("s3cret-token"),
    )?)?;
    assert_eq!(empty.cpu_ns, 0);
    assert_eq!(empty.samples_accepted, 0);
    assert_eq!(empty.updated_at_ms, 0);

    // Unknown machine is 404.
    assert_eq!(
        status_of(get(
            &agent,
            &format!("{base}/machines/m-unknown/usage"),
            Some("s3cret-token")
        )),
        404
    );

    server.shutdown();

    // The SQLite DB is durable after shutdown and matches the API contract.
    let reopened = Collector::open(&CollectorConfig {
        db_path,
        listen: "127.0.0.1:0".parse()?,
        ..CollectorConfig::default()
    })?;
    let from_db = reopened.usage("m-api", None, None)?.unwrap();
    assert_eq!(from_db, usage);
    Ok(())
}

#[test]
fn startup_validation_rules() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let token_path = dir.path().join("token");
    fs::write(&token_path, "tok")?;

    // Non-loopback binds require a token file.
    let open = CollectorConfig {
        db_path: dir.path().join("open.db"),
        listen: "0.0.0.0:0".parse()?,
        token_file: None,
        ..CollectorConfig::default()
    };
    let err = match Collector::open(&open) {
        Ok(_) => panic!("non-loopback bind without token must be refused"),
        Err(error) => error.to_string(),
    };
    assert!(err.contains("token-file"), "unexpected error: {err}");

    let with_token = CollectorConfig {
        token_file: Some(token_path.clone()),
        ..open.clone()
    };
    with_token.validate()?;

    // Empty or missing token files are refused at startup.
    let empty_path = dir.path().join("empty");
    fs::write(&empty_path, "  \n")?;
    let bad = CollectorConfig {
        token_file: Some(empty_path),
        ..open
    };
    assert!(Collector::open(&bad).is_err());
    let missing = CollectorConfig {
        db_path: dir.path().join("missing.db"),
        listen: "127.0.0.1:0".parse()?,
        token_file: Some(dir.path().join("nope")),
        ..CollectorConfig::default()
    };
    assert!(Collector::open(&missing).is_err());

    // Zero interval or zero memory gap are rejected; default config is valid.
    let zero_interval = CollectorConfig {
        db_path: dir.path().join("zero.db"),
        sample_interval_ms: 0,
        ..CollectorConfig::default()
    };
    assert!(zero_interval.validate().is_err());
    let zero_gap = CollectorConfig {
        db_path: dir.path().join("zero.db"),
        max_gap_ns: 0,
        ..CollectorConfig::default()
    };
    assert!(zero_gap.validate().is_err());
    CollectorConfig::default().validate()?;
    let _ = token_path;
    Ok(())
}
