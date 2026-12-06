# Environment Diagnostics Specification (`DOC`)

[简体中文](./doctor.zh.md) | [English](./doctor.en.md) · Back to: [Spec Index](./README.en.md) | [README](../../README.md)

---

## 1. Scope & Responsibilities

The `DOC` module implements `agent-box doctor`, inspecting Linux / WSL2 prerequisites—unified cgroup v2, systemd user delegation, delegated controllers, PSI, and Swap—and emitting structured results with actionable remediation snippets.

This module is **read-only** and never modifies host system files automatically.

## 2. Normative Rules & Behavior

### 2.1 Check Items & Status Evaluation

Each check yields one of `Pass`, `Warn`, or `Fail`:

| Check ID | Target | `Pass` Condition | `Warn` Condition | `Fail` Condition |
| :--- | :--- | :--- | :--- | :--- |
| `cgroup_v2` | `/sys/fs/cgroup` mount type | Mounted as unified `cgroup2` | — | Not mounted or non-`cgroup2` (legacy v1/hybrid) |
| `systemd_user` | PID 1 & user service delegation | PID 1 is `systemd`, `user@$UID.service` is `active` and `Delegate=yes` | `user@$UID.service` is `active` but `Delegate` property is unreadable | PID 1 is not `systemd`, `user@$UID.service` is not `active`, or `Delegate=no` |
| `controllers` | Delegated subtree controllers | `cgroup.subtree_control` contains `memory`, `pids`, and `cpu` | Contains `memory` and `pids`, missing only `cpu` (`CPUQuota` unavailable) | Missing `memory` or `pids` |
| `psi_and_swap` | PSI & memory/Swap visibility | `/proc/pressure/memory` is readable | PSI unavailable (falls back to `anon`-ratio warnings) | — |
| `systemd_version` | `systemd` capability probe | Version ≥ 256 (`--expand-environment=no` supported) | Version < 256 or unparseable (flag omitted automatically) | — |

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
