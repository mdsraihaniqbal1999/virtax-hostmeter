# C7 known-load measurements

- **Date:** 2026-12-29 05:59:29 UTC → 2026-12-29 06:01:46 UTC
- **Verdict:** **PASS**
- **Machine:** `mch_9eb5857f020203808e05` (M1), peer `mch_699f7dc83a80252c3bf8` (M2, `10.64.0.3`)
- **Stack:** agent 250 ms, reference 200 ms, collector sample interval 250 ms / max gap 750 ms
- **Raw log:** `known-load.log`

| Test | Expected / reference | Meter measured | Error vs reference | Pre-declared check | Pass |
|---|---|---:|---:|---|---|
| CPU burn, 60 s wall | guest busy 53310000000 ns (88.8% of 60 s wall due to vCPU steal); reference 53680000000 ns | 53680000000 ns | 0.000% vs ref; 0.694% vs guest /proc/stat; nominal 60 s wall 10.533% | ≤1% ref; ≤5% guest busy | ✅ |
| Network payload, 64 MiB | payload 67108864 B; reference 67205100 B | 67205100 B | 0.000% vs ref; +0.143% vs payload (framing) | ≤1% ref; includes payload | ✅ |
| Memory integral, 256 MiB held 60 s | reference 19511404642 B·s | 19491375790 B·s | 0.103% (allowed 390228092 B·s) | ≤2% ref | ✅ |
| Agent SIGKILL + restart ×10 | 10 crash events; losses ≤5 s each | 44 lost-state rows; max loss 541 ms; restart 526–533 ms | duplicate keys 0; SQLite ok | no double count; loss rows bounded ≤5 s | ✅ |

The per-user log and JSON contain full deltas, timings, and loss summaries.
