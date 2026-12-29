//! SQLite ledger and HTTP API for virtax-meter.
//!
//! C4 provides the transactional ingest path, dedupe/stale handling, core
//! delta/memory rules, bounded loss records, and the usage query API. C5 adds
//! state-interval folding on top of the `state_events` table: every accepted
//! sample records a state observation and usage queries fold running,
//! hibernated and unobserved time over the requested window.

pub mod api;
pub mod db;
pub mod ingest;
pub mod query;
pub mod state;

use std::fs;
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use anyhow::{bail, Context, Result};
use meter_core::Sample;
use rusqlite::Connection;
use tokio::sync::oneshot;

pub use api::{router, IngestResponse};
pub use ingest::{IngestOptions, IngestOutcome, IngestStatus};
pub use query::{RangeQuery, UsageResponse};

#[derive(Debug, Clone)]
pub struct CollectorConfig {
    pub db_path: PathBuf,
    pub listen: SocketAddr,
    pub token_file: Option<PathBuf>,
    /// Test-only negative control: bypass dedupe/stale handling so replays
    /// double-count. Logs a loud warning at startup.
    pub unsafe_disable_dedupe: bool,
    pub sample_interval_ms: u64,
    pub max_gap_ns: u64,
}

impl Default for CollectorConfig {
    fn default() -> Self {
        Self {
            db_path: PathBuf::from("/var/lib/virtax-meter/meter.db"),
            listen: "127.0.0.1:9090"
                .parse()
                .expect("valid default listen address"),
            token_file: None,
            unsafe_disable_dedupe: false,
            sample_interval_ms: 5_000,
            max_gap_ns: 15_000_000_000,
        }
    }
}

impl CollectorConfig {
    pub fn validate(&self) -> Result<()> {
        if self.sample_interval_ms == 0 {
            bail!("sample interval must be positive");
        }
        if self.max_gap_ns == 0 {
            bail!("max memory gap must be positive");
        }
        if !self.listen.ip().is_loopback() && self.token_file.is_none() {
            bail!(
                "refusing to bind non-loopback address {} without --token-file \
                 (TLS is out of scope; use a private network and a shared token)",
                self.listen
            );
        }
        Ok(())
    }
}

struct CollectorInner {
    db: Mutex<Connection>,
    token: Option<String>,
    options: IngestOptions,
}

/// Cloneable collector handle around one SQLite writer connection.
#[derive(Clone)]
pub struct Collector {
    inner: Arc<CollectorInner>,
}

impl Collector {
    pub fn open(config: &CollectorConfig) -> Result<Self> {
        config.validate()?;
        let token = match &config.token_file {
            Some(path) => {
                let text = fs::read_to_string(path)
                    .with_context(|| format!("reading token file {}", path.display()))?;
                let token = text.trim().to_owned();
                if token.is_empty() {
                    bail!("token file {} is empty", path.display());
                }
                Some(token)
            }
            None => None,
        };
        if config.unsafe_disable_dedupe {
            eprintln!(
                "WARNING: --unsafe-disable-dedupe is enabled; replay protection is DISABLED (test-only)"
            );
        }
        let conn = db::open_db(&config.db_path)?;
        let options = IngestOptions {
            sample_interval_ms: config.sample_interval_ms,
            max_gap_ns: config.max_gap_ns,
            unsafe_disable_dedupe: config.unsafe_disable_dedupe,
        };
        Ok(Self {
            inner: Arc::new(CollectorInner {
                db: Mutex::new(conn),
                token,
                options,
            }),
        })
    }

    pub fn token(&self) -> Option<&str> {
        self.inner.token.as_deref()
    }

    pub fn ingest(&self, sample: &Sample) -> Result<IngestOutcome> {
        let mut conn = self
            .inner
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("collector database lock poisoned"))?;
        ingest::ingest_sample(&mut conn, sample, &self.inner.options)
    }

    pub fn usage(
        &self,
        machine_id: &str,
        from_ms: Option<i64>,
        to_ms: Option<i64>,
    ) -> Result<Option<UsageResponse>> {
        let conn = self
            .inner
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("collector database lock poisoned"))?;
        let state_fold = meter_core::StateFoldConfig {
            sample_interval_ms: self.inner.options.sample_interval_ms,
            max_gap_ms: state::state_gap_ms_from_ns(self.inner.options.max_gap_ns),
        };
        query::usage(&conn, machine_id, from_ms, to_ms, state_fold)
    }
}

/// Handle to a running collector on an ephemeral or fixed port, used by tests
/// and embedding callers.
pub struct ServerHandle {
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    join: Option<JoinHandle<()>>,
}

impl ServerHandle {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn shutdown(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        // Join handle is detached in Drop to avoid blocking a panicking test.
    }
}

/// Bind a collector synchronously on a background runtime thread. The actual
/// bound address is available immediately (supports `127.0.0.1:0`).
pub fn spawn_server(config: CollectorConfig) -> Result<ServerHandle> {
    let listener = StdTcpListener::bind(config.listen)
        .with_context(|| format!("binding collector to {}", config.listen))?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let collector = Collector::open(&config)?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let join = thread::Builder::new()
        .name("virtax-meter-collector".to_owned())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    eprintln!("collector: failed to build runtime: {error}");
                    return;
                }
            };
            runtime.block_on(async move {
                let listener = match tokio::net::TcpListener::from_std(listener) {
                    Ok(listener) => listener,
                    Err(error) => {
                        eprintln!("collector: failed to adopt listener: {error}");
                        return;
                    }
                };
                let app = api::router(collector);
                let served = axum::serve(listener, app).with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                });
                if let Err(error) = served.await {
                    eprintln!("collector: server error: {error}");
                }
            });
        })
        .context("spawning collector thread")?;
    Ok(ServerHandle {
        addr,
        shutdown: Some(shutdown_tx),
        join: Some(join),
    })
}

/// Run the collector in the foreground until Ctrl-C.
pub fn run_collector(config: CollectorConfig) -> Result<()> {
    config.validate()?;
    let collector = Collector::open(&config)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("building tokio runtime")?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(config.listen)
            .await
            .with_context(|| format!("binding collector to {}", config.listen))?;
        let addr = listener.local_addr()?;
        println!(
            "collector: listening on http://{} db={} token={} dedupe={}",
            addr,
            config.db_path.display(),
            if collector.token().is_some() {
                "on"
            } else {
                "off"
            },
            if config.unsafe_disable_dedupe {
                "OFF (UNSAFE TEST ONLY)"
            } else {
                "on"
            }
        );
        let app = api::router(collector);
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
            .context("serving collector")?;
        Ok(())
    })
}
