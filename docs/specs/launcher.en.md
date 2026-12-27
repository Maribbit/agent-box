# Launcher & Guardrails Specification (`RUN`)

[简体中文](./launcher.zh.md) | [English](./launcher.en.md) · Back to: [Spec Index](./README.en.md) | [README](../../README.md)

---

## 1. Scope & Responsibilities

The `RUN` module wraps arbitrary user commands inside an isolated session boundary (Linux transient `systemd --user` scope or Windows Named Job Object), applies kernel resource guardrails, enforces nesting/recursion protection, protects interactive TTY / Console state, performs unified exit auto-cleanup of lingering descendants, and manages the transient session metadata lifecycle.

## 2. Normative Rules & Behavior

### 2.1 `systemd-run` Argument Construction

The generated `systemd-run` argument vector must follow this exact structure:

1. Fixed base flags: `--user`, `--scope`, `--unit=agent-box-<id>.scope`, `--quiet`.
2. When `systemd >= 256` is detected, append `--expand-environment=no` so `$VAR` tokens in user arguments neither emit warnings nor get expanded prematurely; omit on older versions.
3. Resource guardrail properties (`-p`):
   * `-p MemoryMax=<bytes>`
   * `-p MemorySwapMax=<bytes>` (`0` by default)
   * If `memory_high` is set: `-p MemoryHigh=<bytes>` (otherwise **omit** `MemoryHigh`)
   * `-p TasksMax=<count>`
   * If `cpu_quota` is set: `-p CPUQuota=<percent>`
   * `-p OOMPolicy=<continue|kill>`
4. Literal `--` followed verbatim by the wrapped command and all its arguments.

### 2.2 Interactive TTY / Console Guard

1. **Linux / Unix**: Check whether stdin (fd `0`) is a TTY: capture `termios` via `tcgetattr` and restore via `tcsetattr(..., TCSAFLUSH, ...)` in an RAII `Drop` guard; no-op safely when stdin is not a TTY.
2. **Windows**: Snapshot and restore stdin/stdout console mode via `ConsoleModeGuard` (`GetConsoleMode` / `SetConsoleMode`, safe no-op when redirected); ignore `Ctrl+C` in the supervising launcher via `CtrlHandlerGuard` (`SetConsoleCtrlHandler`) during `child.wait()` so foreground children handle interrupts.

### 2.3 Transient Metadata Lifecycle

1. Runtime directory resolution: `$XDG_RUNTIME_DIR/agent-box` (or `/run/user/$UID/agent-box`) on Linux; `%LOCALAPPDATA%\agent-box\run` (fallback `%TEMP%\agent-box`) on Windows.
2. Immediately after spawning, record `root_pid` and write `<id>.json` atomically via temp-file + `rename` (with up to 3 short retries on transient Windows sharing-violation `PermissionDenied`):
   * Core fields: `id`, `unit`, `cwd`, `cmd`, `root_pid`, `created_at` (RFC 3339), `warn_ratio`.
   * Backward-compatible optional fields (used for Windows collection & IOCP OOM tracking): `memory_max_bytes`, `tasks_max`, `oom_kills` (default `0`).
3. After the wrapped child exits (regardless of exit status), remove `<id>.json` (ignoring `ENOENT`).

### 2.4 Exit Code Propagation

`agent-box run` must propagate the wrapped command's exit code verbatim; on Unix, if terminated by a signal, return `128 + signal` (or `1` if unavailable).

### 2.5 Nesting & Recursion Guard (`passthrough` / `deny`)

1. Child processes receive `AGENT_BOX_SESSION=<id>` and `AGENT_BOX_DEPTH=<depth>`.
2. Before creating a new boundary, perform dual-layer nesting detection (resilient to `env -u` stripping):
   * **Environment signal**: `AGENT_BOX_SESSION` and `AGENT_BOX_DEPTH`.
   * **Kernel signal**: On Linux, parse `/proc/self/cgroup` for `agent-box-*.scope`; on Windows, probe active `Local\agent-box-<id>` Job Objects via `IsProcessInJob`.
3. Decision when nested:
   * `passthrough` (default): emit a concise stderr notice, skip creating a sibling scope or duplicate Job, execute `<cmd>` directly inside the enclosing boundary, and forward its exit code.
   * `deny`: return `NestedSessionDenied` and refuse to launch.

### 2.6 Windows Job Object Launch & Unified Exit Auto-Cleanup

1. **Windows**: Create Named Job Object `Local\agent-box-<id>` with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_ACTIVE_PROCESS`, and optional `JOBOBJECT_CPU_RATE_CONTROL_HARD_CAP`. Associate an IOCP listener for memory-limit events (updating `oom_kills` and terminating the Job when `oom_policy = "kill"`). Spawn with `CREATE_SUSPENDED` → `AssignProcessToJobObject` → resume threads. Closing the Job handle on root exit atomically tears down all remaining descendants.
2. **Linux Unified Cleanup**: `ScopeCleanupGuard` inspects `cgroup.procs` after wait or on `Drop`; if orphan PIDs remain, it invokes `systemctl --user stop <unit>` automatically (no-op when already empty or absent).

## 3. Edge Cases & Error Handling

* Empty command arguments fail immediately with a usage error.
* Failures invoking `systemd-run` (missing binary, missing user bus / `XDG_RUNTIME_DIR`) report an actionable error suggesting `agent-box doctor`.
* Fast-exiting commands or pre-removed metadata files must never fail exit-code propagation during cleanup.

## 4. Test Case Registry (`T-RUN-*`)

| Test ID | Scenario | Preconditions / Input | Expected Outcome / Assertions | Test Function Prefix |
| :--- | :--- | :--- | :--- | :--- |
| `T-RUN-001` | Default `systemd-run` argument construction | `systemd 257`, default policy (no `MemoryHigh`/`CPUQuota`), cmd `["claude", "--help"]` | Includes `--expand-environment=no`, `MemoryMax`, `MemorySwapMax=0`, `OOMPolicy=continue`, `TasksMax=256`, omits `MemoryHigh`, ends with `-- claude --help` | `t_run_001_` |
| `T-RUN-002` | Legacy `systemd` compatibility & optional guardrails | `systemd 252`, explicit `memory_high=2G`, `cpu_quota=200%`, `oom_policy=kill` | Omits `--expand-environment=no`; includes `-p MemoryHigh=...`, `-p CPUQuota=200%`, `-p OOMPolicy=kill` | `t_run_002_` |
| `T-RUN-003` | Atomic metadata write, schema check & Drop cleanup | Temporary runtime dir, write metadata, trigger guard drop | `<id>.json` contains valid fields; file is removed automatically when guard drops | `t_run_003_` |
| `T-RUN-004` | Non-TTY `termios` guard is a safe no-op | Non-TTY descriptor / test mode | Guard creation and drop succeed with zero errors or panics | `t_run_004_` |
| `T-RUN-005` | Nesting detection & policy decision | Test env signals, Linux `/proc/self/cgroup` parsing, and `passthrough` / `deny` decisions | Accurately detects enclosing ID even without env vars; `passthrough` runs directly, `deny` returns error | `t_run_005_` |
| `T-RUN-006` | Unified exit cleanup guard on lingering vs empty scopes | Synthetic scopes with lingering PIDs vs empty/missing scope dropped under `ScopeCleanupGuard` | Calls `stop_unit` callback for lingering scope; skips empty or missing scope | `t_run_006_` |
| `T-RUN-007` | Live Windows Job Object guardrail, console guard & exit cleanup | Spawn parent inside Job Object creating a detached background grandchild, verify `ConsoleModeGuard` no-op and teardown on root exit | Grandchild terminates automatically once Job handle closes and metadata is cleaned up | `t_run_007_` |
