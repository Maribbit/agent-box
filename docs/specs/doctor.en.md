# Environment Diagnostics Specification (`DOC`)

[简体中文](./doctor.zh.md) | [English](./doctor.en.md) · Back to: [Spec Index](./README.en.md) | [README](../../README.md)

---

## 1. Scope & Responsibilities

The `DOC` module implements `agent-box doctor`: on Linux / WSL2 it inspects unified cgroup v2, systemd user delegation, delegated controllers, PSI, and Swap; on Native Windows it inspects OS version (nested Job support), Job Object API readiness, host memory, console VT capability, and runtime directory writability, emitting structured results with actionable remediation snippets.

This module is **read-only** and never modifies host system files automatically.

## 2. Normative Rules & Behavior

### 2.1 Check Items & Status Evaluation

Each check yields one of `Pass`, `Warn`, or `Fail`:

#### Linux / WSL2 Checks

| Check ID | Target | `Pass` Condition | `Warn` Condition | `Fail` Condition |
| :--- | :--- | :--- | :--- | :--- |
| `cgroup_v2` | `/sys/fs/cgroup` mount type | Mounted as unified `cgroup2` | — | Not mounted or non-`cgroup2` (legacy v1/hybrid) |
| `systemd_user` | PID 1 & user service delegation | PID 1 is `systemd`, `user@$UID.service` is `active` and `Delegate=yes` | `user@$UID.service` is `active` but `Delegate` property is unreadable | PID 1 is not `systemd`, `user@$UID.service` is not `active`, or `Delegate=no` |
| `controllers` | Delegated subtree controllers | `cgroup.subtree_control` contains `memory`, `pids`, and `cpu` | Contains `memory` and `pids`, missing only `cpu` (`CPUQuota` unavailable) | Missing `memory` or `pids` |
| `psi_and_swap` | PSI & memory/Swap visibility | `/proc/pressure/memory` is readable | PSI unavailable (falls back to `anon`-ratio warnings) | — |
| `systemd_version` | `systemd` capability probe | Version ≥ 256 (`--expand-environment=no` supported) | Version < 256 or unparseable (flag omitted automatically) | — |

#### Native Windows Checks

| Check ID | Target | `Pass` Condition | `Warn` Condition | `Fail` Condition |
| :--- | :--- | :--- | :--- | :--- |
| `windows_version` | Windows NT version & nested Jobs | NT version ≥ 6.2 (Windows 8 / 10 / 11 with nested Job Object support) | Version could not be queried | NT version < 6.2 (nested Job Objects unsupported) |
| `job_object_api` | Job Object creation & limit query | Successfully creates a transient Job Object and sets/queries limits | — | Creation or limit setup fails (includes Win32 error detail) |
| `host_memory` | Host physical RAM & commit visibility | Reads total and available memory via `GlobalMemoryStatusEx` | Host memory query unavailable | — |
| `console_vt` | Console VT / interactive terminal support | Output is redirected or supports VT processing | Interactive console lacks VT (suggests Windows Terminal) | — |
| `runtime_dir` | Runtime metadata directory writability | `%LOCALAPPDATA%\agent-box\run` (or fallback) exists and is writable | — | Cannot create or write runtime metadata directory |

### 2.2 Remediation & Overall Verdict

1. Any `Fail` item must include an exact remediation snippet (such as `.wslconfig` kernel parameters, `/etc/wsl.conf` `systemd=true`, or `/etc/systemd/system/user@.service.d/delegate.conf`).
2. `overall_ok` is `true` if and only if zero checks are `Fail` (`Warn` items do not fail overall readiness).
3. When `overall_ok == false`, `agent-box doctor` exits with code `1`.

## 3. Edge Cases & Error Handling

* Failures reading `/proc/1/comm`, `/sys/fs/cgroup/...`, or running `systemctl` are captured in that check's diagnostic message and remediation text so remaining checks still run to completion.

## 4. Test Case Registry (`T-DOC-*`)

| Test ID | Scenario | Preconditions / Input | Expected Outcome / Assertions | Test Function Prefix |
| :--- | :--- | :--- | :--- | :--- |
| `T-DOC-001` | Healthy WSL2/Debian 257 host passes all checks | Injected `cgroup2`, `systemd`, `Delegate=yes`, `memory pids cpu`, readable PSI, `systemd 257` | All 5 checks are `Pass`; `overall_ok == true` | `t_doc_001_` |
| `T-DOC-002` | Missing `memory` delegation triggers Fail & remediation | `subtree_control` has `pids` only, `Delegate=no` | `systemd_user` and `controllers` are `Fail`; remediation mentions `Delegate=yes`; `overall_ok == false` | `t_doc_002_` |
| `T-DOC-003` | Missing `cpu` controller & older systemd only Warn | `subtree_control` has `memory pids` (no `cpu`), `systemd 252`, no PSI | Affected checks are `Warn` with zero `Fail`; `overall_ok == true` | `t_doc_003_` |
| `T-DOC-004` | Non-cgroup2 or non-systemd PID 1 fails clearly | `/proc/mounts` shows cgroup v1 and PID 1 is `init` | `cgroup_v2` and `systemd_user` are `Fail` with `.wslconfig`/`wsl.conf` remediation hints | `t_doc_004_` |
| `T-DOC-005` | Healthy Windows host passes all checks | Injected Windows 11 version, Job Object OK, host memory OK, VT OK, writable runtime dir | All 5 checks are `Pass`; `overall_ok == true` | `t_doc_005_` |
| `T-DOC-006` | Windows Job API failure & non-VT console warning | Case A: Job API error and NT < 6.2; Case B: only `console_vt` disabled | Case A: `job_object_api` and `windows_version` are `Fail` with remediations and `overall_ok == false`; Case B: `Warn` only, `overall_ok == true` | `t_doc_006_` |
