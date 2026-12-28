//! Agent runner: sample host sources into per-machine samples, persist state
//! before enqueueing, enqueue into the spool, and let the sender thread drain
//! it asynchronously.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use meter_core::{AgentId, Epoch, MachineId, Sample, Seq};

use crate::clock::{Clock, SystemClock};
use crate::config::AgentConfig;
use crate::discovery::Discovery;
use crate::metadata::MetadataSource;
use crate::net_source::NetSource;
use crate::proc_source::ProcSource;
use crate::sender::{HttpTransport, SenderHandle, Transport};
use crate::spool::{DroppedSpan, Spool};
use crate::state_store::{LoadStatus, StateStore};
use crate::vx_cli::VxCliAdapter;

#[derive(Debug, Clone)]
pub struct TickOutcome {
    pub samples: Vec<Sample>,
    pub spare_pids: Vec<u32>,
    pub unmapped_pids: Vec<u32>,
    pub unmapped_taps: Vec<String>,
}

pub struct AgentRunner {
    config: AgentConfig,
    clock: Arc<dyn Clock>,
    discovery: Discovery,
    state: StateStore,
    spool: Arc<Mutex<Spool>>,
    sender: SenderHandle,
    sender_stopped: bool,
}

impl AgentRunner {
    pub fn new(
        config: AgentConfig,
        clock: Arc<dyn Clock>,
        transport: Arc<dyn Transport>,
    ) -> Result<Self> {
        validate_config(&config)?;
        std::fs::create_dir_all(&config.state_dir).with_context(|| {
            format!(
                "creating agent state directory {}",
                config.state_dir.display()
            )
        })?;
        let now_ms = clock.wall_ms();
        let state_path = config.state_dir.join("state.json");
        let state = StateStore::open(&state_path, now_ms)?;
        let spool_path = config.state_dir.join("spool.ndjson");
        let spool = Arc::new(Mutex::new(Spool::open(
            spool_path,
            config.spool_max_age_ms,
            config.spool_max_bytes,
            config.interval_ms,
        )?));
        // Entries that aged out while the agent was down must not be replayed.
        spool
            .lock()
            .map_err(|_| anyhow!("spool lock poisoned"))?
            .prune_at(now_ms)?;
        let sender = SenderHandle::spawn(
            spool.clone(),
            transport,
            Duration::from_millis(config.retry_initial_ms.max(1)),
            Duration::from_millis(config.retry_max_ms.max(config.retry_initial_ms.max(1))),
        );
        if !spool.lock().expect("spool lock poisoned").is_empty() {
            // Replay anything left from a crash while the collector was down.
            sender.wake();
        }
        let discovery = Discovery::new(
            ProcSource::new(&config.proc_root, config.clk_tck),
            NetSource::new(&config.sys_class_net, &config.tap_prefix),
        );
        Ok(Self {
            config,
            clock,
            discovery,
            state,
            spool,
            sender,
            sender_stopped: false,
        })
    }

    pub fn config(&self) -> &AgentConfig {
        &self.config
    }

    pub fn load_status(&self) -> LoadStatus {
        self.state.status()
    }

    pub fn epoch(&self) -> u64 {
        self.state.epoch()
    }

    pub fn spool_len(&self) -> usize {
        self.spool.lock().expect("spool lock poisoned").len()
    }

    pub fn dropped_spans(&self) -> Vec<DroppedSpan> {
        self.spool
            .lock()
            .expect("spool lock poisoned")
            .dropped_spans()
            .to_vec()
    }

    pub fn spool_path(&self) -> std::path::PathBuf {
        self.spool
            .lock()
            .expect("spool lock poisoned")
            .path()
            .to_path_buf()
    }

    /// Wait until the sender thread has acknowledged every spooled sample.
    pub fn wait_drained(&self, timeout: Duration) -> bool {
        self.sender.wait_drained(timeout)
    }

    /// Take one discovery snapshot, build samples, persist state (write-ahead)
    /// and append samples to the spool before waking the sender.
    pub fn tick(&mut self, metadata: &dyn MetadataSource) -> Result<TickOutcome> {
        let snapshot = self.discovery.snapshot(metadata)?;
        let ts_ms = self.clock.wall_ms();
        let mono_ns = self.clock.mono_ns();
        let epoch = self.state.epoch();
        let mut samples = Vec::with_capacity(snapshot.machines.len());

        for machine in snapshot.machines.values() {
            let seq = self.state.next_seq_for(&machine.machine_id);
            let state_lost = self.state.should_mark_lost(&machine.machine_id);
            samples.push(Sample {
                machine_id: MachineId::from(machine.machine_id.clone()),
                agent_id: AgentId::from(self.config.worker_id.clone()),
                epoch: Epoch(epoch),
                seq: Seq(seq),
                ts_ms,
                mono_ns,
                state: machine.info.state,
                state_lost,
                readings: machine.readings.clone(),
            });
        }

        // Write-ahead: state is durable before any sample enters the spool.
        self.state.record_samples(&samples)?;

        if !samples.is_empty() {
            let mut spool = self
                .spool
                .lock()
                .map_err(|_| anyhow!("spool lock poisoned"))?;
            for sample in &samples {
                spool.append(sample, ts_ms)?;
            }
            drop(spool);
            self.sender.wake();
        }

        Ok(TickOutcome {
            samples,
            spare_pids: snapshot.spare_pids,
            unmapped_pids: snapshot.unmapped_pids,
            unmapped_taps: snapshot.unmapped_taps,
        })
    }

    pub fn tick_and_log(&mut self, metadata: &dyn MetadataSource) -> Result<TickOutcome> {
        let outcome = self.tick(metadata)?;
        println!(
            "agent: tick epoch={} machines={} spare={:?} unmapped_pids={:?} unmapped_taps={:?}",
            self.state.epoch(),
            outcome.samples.len(),
            outcome.spare_pids,
            outcome.unmapped_pids,
            outcome.unmapped_taps
        );
        Ok(outcome)
    }

    /// Run the sampling loop until stop is set (or one tick in `--once`
    /// mode), then mark a clean shutdown and stop the sender thread.
    pub fn run(&mut self, metadata: &dyn MetadataSource, stop: &AtomicBool) -> Result<()> {
        let interval = Duration::from_millis(self.config.interval_ms.max(1));
        loop {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let started = Instant::now();
            match self.tick_and_log(metadata) {
                Ok(_) => {}
                Err(error) => {
                    eprintln!("agent: tick failed: {error:#}");
                    if self.config.once {
                        self.shutdown()?;
                        return Err(error);
                    }
                }
            }
            if self.config.once {
                break;
            }
            let mut remaining = interval.saturating_sub(started.elapsed());
            while !remaining.is_zero() && !stop.load(Ordering::SeqCst) {
                let chunk = remaining.min(Duration::from_millis(100));
                thread::sleep(chunk);
                remaining = remaining.saturating_sub(chunk);
            }
        }
        self.shutdown()?;
        Ok(())
    }

    /// Persist a clean-shutdown marker and stop the sender thread. Unacked
    /// spool entries stay on disk for the next start to replay.
    pub fn shutdown(&mut self) -> Result<()> {
        if self.sender_stopped {
            return Ok(());
        }
        let result = self.state.mark_clean_shutdown();
        self.sender.stop_and_join();
        self.sender_stopped = true;
        result
    }

    /// Simulate a hard kill: stop the sender thread without marking the state
    /// clean (the state file remains dirty, so the next start records a loss).
    pub fn abort(&mut self) {
        if !self.sender_stopped {
            self.sender.stop_and_join();
            self.sender_stopped = true;
        }
    }
}

impl Drop for AgentRunner {
    fn drop(&mut self) {
        if !self.sender_stopped {
            self.sender.stop_and_join();
            self.sender_stopped = true;
        }
    }
}

/// Run the production agent with the real system clock, HTTP transport,
/// `vx` CLI metadata adapter, and SIGINT/SIGTERM handling.
pub fn run_agent(config: AgentConfig) -> Result<()> {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let transport: Arc<dyn Transport> = Arc::new(HttpTransport::from_config(
        &config.collector_url,
        config.token_file.as_ref(),
        config.http_timeout_ms,
    )?);
    let stop = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, stop.clone())
        .context("registering SIGTERM handler")?;
    signal_hook::flag::register(signal_hook::consts::SIGINT, stop.clone())
        .context("registering SIGINT handler")?;

    let metadata = VxCliAdapter::new(config.vx_bin.clone(), config.journal_unit.clone());
    let mut runner = AgentRunner::new(config, clock, transport)?;
    println!(
        "agent: state={} status={} epoch={} spool={}",
        runner.state.path().display(),
        runner.state.status().as_str(),
        runner.state.epoch(),
        runner.spool_path().display()
    );
    runner.run(&metadata, &stop)
}

/// Testable entry point with an injected metadata source, transport, clock
/// and stop flag.
pub fn run_agent_with(
    config: AgentConfig,
    metadata: &dyn MetadataSource,
    transport: Arc<dyn Transport>,
    clock: Arc<dyn Clock>,
    stop: &AtomicBool,
) -> Result<()> {
    let mut runner = AgentRunner::new(config, clock, transport)?;
    runner.run(metadata, stop)
}

/// Helper to validate config before starting (used by CLI and tests).
pub fn validate_config(config: &AgentConfig) -> Result<()> {
    if config.interval_ms == 0 {
        bail!("sample interval must be positive");
    }
    if config.spool_max_bytes == 0 {
        bail!("spool max bytes must be positive");
    }
    if config.clk_tck == 0 {
        bail!("CLK_TCK must be positive");
    }
    if config.worker_id.trim().is_empty() {
        bail!("worker-id must not be empty");
    }
    Ok(())
}
