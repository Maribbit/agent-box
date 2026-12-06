# Launcher & Guardrails Specification (`RUN`)

[简体中文](./launcher.zh.md) | [English](./launcher.en.md) · Back to: [Spec Index](./README.en.md) | [README](../../README.md)

---

## 1. Scope & Responsibilities

The `RUN` module wraps arbitrary user commands inside an isolated transient `systemd --user` scope, applies kernel resource guardrails, protects interactive TTY `termios` state, and manages the transient session metadata lifecycle under `/run/user/$UID/agent-box/<id>.json`.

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

### 2.2 Interactive TTY & `termios` Guard

1. Before spawning, check whether stdin (fd `0`) is a TTY:
   * If yes, capture the current `termios` snapshot via `tcgetattr`.
   * Restore the snapshot via `tcsetattr(..., TCSAFLUSH, ...)` inside an RAII `Drop` guard (and signal handlers) upon normal exit, abnormal crash, or external kill.
2. If stdin is not a TTY (pipe, batch test, non-interactive runner), no-op safely without error.

### 2.3 Transient Metadata Lifecycle

1. Runtime directory resolution: `$XDG_RUNTIME_DIR/agent-box` if `XDG_RUNTIME_DIR` is non-empty, else `/run/user/$UID/agent-box`.
2. Immediately after `systemd-run` spawns, record `root_pid` (the spawned child PID) and write `<id>.json` atomically via temp-file + `rename`:
   * Fields: `id`, `unit`, `cwd`, `cmd`, `root_pid`, `created_at` (RFC 3339), `warn_ratio`.
3. After the wrapped child exits (regardless of exit status), remove `<id>.json` (ignoring `ENOENT`).

### 2.4 Exit Code Propagation

`agent-box run` must propagate the wrapped command's exit code verbatim; if terminated by a signal, return `128 + signal` per Unix convention (or `1` if unavailable).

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
