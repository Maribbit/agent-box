# Tiered Controller Specification (`CTL`)

[简体中文](./controller.zh.md) | [English](./controller.en.md) · Back to: [Spec Index](./README.en.md) | [README](../../README.md)

---

## 1. Scope & Responsibilities

The `CTL` module executes cleanup operations against target sessions: full atomic scope teardown (`systemctl --user stop <unit>` plus metadata removal) and children-only sweep (`--children-only`, preserving `root_pid`).

## 2. Normative Rules & Behavior

### 2.1 Target Session Resolution

Given `<name>` (accepting either bare ID `backend-a3f1` or full unit `agent-box-backend-a3f1.scope`):
1. Normalize into canonical `(<id>, <unit>)`.
2. Verify the session exists in either cgroupfs or runtime metadata; if neither exists, return a clear session-not-found error.

### 2.2 Full Session Teardown (Default)

1. Invoke `systemctl --user stop <unit>` so the kernel terminates every process in the cgroup (including `nohup`/`setsid` orphans).
2. Upon success, remove the corresponding `<id>.json` metadata file (ignoring `ENOENT`).

### 2.3 Children-Only Sweep (`--children-only`)

1. Read active PIDs from the target scope's `cgroup.procs`.
2. Look up `root_pid` from metadata; if metadata is missing or `root_pid` is no longer present in `cgroup.procs`, return an explicit error instructing the user to run full teardown rather than risking misidentification.
3. Filter target PIDs where **`pid != root_pid`**:
   * If empty, succeed cleanly (0 signaled).
   * Otherwise send `SIGTERM` by default, or `SIGKILL` when `--force` is set.
4. Preserve the metadata file so the surviving main Agent session stays tracked.

### 2.4 Targeted Single-PID Kill (for TUI `k`)

1. Verify the target session scope exists, read its `cgroup.procs`, and assert that `pid` belongs to that scope (preventing accidental signaling of unrelated host processes).
2. Send `SIGTERM` by default or `SIGKILL` when `force = true`; treat `ESRCH` as already terminated.

## 3. Edge Cases & Error Handling

* `ESRCH` races (a child exited between scanning `cgroup.procs` and signaling) are treated as already terminated without failing.
* `EPERM` or command invocation failures surface explicit contextual errors.

## 4. Test Case Registry (`T-CTL-*`)

| Test ID | Scenario | Preconditions / Input | Expected Outcome / Assertions | Test Function Prefix |
| :--- | :--- | :--- | :--- | :--- |
| `T-CTL-001` | Session ID & unit normalization and not-found error | Inputs `"api-1234"`, `"agent-box-api-1234.scope"`, and non-existent `"missing"` | Both valid inputs resolve to `("api-1234", "agent-box-api-1234.scope")`; `"missing"` returns error | `t_ctl_001_` |
| `T-CTL-002` | `--children-only` PID filtering & signal selection | Active PIDs `[100, 101, 102]`, `root_pid=100`, tested with default and `--force` | Target PIDs equal `[101, 102]` (never `100`); default sends `SIGTERM`, `--force` sends `SIGKILL` | `t_ctl_002_` |
| `T-CTL-003` | Full teardown command invocation & metadata removal | Mock runner + temp `<id>.json` | Invokes `systemctl --user stop <unit>` and deletes `<id>.json` | `t_ctl_003_` |
| `T-CTL-004` | Single-PID membership guard & signal escalation | Session with PIDs `[100, 101]`; kill `101` (default/`force`) and outside PID `999` | `101` receives `SIGTERM`/`SIGKILL` accordingly; outside PID `999` is rejected with `Err` | `t_ctl_004_` |
