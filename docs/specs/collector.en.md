# Collector & Health Status Specification (`COL`)

[简体中文](./collector.zh.md) | [English](./collector.en.md) · Back to: [Spec Index](./README.en.md) | [README](../../README.md)

---

## 1. Scope & Responsibilities

The `COL` module reads kernel state without spawning process-inspection subprocesses (Linux `cgroups v2` + `/proc` + `/proc/net/tcp{,6}`, or Windows Named Job Objects + Win32 APIs), assembling active session snapshots (memory breakdown, PSI pressure, process tree with orphan detection, listening ports, and health classification), supplementing workspace Git dirty counts via deduplicated timeout-guarded `git status --porcelain`, and garbage-collecting stale metadata.

## 2. Normative Rules & Behavior

### 2.1 Active Session Discovery & Metadata GC

1. Scan `agent-box-*.scope` directories under the user slice (default `/sys/fs/cgroup/user.slice/user-$UID.slice/user@$UID.service/app.slice/`).
2. Inspect every `*.json` file in the runtime directory:
   * If its matching `<unit>` directory does not exist in cgroupfs AND `/proc/<root_pid>` no longer exists, delete the stale metadata file automatically (GC).
   * If `<unit>` has not appeared in cgroupfs yet while `/proc/<root_pid>` is still alive (startup race while `systemd-run` registers the transient scope), preserve the metadata file.
3. If an active `agent-box-<id>.scope` lacks a metadata file (race or manually created scope), still collect its cgroup and process metrics gracefully (`id` derived from unit name, `root_pid = None`, `warn_ratio = 0.75`).

### 2.2 Memory Breakdown, PSI & Health Status

1. Read from the scope cgroup directory:
   * `memory.current`, `memory.max` (`"max"` mapped to `null`), `memory.high` (`"max"` or absent mapped to `null`), `memory.swap.current`, `memory.swap.max` (`"max"` mapped to `null`).
   * `memory.stat`: extract `anon` and `file` byte counts.
   * `memory.pressure`: extract `some avg10=<v>` and `full avg10=<v>`.
   * `memory.events`: extract `oom_kill` count.
   * `pids.current` and `pids.max` (`"max"` mapped to `null`).
2. Health `status` follows strict priority order:
   * `critical`: `oom_kills > 0`, OR (`max_bytes` is `Some(m)` with `m > 0` and `anon_bytes / m >= 0.90`), OR `psi_full_avg10 >= 5.0`.
   * `warning`: (`max_bytes` is `Some(m)` with `m > 0` and `anon_bytes / m >= warn_ratio`), OR `psi_some_avg10 >= 10.0`.
   * `normal`: otherwise.

### 2.3 Process Tree Parsing & Orphan Detection

1. Read active PIDs from `cgroup.procs` into set $S$.
2. For each `pid ∈ S`:
   * `/proc/<pid>/stat`: locate the **last `)`** character to skip `comm` safely (handling spaces and nested parentheses like `(node (vite))`), then parse `ppid`.
   * `/proc/<pid>/status`: parse `VmRSS` (convert kB to bytes).
   * `/proc/<pid>/cmdline`: replace `\0` with spaces and trim trailing whitespace; fall back to `comm` from `stat` if empty.
3. Liveness & orphan rules:
   * `root_alive`: `true` iff `root_pid` is `Some(r)` and `r ∈ S`.
   * `is_orphan`: `true` iff `!S.contains(&ppid)` and `Some(pid) != root_pid` (accurately flagging detached processes reparented to `user@$UID.service` with `PPID != 1`).

### 2.4 Listening Port Mapping

1. Read `<proc_root>/net/tcp` and `<proc_root>/net/tcp6`, filtering rows with state `0A` (`TCP_LISTEN`), decoding local IP, port, and `inode` (IPv4/IPv6 hex decoded in Linux host 32-bit word order; port decoded as big-endian hex).
2. Inspect `<proc_root>/<pid>/fd/*` symlinks for active PIDs, matching `socket:[<inode>]` targets to bind `(port, proto, addr, pid)`, sorted by `(port, proto, pid)` and deduplicated.
3. Support collection options to skip or rate-limit FD scans independently (keeping high-frequency TUI ticks fast).

### 2.5 Workspace Git Blast Radius (Deduplicated & Timeout-Guarded)

1. Deduplicate non-empty session `cwd` values and execute `git -C <cwd> status --porcelain` with a timeout guard (default 2s).
2. Count non-empty output lines as `Some(count)` for Git repositories; gracefully degrade to `None` for non-Git directories, missing paths, or timeouts without failing snapshot collection.
3. Accept externally cached asynchronous `cwd -> Option<u64>` maps so TUI rendering never blocks on Git I/O.

### 2.6 Native Windows Collection Rules

1. **Session Discovery & Metadata GC**: Scan `*.json` in the runtime directory and attempt `OpenJobObjectW(JOB_OBJECT_QUERY, ...)` on `Local\agent-box-<id>`. If opening fails AND `root_pid` is no longer alive, delete the stale JSON file automatically.
2. **Process List & Metrics**:
   * Query `JobObjectBasicProcessIdList` (growing buffer on `ERROR_MORE_DATA`) for active PIDs and `JobObjectExtendedLimitInformation` for `JobMemoryLimit` / `ActiveProcessLimit`.
   * Take one `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)` mapping `pid -> (ppid, exe_name)`; orphan detection reuses `!S.contains(&ppid) && Some(pid) != root_pid`.
   * Per PID, call `K32GetProcessMemoryInfo` (`PROCESS_MEMORY_COUNTERS_EX`): sum `PrivateUsage` as `anon_bytes` (`file_bytes = 0`), record `WorkingSetSize` as `rss_bytes`, and fetch command line via `NtQueryInformationProcess(ProcessCommandLineInformation)` (falling back to `exe_name`).
3. **Listening Port Mapping**: Call `GetExtendedTcpTable` (`AF_INET` / `AF_INET6`, `TCP_TABLE_OWNER_PID_LISTENER`), delegating row filtering, sorting, and deduplication to a pure cross-platform parser.

## 3. Edge Cases & Error Handling

* `NotFound` (`ENOENT`) or `ESRCH` races when reading `/proc/<pid>/*` for short-lived processes must be skipped silently without failing the snapshot.
* One malformed JSON file must not prevent collecting other healthy sessions.
* Sessions are ordered deterministically (`created_at` ascending, fallback `id` lexicographic); processes inside a session are sorted by `pid` ascending.

## 4. Test Case Registry (`T-COL-*`)

| Test ID | Scenario | Preconditions / Input | Expected Outcome / Assertions | Test Function Prefix |
| :--- | :--- | :--- | :--- | :--- |
| `T-COL-001` | Memory breakdown (`anon`/`file`), PSI & `warning` status | Synthetic cgroup files: `max=1000`, `anon=760`, `file=240`, `some avg10=0.5`, `oom_kill=0` | `anon_bytes=760`, `file_bytes=240`, `status=Warning` driven by `anon/max=0.76 >= 0.75` | `t_col_001_` |
| `T-COL-002` | Page-cache surge immunity & `critical` status | Case A: `max=1000, anon=300, file=650, oom_kill=0`; Case B: `oom_kill=1` or `full avg10=6.0` | Case A stays `Normal`; Case B evaluates to `Critical` | `t_col_002_` |
| `T-COL-003` | Subreaper orphan detection & parenthesized `comm` parsing | `cgroup.procs={100,101,102}`, `root_pid=100`, PID `102` has `ppid=195` (outside set) and `comm="node (vite)"` | PID `102` parses `ppid=195` with `is_orphan=true`; `100` and `101` have `is_orphan=false` | `t_col_003_` |
| `T-COL-004` | Stale metadata GC & metadata-less scope fallback | Runtime has `dead.json` for missing scope; cgroup has `agent-box-orphan-only.scope` with no JSON | `dead.json` is deleted; active scope without JSON is still returned with `root_pid=None` | `t_col_004_` |
| `T-COL-005` | Transient `/proc/<pid>` disappearance (`ENOENT`) tolerance | `cgroup.procs` lists a vanished PID lacking `/proc/<pid>` | Collection returns `Ok`, skips missing PID, and returns remaining processes intact | `t_col_005_` |
| `T-COL-006` | Startup race preserves metadata while `root_pid` is alive | Runtime has `starting.json` (`root_pid=400`), scope dir absent, `/proc/400` alive | `starting.json` is preserved and not deleted by GC | `t_col_006_` |
| `T-COL-007` | `/proc/net/tcp{,6}` LISTEN parsing & PID FD binding | Synthetic `tcp`/`tcp6` (both `0A` LISTEN and `01` ESTABLISHED) plus PID `fd` symlinks to `socket:[inode]` | Decodes IPv4 (`127.0.0.1`) & IPv6 (`::`/`::1`) LISTEN ports bound to PIDs and ignores non-LISTEN rows | `t_col_007_` |
| `T-COL-008` | Deduplicated Git dirty count & non-repo fallback | Clean temp Git repo, dirty repo with modified/untracked files, and non-Git directory | Returns `Some(0)` for clean repo, exact count for dirty repo, `None` for non-Git dir, deduplicating shared CWDs | `t_col_008_` |
| `T-COL-009` | Windows TCP/TCPv6 listener table parsing & PID filtering | Synthetic IPv4/IPv6 listener rows (matching, unrelated, and duplicate entries) | Retains only target PIDs sorted and deduplicated by `(port, proto, addr, pid)` | `t_col_009_` |
| `T-COL-010` | Live Windows Job Object collection & stale metadata GC | Live Named Job Object with metadata plus one stale JSON file on Windows | Collects active session memory/process details and garbage-collects stale JSON | `t_col_010_` |
