# MON-SPIKE-07 — Store size and agent cost

> The throw-away code of this spike (`tools/spikes/mon-NN-*`) was removed from the tree on 2026-12-11 to keep the repository clean. Paths below that point into it are in git history at commit `5bbeb79`. The Sentry envelope fixtures moved to `tools/test-fixtures/sentry-envelopes/`.

Date: 2026-12-11. Branch `feat/monitoring-0`. Spike crate: `tools/spikes/mon-07-collector/` (own empty `[workspace]`, not a member). Host: `ubuntu-empty`.

Question (`docs/MONITORING.md` section 12, `docs/TASKS.md:360`): how big is the agent's local store per host and day, what do memory and CPU cost on a 1 vCPU / 1 GB host, and which retention defaults and resource budget replace the plan's starting values (15 s for 48 h, 1 min for 14 d, 15 min for 180 d, a disk cap, under 40 MB resident, under 1 % of one core)?

**Result: store side settled, cost side only partly measured; the pass line ("runs for a day") was not met.** The store side is measured in full (synthetic days at full speed through the real insert, roll-up and prune code, 180 days per case): the tier lengths stay, the schema and page size are chosen, a default disk cap is derived. The cost side is a 1.08 h live reading of a prototype without socket, rules or hub; by the owner's decision (2026-12-11) the day-long run is deferred to when the agent feature is complete (section "24 h run: deferred"). The memory and CPU budgets stay at the plan's starting values.

## Versions

| Item | Version | Source |
|---|---|---|
| rustc / cargo | 1.100.0 | same pin as `ci.yml` and MON-SPIKE-01 |
| Zig / cargo-zigbuild | 0.17.1 / 0.24.1 | reused from `tools/spikes/mon-01-static/.tools/`, not downloaded again |
| Target | `x86_64-unknown-linux-musl`, static (route (a) of MON-SPIKE-01) | `build.sh` |
| rusqlite / libsqlite3-sys | 0.43.0 / 0.40.0, feature `bundled` (SQLite 3.54.1 as printed in MON-SPIKE-01) | `Cargo.lock`; `crates/storage/Cargo.toml:10` |
| libc / tokio (optional feature) | 0.2.191 / 1.54.1 (`rt`, `time`, `process`, `io-util`, `macros`) | `Cargo.lock`, same versions as the root lock |
| Release profile | `opt-level 3`, fat LTO, `codegen-units 1`, `panic = unwind`, `strip` | `Cargo.toml` of the spike |
| Binary | threads: 2,362,912 bytes, SHA-256 `762e17f143ad72bc1e0dfb10343ffab625847ac1932d393820df22d9c6fd9854` (the one running on the host); tokio variant: 2,466,592 bytes | `build.sh` output |
| Host `ubuntu-empty` | Ubuntu 24.04.5 LTS, kernel 6.8.0-149-generic, systemd 255, cgroup v2, 1 vCPU, 961 MB RAM, 495 MB swap, root | `ssh` output |
| Simulation machine | this PC, WSL `Ubuntu-24.04` (2 vCPU, 4 GB, kernel 6.6.87.2), database files on WSL's own ext4 disk (`/tmp`), two to four simulations at a time | `wsl` output |

The first simulation cases (`packed` 4 KB and 8 KB, `narrow`, `rowid` for 175 series; `packed` 4 KB and 8 KB, `narrow` for 395) ran with the deployed binary itself. The later cases (16 KB and 32 KB pages, roll-up column variants, `narrow-sid`, the last `rowid` case) ran with a rebuild (SHA-256 `33be4452c9e77ab0...`) that only adds the `--roll-cols` option to `simulate`; the collector code path is the same.

## The prototype

Throw-away Rust, 1,294 lines in `src/`: `collect.rs` (what is read), `store.rs` (four schemas behind one interface, roll-up, prune), `journal.rs` (journal follower), `procself.rs` (self-report), `sim.rs`, `report.rs`, `enc.rs` (varints), `main.rs` (`run`, `simulate`, `report`). No production code was touched.

**Every 15 s (aligned to the wall clock)**, one pass, one SQLite transaction:

| Group | Source | Series |
|---|---|---:|
| CPU | `/proc/stat` first line, 8 counters as per-tick deltas | 8 |
| Memory | `/proc/meminfo`: total, available, free, buffers, cached, swap total, swap free, dirty (kB) | 8 |
| Load | `/proc/loadavg` x 100 | 3 |
| Disks | `/proc/diskstats`, whole devices only: reads, read sectors, writes, written sectors, io ms, weighted io ms (deltas) | 6 per disk |
| Network | `/proc/net/dev`, every interface except `lo`: rx and tx bytes, packets, errors plus drops (deltas) | 6 per interface |
| Pressure | `/proc/pressure/{cpu,memory,io}` avg10 x 100 (cpu some; memory some and full; io some and full) | 5 |
| Filesystems | `/proc/mounts` ext4, xfs, btrfs, vfat, zfs and similar, one per device, `statvfs`: total, available, inodes available | 3 per filesystem |
| Cgroups | every `*.service` and `docker-<id>.scope` directly under `system.slice`, plus `/sys/fs/cgroup/docker/<id>` (cgroupfs driver): `cpu.stat` `usage_usec` (delta), `memory.current`, `io.stat` rbytes and wbytes summed over devices (deltas), `pids.current` | 5 per cgroup |
| Journal | counters per (unit, priority) from the `journalctl` child, only non-zero ones, `log.<unit>.p<N>` | varies |

Counters are stored as per-tick deltas (the first sight of a series stores nothing), ratios as hundredths, memory as the kernel reports it; everything is an integer, so no REAL values (always 8 bytes in SQLite) are stored. Cgroups are found by listing `system.slice` on every tick, so a container that appears or disappears starts and stops its series on the next tick (checked live: see "Findings").

**Series on the host** (`ubuntu-empty`, one disk, one interface, one filesystem): 169 to 184 per tick during the first hour (first tick 63 because counters need a second sample): 8 + 8 + 3 + 6 + 6 + 5 + 3 = 39 host series, about 100 cgroup series (18 to 21 services and 2 containers of the other agent's Compose app), and the journal counters (3 to 30 per tick). 245 different series were seen in 65 minutes, because containers and login sessions come and go (see Findings). For the simulation: **175 series** (the first reading) for this host and **395** for a heavier one, 175 + 20 containers x (5 cgroup series + 6 series of a `veth` interface) = 395. Each Docker container adds one `veth` interface on the host, which is why the network series scale with containers.

**Journal.** `journalctl --output=json --follow --no-pager --output-fields=_SYSTEMD_UNIT,SYSLOG_IDENTIFIER,PRIORITY --cursor-file=<data dir>/journal.cursor` as a child process in its own thread; each line is cut by string search (no JSON library), counted in a map, and the map is emptied into the tick. `--cursor-file` is journalctl's own "resume from saved cursor"; the child is restarted after 10 s if it dies. No line is stored. The child's `VmRSS`, `VmHWM` and CPU time are read from `/proc/<pid>` and reported apart from the collector's own.

**Self-report, every minute**, into table `selfcost` of the same database: `VmRSS`, `VmHWM`, `utime + stime` (clock ticks) and `write_bytes` (`/proc/self/io`) of the collector, `VmRSS`, `VmHWM`, CPU ticks of the `journalctl` child, the mean duration of a tick in that minute, and the series count of the last tick. CPU percent is the delta of ticks over the delta of time between two reports.

### Store design

All schemas keep three tiers (`s15`, `r1`, `r15`) plus `series(id, name)`, `meta`, `selfcost`. Roll-ups carry min, max and avg. Common settings, chosen for size and for few writes: integer epoch-second timestamps; integer values; `journal_mode=WAL`; `synchronous=NORMAL` (WAL commits are not fsynced; an operating-system crash can lose the last few ticks but cannot corrupt the file, and an application crash loses nothing); one transaction per tick; `cache_size` 512 KB; `mmap_size` 0; `wal_autocheckpoint` 256 pages and `journal_size_limit` 1 MB so the WAL stays near 1 MB; roll-up every minute for the minutes that closed (and every 15 minutes for the quarter hours that closed), then prune by tier.

| Schema | Layout |
|---|---|
| `rowid` | `s15(ts, sid, v)` ordinary table plus an index on `(ts, sid)`: the naive form |
| `narrow` | same columns, `WITHOUT ROWID`, primary key `(ts, sid)`: one row per sample and series, time first |
| `narrow-sid` | `WITHOUT ROWID`, primary key `(sid, ts)`: series first, good for reading one series |
| `packed` | one row per timestamp: `ts INTEGER PRIMARY KEY` (the rowid), `v BLOB` = for each series in id order: varint of the id gap, zigzag varint of the value. Roll-up rows carry min, max, avg per series in the same way |

The roll-up of the `narrow*` and `rowid` schemas is one `INSERT ... SELECT ... GROUP BY` per hour of new minutes; for `packed` it decodes the blobs in Rust and writes a new blob.

## Schema comparison (measured)

Method: `collector simulate` inserts N days of synthetic samples at full speed, through the same `insert_ticks`, `maintain` (roll-up and prune) code the live collector uses, 40 ticks per transaction (the live collector commits every tick) and `maintain` once per simulated hour, with the plan's retention (48 h / 14 d / 180 d). The synthetic values follow the mix the collector produces (cpu and io deltas with many zeros and rare bursts, byte-sized memory gauges as random walks, small gauges for pids, load and pressure, sparse log counters); deltas and gauges are random, so real data may compress differently (see "Not checked"). After the run it prints bytes per tier from `dbstat` (pages in use), the file and WAL size, the file after `wal_checkpoint(TRUNCATE)` and after `VACUUM`, and the time to read one series from each tier (cold page cache of a just-written file, WSL). All 180-day cases below: the raw tier holds the last 48 h, the 1 min tier the last 14 d, the 15 min tier all 180 d. Raw results: `sim-results.txt`.

### Host of the 175 series (180 simulated days each)

Sizes in MB (10^6 bytes), tier columns are used pages (`dbstat`); "after VACUUM" is the file size.

| Schema, page size | 15 s (48 h) | 1 min (14 d) | 15 min (180 d) | Sum of tiers | File | WAL | After VACUUM | Insert + roll-up of 180 d |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `rowid`, 4 KB | 69.7 | 147.6 | 123.6 | 341.0 | 342.9 | 1.05 | 322.4 | 1407 s |
| `narrow`, 4 KB | 30.6 | 78.8 | 69.0 | 178.3 | 179.2 | 1.05 | 156.8 | 701 s |
| `packed`, 4 KB | 6.8 | 41.3 | 35.5 | 83.5 | 83.8 | 1.05 | 83.5 | 208 s |
| `packed`, 8 KB | 6.8 | 33.1 | 28.4 | 68.2 | 68.5 | 1.05 | 68.2 | 115 s |
| **`packed`, 16 KB** | **6.6** | **30.1** | **25.8** | **62.4** | 62.8 | 1.07 | 62.5 | 134 s |
| `packed`, 32 KB | 6.6 | 28.8 | 24.7 | 60.1 | 60.5 | 1.87 | 60.2 | 146 s |

Times were taken with two to four simulations running at once on a 2 vCPU PC; compare them with each other only roughly. `narrow-sid` was run for 14 days only (it is the slowest; 175 series): 15 s tier 29.6 MB, 1 min tier 76.7 MB, insert and roll-up 370 s against 56 s for `narrow` and 4 s for `packed` 16 KB over the same 14 days; it has the same size as `narrow` and costs more to write, in exchange for reading one series in 1 ms (the other `narrow` 66 ms, `packed` 43 ms for 48 h at 15 s).

### Heavier host of 395 series (20 containers), 180 simulated days

| Schema, page size | 15 s (48 h) | 1 min (14 d) | 15 min (180 d) | Sum of tiers | File | WAL | After VACUUM | Insert + roll-up of 180 d |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `rowid`, 4 KB | not finished | | | | | | | |
| `narrow`, 4 KB | 73.8 | 185.3 | 160.6 | 419.7 | 421.8 | 1.05 | 369.0 | 1798 s |
| `packed`, 4 KB | 15.8 | 82.8 | 71.0 | 169.6 | 170.2 | 1.05 | 169.7 | 329 s |
| `packed`, 8 KB | 15.8 | 82.7 | 70.9 | 169.4 | 170.0 | 1.05 | 169.4 | 150 s |
| **`packed`, 16 KB** | **15.8** | **66.1** | **57.3** | **139.2** | 139.8 | 3.43 | 139.3 | 235 s |
| `packed`, 32 KB | 15.6 | 66.1 | 56.8 | 138.5 | 139.1 | 1.61 | 138.6 | 274 s |

The 395-series `rowid` case was still running when the owner asked to wrap up (it needs about twice the time of the 175-series case, 1,407 s); it was not finished and is not reported. Its 175-series result is above.

### Bytes per series and day (derived: tier bytes / series / days the tier covers)

| Schema | 15 s tier | 1 min tier | 15 min tier |
|---|---:|---:|---:|
| `rowid`, 4 KB (175 series) | 199,136 | 60,260 | 3,925 |
| `narrow`, 4 KB (175 / 395 series) | 87,350 / 93,430 | 32,153 / 33,513 | 2,190 / 2,258 |
| `packed`, 4 KB (175 / 395) | 19,345 / 19,982 | 16,837 / 14,979 | 1,127 / 999 |
| `packed`, 16 KB (175 / 395) | 18,771 / 19,951 | 12,278 / 11,958 | 819 / 806 |

Per series, the whole store at `packed` 16 KB is 62.4 MB / 175 = 357 KB and 139.2 MB / 395 = 352 KB (derived).

### What the comparison shows

- **One row per timestamp wins by a wide margin.** `packed` is 2.1 times smaller than `narrow` and 4.1 times smaller than the naive `rowid` form (4 KB pages, 175 series, sum of tiers), and 4.5 times smaller than `narrow` on the 15 s tier alone. Reason: a `narrow` row spends about 16 bytes (cell header, timestamp, series id, value) on a value that costs about 3.5 bytes packed; the timestamp and the id are stored once per sample instead of once per value.
- **`WITHOUT ROWID` roughly halves the naive form** (341 MB to 178 MB): the `rowid` table stores every row twice, once in the table and once in the `(ts, sid)` index.
- **Page size matters for the packed roll-up rows**, because those rows are large (a 1 min row of 175 series is about 1.6 KB, of 395 series about 3.3 KB; derived: tier bytes / rows). At 4 KB a row that is just over half a page leaves the rest of the page empty; at 16 KB the 1 min tier is 27 % smaller (30.1 against 41.3 MB, 175 series) and the 395-series case is 20 % smaller (66.1 against 82.8 MB). 32 KB gains only 4 % more, has a bigger WAL, and made the 15 min read 1.7 times slower in one case (243 against 144 ms): 16 KB is the pick. 8 KB helps the small host but not the heavy one (the row of 395 series does not fit twice).
- **Reading a series costs more with `packed`** (the blobs of the range are decoded, 58 ms for 48 h of 15 s samples, 10 ms for 24 h of 1 min, 144 ms for 180 d of 15 min on this PC, cold) than with `narrow-sid` (1 ms), but is in the same range as `narrow` (99 ms, 13 ms, 166 ms). A chart needs one request of this kind per series; the desktop reads from the agent, so about 0.1 s per series of agent CPU is the price for a store 2 to 4 times smaller.
- **Roll-up columns.** Keeping min, max and avg triples the 1 min and 15 min tiers compared with avg alone. `packed`, 175 series, 180 d, sum of tiers: min+max+avg 68.2 MB (8 KB pages), max+avg 50.7 MB, avg only 30.4 MB; at 16 KB with 395 series: 139.2 MB against 118.1 MB with max and avg. The default stays min, max, avg: it keeps the lowest value of a gauge visible (free memory, free disk) and the cost is small in absolute terms (the whole store is 62 to 139 MB).
- **WAL.** With `journal_size_limit` of 1 MB and `wal_autocheckpoint` of 256 pages the WAL file stays at 1.05 MB in the 4 KB cases; with 16 KB pages the same page count is 4 MB of WAL at most, seen up to 3.4 MB in the heavy case. Set the autocheckpoint to 64 pages at 16 KB, or measure it in the live run.

## Runtime: threads or tokio

Built both from the same source. The tick is synchronous in both; the tokio variant only replaces `thread::sleep` with a current-thread runtime's timer. Run side by side in WSL for 10 minutes each (`runtime-compare.sh 600`; WSL is not the 1 vCPU host, so only the comparison counts):

| Variant | Collector RSS (median, max) | Collector CPU | Binary |
|---|---|---|---:|
| plain threads (main thread plus a journal reader thread) | 2,048 kB, 2,048 kB | 0.017 % of a core | 2,362,912 B |
| `tokio` current-thread, features `rt`, `time` | 2,048 kB, 2,176 kB | 0.017 % | 2,466,592 B (+103,680) |

No difference that matters: the runtime itself is not where memory goes. **The live run uses the plain-threads build.** The comparison has a limit the real agent will not have: no socket server, no connections and no buffers, so it shows the cost of the runtime alone (about 0.1 MB, 100 KB of binary), not of an async socket stack. Stated here so nobody reads it as "tokio is free".

## What is installed on `ubuntu-empty`

| Item | Value |
|---|---|
| Binary | `/opt/senvakara-spike/collector` (threads build, SHA-256 above), root-owned, mode 0755 |
| User | `senvakara-spike`, system user, no home, shell `/usr/sbin/nologin`, supplementary group `systemd-journal` |
| Data | `/var/lib/senvakara-spike/` (`metrics.db`, `-wal`, `-shm`, `journal.cursor`), owner `senvakara-spike`, mode 0750 |
| Unit | `/etc/systemd/system/senvakara-spike.service`, enabled and running: `ExecStart=/opt/senvakara-spike/collector run --dir /var/lib/senvakara-spike --schema packed`, `Restart=on-failure`, `RestartSec=5`, `MemoryAccounting=yes`, `CPUAccounting=yes`, `IOAccounting=yes`, `TasksAccounting=yes`, `NoNewPrivileges=yes`, `ProtectSystem=strict`, `ReadWritePaths=/var/lib/senvakara-spike`, `ProtectHome=yes`, `PrivateTmp=yes` |
| Database settings | page size 4,096 (the live run did not get the 16 KB page size, see Decision) |

The unit is still running (see "Live run"). Remove everything with:

```bash
systemctl disable --now senvakara-spike.service
rm -f /etc/systemd/system/senvakara-spike.service && systemctl daemon-reload
rm -rf /opt/senvakara-spike /var/lib/senvakara-spike
userdel senvakara-spike
```

Nothing else on the host was changed: no reboot, no change to sshd, Docker or the other units. A temporary copy of the database for the series analysis went to `/tmp/mon07snap` on the host and was deleted again.

## Live run on `ubuntu-empty`

Start: the unit's `ActiveEnterTimestamp`, **`Fri 2026-12-11 08:50:02 UTC`**, the only start (`NRestarts=0`). Plain-threads build, schema `packed`, 4 KB pages, defaults (15 s tick, 48 h / 14 d / 180 d). The collector was left running.

### Final reading of this spike

Read with `read-results.sh` at **2026-12-11 09:54:59 UTC, after 3,897 s = 1.08 h** of running (full output kept in `out/read-final.txt`, git-ignored). Host load average 0.08 / 0.02 / 0.01, 2 containers of the other agent's app, 21 services.

| Item | Value |
|---|---|
| Series in the last tick / ever seen | 184 / 245 |
| Rows in the 15 s / 1 min / 15 min tier | 259 / 64 / 4 |
| 15 s tier used bytes, derived bytes per day | 135,168 B over 3,870 s, 3.02 MB per day (= used bytes / covered seconds x 86,400; about 16.4 KB per series and day for 184 series, from a page-granular count over one hour, so rough; simulation: 18.8 to 19.4 KB) |
| Database file / WAL | 249,856 B / 1,048,576 B |
| Collector RSS, median / max / `VmHWM` max | 2,468 kB / 2,696 kB / 2,696 kB (64 per-minute samples) |
| `journalctl` child RSS, median / max / `VmHWM` max | 10,996 kB / 11,372 kB / 11,372 kB |
| Collector CPU, average over the run / last hour | 0.012 % / 0.012 % of one core |
| `journalctl` child CPU | 0.003 % / 0.003 % |
| Unit cgroup `MemoryCurrent` / `MemoryPeak` | 3,502,080 B / 3,764,224 B (file pages of the journal are charged to the journal's cgroup, not here) |
| Unit cgroup CPU | `CPUUsageNSec` 588,079,000, so 0.015 % of one core (derived: / 3,897 s) |
| Mean tick duration (median of per-minute means / max) | 1,649 us / 3,144 us (read, parse and insert of about 180 series) |
| Bytes written by the unit (`IOWriteBytes`) | 6,987,776 B in 3,897 s, about 155 MB per day if it stayed constant (derived) |

Three earlier readings (08:52, 09:31 and 09:38 UTC) gave the same values within a few percent, with no growth of RSS beyond the 2.3 to 2.7 MB band.

### 24 h run: deferred

Owner decision, 2026-12-11: the day-long measurement is moved to when the agent feature is complete (phase 5 gate / phase 8), because a prototype without socket, rules or hub says little about the final agent's cost. **The pass line of MON-SPIKE-07, "a prototype collector runs for a day", was therefore not met**; what was run is 1.08 h.

What a run of this length cannot show: a daily cycle (cron jobs, backups, log rotation, traffic peaks), the effect of journal rotation and vacuuming on the `journalctl` child, a roll-up of a full 15 s tier (the 15 s tier holds 259 rows of 11,520, the 15 min tier 4 of 17,280: roll-ups and pruning of the live file are exercised for an hour only, the full tiers only by `simulate`), growth of the `series` table over days, and any slow memory growth (RSS stayed within 2.3 to 2.7 MB for the hour, which rules out only fast leaks). What it does show: the per-tick cost, steady memory at about 180 series, that cgroups appear and disappear without trouble, and the journal child's size.

The collector was left running (same start time), so a later reading is one command, `tools/spikes/mon-07-collector/read-results.sh`; a run of 24 h counts from `ActiveEnterTimestamp` above, and it reaches 24 h at `2026-12-12 08:50:02 UTC` if nothing restarts it.

## Findings that change the design

1. **Series cardinality is unbounded by names.** The journal counters are keyed by `_SYSTEMD_UNIT`, and every login gets a unit `session-<n>.scope`, every user `user@<uid>.service`: 54 `log.*` series after 40 minutes on a host nobody uses except test agents. Container ids and `veth` names do the same (245 series seen in 65 minutes against about 180 live at once). The agent needs a name normalisation (`session-*.scope` to one name), a cap per source and a garbage collection of series not seen for as long as the longest tier; the prototype's `series` table only grows.
2. **Cgroups that appear and disappear are picked up** on the next tick: two `docker-<id>.scope` units created by the other agent's Compose app show up as `cg.docker:<12 hex>.*` and disappearing ones simply stop. A counter that is first seen stores nothing until the second sample.
3. **The `journalctl` child is most of the memory.** About 11 MB RSS against 2.5 MB for the collector. Most of it is mapped journal file pages (shared, charged to the journal's own cgroup, not to the unit: the unit's `MemoryCurrent` is 3.5 MB), so "agent memory" depends on whether the budget counts RSS of the process tree or the unit's cgroup. This record reports both.
4. **Write volume is far above the data volume.** About 7.0 MB written in 65 minutes by the unit (`IOWriteBytes`, 4 KB pages, one commit per tick), about 155 MB per day if constant, against 3 MB a day of useful 15 s data: the WAL and checkpoint rewrite whole pages on every commit. The figure is from one hour and includes start-up writes; one commit per minute (buffering four ticks) would cut it, not measured here.

## Decision (recommended)

| Item | Recommendation | Based on |
|---|---|---|
| Tier lengths | **Keep 48 h / 14 d / 180 d.** A normal host (175 series) takes 62 MB at steady state, a host with 20 containers (395 series) 139 MB: nothing to save by cutting. | measured, 180 simulated days per case |
| Store schema | **One row per timestamp with a packed varint blob** (`packed`), integer timestamps, `ts` as rowid, series ids delta-coded, roll-up rows with min, max, avg. | measured: 2.1 to 4.1 times smaller than the alternatives |
| Page size | **16 KB** (set before the first table; `PRAGMA page_size`). 4 KB costs 34 % more at 175 series and 22 % more at 395. | measured |
| WAL and sync | `journal_mode=WAL`, `synchronous=NORMAL`, one transaction per tick, `journal_size_limit` 1 MB, autocheckpoint 64 pages at 16 KB, cache 512 KB. | used for the live run; the WAL stayed at 1.05 MB with 4 KB pages |
| Series per host | Plan for about 360 KB per series for the three tiers (derived: 62.4 MB / 175, 139.2 MB / 395), so size grows with containers: a container with its `veth` interface is 11 series, about 4 MB. | derived |
| **Disk cap default** | **256 MB for the metrics file**, changeable. That is 4.1 times the normal host and 1.8 times the 20-container host; a host with more than about 700 series reaches it (derived: 256 MB / 357 KB per series). When reached, drop the oldest rows of the 1 min tier first (the largest per day), never the 48 h tier; to be implemented and tested with the real agent. | derived from the measured sizes; the cap behaviour is not measured |
| Roll-up columns | Keep min, max, avg. Max and avg alone would save 15 % to 26 % (118.1 against 139.2 MB at 395 series and 16 KB; 50.7 against 68.2 MB at 175 series and 8 KB). | measured |
| Runtime | No effect on memory at this scale (identical RSS in a 10 min comparison); choose by the socket design, not by this spike. | measured, without sockets |
| Memory budget | **Stays at the starting value (under 40 MB).** Measured over 1.08 h on a prototype without socket, rules or hub: collector 2.5 MB RSS (max 2.7), `journalctl` child 11 MB, unit cgroup 3.5 MB. That is a floor for the collector part only; the budget is confirmed or changed when the real agent runs for a day. | measured for 1.08 h, prototype only |
| CPU budget | **Stays at the starting value (under 1 % of one core on average).** Measured over 1.08 h: 0.012 % for the collector, 0.015 % for the unit including the child. The real agent adds log parsing, rules and sockets; keep 1 % until measured. | measured for 1.08 h, prototype only |

**Measured here:** store sizes per tier, schema and page-size comparison, roll-up column cost, runtime comparison (`simulate`, 180 simulated days per case, on a PC), and memory, CPU and tick time of the prototype for 1.08 h on the 1 vCPU host. **Still starting values until the real agent is measured for a day:** the memory budget (40 MB), the CPU budget (1 %), and the default cap of 256 MB (derived from sizes, behaviour not tested).

Not decided here: the exact cap algorithm, the write batching (one commit per tick or per minute), the series garbage collection and name normalisation (Finding 1), and chunking a roll-up row into several rows of at most 64 series, which should make the result less sensitive to page size (not tried).

## Not checked here

- `aarch64`: the aarch64 binary can be built (MON-SPIKE-01) but was not run; Raspberry Pi class hosts with an SD card are where the write volume of Finding 4 matters most.
- A busy host: this host is nearly idle (load 0.0 to 0.7, two small containers). CPU and memory of the collector do not depend on load, but the sizes of real counters do; the synthetic data are random, so the real 1 min and 15 min tiers may be larger or smaller than simulated. The one-hour live reading gives about 16 KB per series and day for the 15 s tier against 18.8 to 19.4 KB simulated, a rough check only.
- Log-heavy hosts: the journal child's CPU and the counters' cardinality at thousands of lines per second. Only the quiet host was measured. Access logs, file following, rotation, the bounded buffer around errors.
- The hub roles (uptime checks, error intake) and their storage, the Unix socket server, protocol buffers, Docker access, systemd unit states, rule evaluation, event and alert tables, per-container network (no cgroup counters exist; the `veth` approach was only counted, not matched to containers).
- A host on cgroup v1, a host without `systemd-journal`, and a `journalctl` older than the one in Ubuntu 24.04 (`--cursor-file` exists since systemd 242, not checked on older ones).
- The disk cap in operation (pruning when the file is full) and `auto_vacuum`: the file does not shrink after pruning, it stays at its high-water mark (measured: the file after steady state equals the used pages within 1 %).
- Reading cost on a slow disk (the read times are from a PC, cold, WSL).
- Power loss with `synchronous=NORMAL` (the last ticks can be lost; corruption is not expected in WAL mode, not tested).
