# Dedupe-off negative control — seed 42

- **Verdict:** **FAIL** (expected FAIL by double count)
- Machine: `mch_9eb5857f020203808e05`
- Replayed batches/cycles: 10
- Samples per batch: 20
- Deliveries: 200
- Statuses: `{"accepted":200}`

## Totals before → after

| Field | Before | After | Difference |
|---|---:|---:|---:|
| cpu_ns | 2010000000 | 249110000000 | 247100000000 |
| net_rx_bytes | 5782 | 379362 | 373580 |
| net_tx_bytes | 1006508 | 51409788 | 50403280 |
| memory_byte_seconds | 120834601 | 1224616963 | 1103782362 |

**Double counting detected with dedupe disabled — the protection is doing real work.**