-- virtax-meter collector schema (README §5, with exact byte-ns memory and
-- anomaly audit columns added so the ledger matches core byte-for-byte).
CREATE TABLE IF NOT EXISTS meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
INSERT OR IGNORE INTO meta (key, value) VALUES ('schema_version', '1');

CREATE TABLE IF NOT EXISTS samples (
  machine_id TEXT NOT NULL,
  agent_id TEXT NOT NULL,
  epoch INTEGER NOT NULL,
  seq INTEGER NOT NULL,
  ts_ms INTEGER NOT NULL,
  mono_ns INTEGER NOT NULL,
  state TEXT NOT NULL,
  state_lost INTEGER NOT NULL DEFAULT 0,
  raw_json TEXT NOT NULL,
  PRIMARY KEY (machine_id, agent_id, epoch, seq)
);
CREATE INDEX IF NOT EXISTS samples_machine_ts ON samples (machine_id, ts_ms);

CREATE TABLE IF NOT EXISTS baselines (
  machine_id TEXT NOT NULL,
  source TEXT NOT NULL,
  source_key TEXT NOT NULL,
  gen TEXT NOT NULL,
  value INTEGER NOT NULL,
  ts_ms INTEGER NOT NULL,
  mono_ns INTEGER NOT NULL,
  PRIMARY KEY (machine_id, source, source_key)
);

CREATE TABLE IF NOT EXISTS deltas (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  machine_id TEXT NOT NULL,
  ts_ms INTEGER NOT NULL,
  cpu_ns INTEGER NOT NULL DEFAULT 0,
  net_rx_bytes INTEGER NOT NULL DEFAULT 0,
  net_tx_bytes INTEGER NOT NULL DEFAULT 0,
  mem_byte_ns INTEGER NOT NULL DEFAULT 0,
  mem_byte_ms INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS deltas_machine_ts ON deltas (machine_id, ts_ms);

CREATE TABLE IF NOT EXISTS machine_state (
  machine_id TEXT PRIMARY KEY,
  last_ts_ms INTEGER,
  last_state TEXT,
  prev_mem_mono_ns INTEGER,
  prev_mem_bytes INTEGER,
  accepted_samples INTEGER NOT NULL DEFAULT 0
);

-- C5 state-interval tracker: one observation per accepted sample (plus any
-- explicit transition observations); event_id dedupes replays.
CREATE TABLE IF NOT EXISTS state_events (
  event_id TEXT PRIMARY KEY,
  machine_id TEXT NOT NULL,
  state TEXT NOT NULL,
  ts_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS state_events_machine_ts ON state_events (machine_id, ts_ms);

CREATE TABLE IF NOT EXISTS losses (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  machine_id TEXT,
  reason TEXT NOT NULL,
  at_ms INTEGER,
  max_lost_ms INTEGER,
  detail TEXT
);
CREATE INDEX IF NOT EXISTS losses_machine ON losses (machine_id, at_ms);

CREATE TABLE IF NOT EXISTS anomalies (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  machine_id TEXT NOT NULL,
  ts_ms INTEGER NOT NULL,
  kind TEXT NOT NULL,
  detail TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS anomalies_machine ON anomalies (machine_id, ts_ms);
