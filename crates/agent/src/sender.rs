//! Dedicated sender thread: drains the spool in order, retries with backoff,
//! and never blocks the sampling loop on network I/O.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use meter_core::Sample;

use crate::spool::Spool;

/// Transport sends one sample to the collector. Returning `Err` means the
/// sample stays in the spool and will be retried later.
pub trait Transport: Send + Sync {
    fn send(&self, sample: &Sample) -> Result<()>;
}

#[derive(Debug, Clone)]
pub struct HttpTransport {
    url: String,
    token: Option<String>,
    timeout: Duration,
    agent: ureq::Agent,
}

impl HttpTransport {
    pub fn new(collector_url: &str, token: Option<String>, timeout: Duration) -> Result<Self> {
        let base = collector_url.trim_end_matches('/');
        if base.is_empty() {
            bail!("collector URL is empty");
        }
        if !base.starts_with("http://") && !base.starts_with("https://") {
            bail!("collector URL must start with http:// or https://: {base}");
        }
        let url = format!("{base}/samples");
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(timeout)
            .timeout_read(timeout)
            .timeout_write(timeout)
            .build();
        Ok(Self {
            url,
            token,
            timeout,
            agent,
        })
    }

    pub fn from_config(
        collector_url: &str,
        token_file: Option<&PathBuf>,
        timeout_ms: u64,
    ) -> Result<Self> {
        let token = match token_file {
            Some(path) => {
                let token = fs::read_to_string(path)
                    .with_context(|| format!("reading token file {}", path.display()))?;
                let token = token.trim().to_owned();
                if token.is_empty() {
                    bail!("token file {} is empty", path.display());
                }
                Some(token)
            }
            None => None,
        };
        Self::new(
            collector_url,
            token,
            Duration::from_millis(timeout_ms.max(1)),
        )
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}

impl Transport for HttpTransport {
    fn send(&self, sample: &Sample) -> Result<()> {
        let body = serde_json::to_string(sample).context("serializing sample for HTTP")?;
        let mut request = self
            .agent
            .post(&self.url)
            .set("Content-Type", "application/json")
            .set("Accept", "application/json");
        if let Some(token) = &self.token {
            request = request.set("Authorization", &format!("Bearer {token}"));
        }
        match request.send_string(&body) {
            Ok(_response) => Ok(()),
            Err(ureq::Error::Status(code, response)) => {
                let body = response.into_string().unwrap_or_default();
                Err(anyhow!(
                    "collector returned HTTP {code}: {}",
                    body.chars().take(200).collect::<String>()
                ))
            }
            Err(ureq::Error::Transport(error)) => {
                Err(anyhow!("collector transport error: {error}"))
            }
        }
    }
}

/// Handle to the background sender and the shared wakeup condition.
#[derive(Debug)]
pub struct SenderHandle {
    spool: Arc<Mutex<Spool>>,
    wake: Arc<(Mutex<u64>, Condvar)>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    retry_initial: Duration,
    retry_max: Duration,
}

impl SenderHandle {
    pub fn spawn(
        spool: Arc<Mutex<Spool>>,
        transport: Arc<dyn Transport>,
        retry_initial: Duration,
        retry_max: Duration,
    ) -> Self {
        let wake = Arc::new((Mutex::new(0u64), Condvar::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_spool = spool.clone();
        let thread_wake = wake.clone();
        let thread_stop = stop.clone();
        let retry_initial = retry_initial.max(Duration::from_millis(1));
        let retry_max = retry_max.max(retry_initial);
        let join = thread::Builder::new()
            .name("virtax-meter-sender".to_owned())
            .spawn(move || {
                sender_loop(
                    thread_spool,
                    transport,
                    thread_wake,
                    thread_stop,
                    retry_initial,
                    retry_max,
                )
            })
            .expect("spawning sender thread");
        Self {
            spool,
            wake,
            stop,
            join: Some(join),
            retry_initial,
            retry_max,
        }
    }

    pub fn wake(&self) {
        let (lock, condvar) = &*self.wake;
        let mut generation = lock.lock().expect("wake lock poisoned");
        *generation = generation.wrapping_add(1);
        condvar.notify_all();
    }

    /// Wait until the spool is empty or the timeout expires (tests and smoke
    /// checks use this; production does not need to wait before shutdown).
    pub fn wait_drained(&self, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if self.spool.lock().expect("spool lock poisoned").is_empty() {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }

    pub fn retry_initial(&self) -> Duration {
        self.retry_initial
    }

    pub fn retry_max(&self) -> Duration {
        self.retry_max
    }
}

impl Drop for SenderHandle {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

fn sender_loop(
    spool: Arc<Mutex<Spool>>,
    transport: Arc<dyn Transport>,
    wake: Arc<(Mutex<u64>, Condvar)>,
    stop: Arc<AtomicBool>,
    retry_initial: Duration,
    retry_max: Duration,
) {
    let mut backoff = retry_initial;
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let next = spool.lock().expect("spool lock poisoned").peek().cloned();
        match next {
            Some(sample) => match transport.send(&sample) {
                Ok(()) => {
                    if let Err(error) = spool.lock().expect("spool lock poisoned").ack(&sample) {
                        eprintln!("sender: failed to compact spool after ack: {error:#}");
                    }
                    backoff = retry_initial;
                }
                Err(error) => {
                    eprintln!(
                        "sender: POST failed for machine={} epoch={} seq={}: {error:#}; retry in {} ms",
                        sample.machine_id,
                        sample.epoch.get(),
                        sample.seq.get(),
                        backoff.as_millis()
                    );
                    wait_for_change(&wake, &stop, Some(backoff));
                    backoff = (backoff * 2).min(retry_max);
                }
            },
            None => {
                wait_for_change(&wake, &stop, None);
            }
        }
    }
}

/// Wait until the wake generation changes, stop is set, or the optional
/// timeout elapses.
fn wait_for_change(
    wake: &Arc<(Mutex<u64>, Condvar)>,
    stop: &Arc<AtomicBool>,
    timeout: Option<Duration>,
) {
    let (lock, condvar) = &**wake;
    let mut generation = lock.lock().expect("wake lock poisoned");
    let seen = *generation;
    if stop.load(Ordering::SeqCst) {
        return;
    }
    match timeout {
        Some(timeout) => {
            let result = condvar
                .wait_timeout_while(generation, timeout, |current| *current == seen)
                .expect("wake condvar poisoned");
            generation = result.0;
        }
        None => {
            while *generation == seen && !stop.load(Ordering::SeqCst) {
                generation = condvar.wait(generation).expect("wake condvar poisoned");
            }
        }
    }
    drop(generation);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spool::Spool;
    use meter_core::{AgentId, Epoch, MachineId, RunState, Seq, SourceReading};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex as StdMutex;

    fn sample(seq: u64) -> Sample {
        Sample {
            machine_id: MachineId::from("m1"),
            agent_id: AgentId::from("worker-0"),
            epoch: Epoch(7),
            seq: Seq(seq),
            ts_ms: 1_000 + seq as i64 * 5_000,
            mono_ns: 1_000_000 + seq * 5_000_000_000,
            state: RunState::Running,
            state_lost: false,
            readings: vec![SourceReading::cpu("pid=1", "pid=1,start=1", seq * 10)],
        }
    }

    #[derive(Default)]
    struct RecordingTransport {
        sent: StdMutex<Vec<u64>>,
        fail_first: AtomicBool,
    }

    impl Transport for RecordingTransport {
        fn send(&self, sample: &Sample) -> Result<()> {
            if self.fail_first.swap(false, Ordering::SeqCst) {
                bail!("simulated collector down");
            }
            self.sent.lock().unwrap().push(sample.seq.get());
            Ok(())
        }
    }

    #[test]
    fn sender_drains_in_order_after_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Arc::new(StdMutex::new(
            Spool::open(tmp.path().join("spool.ndjson"), 3_600_000, 1_000_000, 5_000).unwrap(),
        ));
        for i in 0..4 {
            spool.lock().unwrap().append(&sample(i), 20_000).unwrap();
        }
        let transport = Arc::new(RecordingTransport::default());
        transport.fail_first.store(true, Ordering::SeqCst);
        let mut sender = SenderHandle::spawn(
            spool.clone(),
            transport.clone(),
            Duration::from_millis(5),
            Duration::from_millis(20),
        );
        sender.wake();
        assert!(sender.wait_drained(Duration::from_secs(2)));
        sender.stop_and_join();
        assert_eq!(*transport.sent.lock().unwrap(), vec![0, 1, 2, 3]);
        assert!(spool.lock().unwrap().is_empty());
    }

    #[test]
    fn stalled_transport_does_not_block_spool_append() {
        let tmp = tempfile::tempdir().unwrap();
        let spool = Arc::new(StdMutex::new(
            Spool::open(tmp.path().join("spool.ndjson"), 3_600_000, 1_000_000, 5_000).unwrap(),
        ));
        struct BlockingTransport {
            release: Arc<AtomicBool>,
        }
        impl Transport for BlockingTransport {
            fn send(&self, _sample: &Sample) -> Result<()> {
                while !self.release.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(2));
                }
                Ok(())
            }
        }
        let release = Arc::new(AtomicBool::new(false));
        let sender = SenderHandle::spawn(
            spool.clone(),
            Arc::new(BlockingTransport {
                release: release.clone(),
            }),
            Duration::from_millis(5),
            Duration::from_millis(20),
        );
        for i in 0..6 {
            spool.lock().unwrap().append(&sample(i), 60_000).unwrap();
            sender.wake();
        }
        // Appends complete while the sender thread is blocked inside send().
        assert_eq!(spool.lock().unwrap().len(), 6);
        release.store(true, Ordering::SeqCst);
        assert!(sender.wait_drained(Duration::from_secs(2)));
        drop(sender);
    }

    #[test]
    fn http_transport_posts_sample_with_bearer_token() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 512];
            loop {
                let read = stream.read(&mut chunk).unwrap();
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
                if let Some(pos) = find_header_end(&buffer) {
                    let headers = String::from_utf8_lossy(&buffer[..pos]).to_string();
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            let line = line.to_ascii_lowercase();
                            line.strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if buffer.len() >= pos + 4 + content_length {
                        break;
                    }
                }
            }
            let pos = find_header_end(&buffer).unwrap();
            let headers = String::from_utf8_lossy(&buffer[..pos]).to_string();
            let body = String::from_utf8_lossy(&buffer[pos + 4..]).to_string();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                )
                .unwrap();
            (headers, body)
        });

        let transport = HttpTransport::new(
            &format!("http://{}", addr),
            Some("secret-token".to_owned()),
            Duration::from_secs(2),
        )
        .unwrap();
        transport.send(&sample(3)).unwrap();
        let (headers, body) = handle.join().unwrap();
        let headers_lower = headers.to_ascii_lowercase();
        assert!(headers.starts_with("POST /samples HTTP/1.1"));
        assert!(headers_lower.contains("authorization: bearer secret-token"));
        assert!(headers_lower.contains("content-type: application/json"));
        let parsed: Sample = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed.seq, Seq(3));
    }

    #[test]
    fn http_transport_reports_error_status() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 1024];
            let _ = stream.read(&mut buffer);
            stream
                .write_all(
                    b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nboom",
                )
                .unwrap();
        });
        let transport =
            HttpTransport::new(&format!("http://{}", addr), None, Duration::from_secs(2)).unwrap();
        let error = transport.send(&sample(0)).unwrap_err();
        assert!(error.to_string().contains("HTTP 500"));
        handle.join().unwrap();
    }

    fn find_header_end(buffer: &[u8]) -> Option<usize> {
        buffer.windows(4).position(|window| window == b"\r\n\r\n")
    }
}
