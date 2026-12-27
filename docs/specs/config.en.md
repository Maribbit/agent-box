# Config & Session Naming Specification (`CFG`)

[简体中文](./config.zh.md) | [English](./config.en.md) · Back to: [Spec Index](./README.en.md) | [README](../../README.md)

---

## 1. Scope & Responsibilities

The `CFG` module loads and validates cross-platform configuration files, parses byte-size and quota strings, converts CPU quotas to Windows Job Object rates, parses `nested_policy`, merges CLI flag overrides, and validates or generates unique session IDs along with their platform unit names (Linux `systemd` scope or Windows Named Job Object).

This module **does not** spawn processes or read cgroup filesystems (handled by `RUN` and `COL`, respectively).

## 2. Normative Rules & Behavior

### 2.1 Configuration Path & Built-in Defaults

1. Configuration file resolution order:
   * **Linux / Unix**: If `XDG_CONFIG_HOME` is set and non-empty, load `$XDG_CONFIG_HOME/agent-box/config.toml`; otherwise load `$HOME/.config/agent-box/config.toml`.
   * **Windows**: If `APPDATA` is set and non-empty, load `%APPDATA%\agent-box\config.toml`; otherwise fall back to `%USERPROFILE%\.config\agent-box\config.toml`.
2. If the file does not exist, silently fall back to built-in defaults:
   * `memory_max`: `4G` (`4 * 1024^3` bytes)
   * `memory_swap_max`: `0` (`0` bytes)
   * `memory_high`: `None` (kernel reclaim throttling disabled by default)
   * `oom_policy`: `continue`
   * `tasks_max`: `256`
   * `cpu_quota`: `None` (no CPU quota by default)
   * `warn_ratio`: `0.75`
   * `nested_policy`: `passthrough` (default passthrough; optional `deny`)
3. Settings live under the `[defaults]` TOML table; every field is optional.

### 2.2 Unit & Value Parsing

1. Memory size strings accept plain integers (bytes) or case-insensitive IEC/common suffixes (leading/trailing whitespace trimmed):
   * `B`: × `1`
   * `K` / `Ki` / `KB` / `KiB`: × `1024`
   * `M` / `Mi` / `MB` / `MiB`: × `1024^2`
   * `G` / `Gi` / `GB` / `GiB`: × `1024^3`
   * `T` / `Ti` / `TB` / `TiB`: × `1024^4`
   * Zero (`0`) is permitted only for `memory_swap_max`; `memory_max` and `memory_high` must be strictly greater than `0`.
2. `oom_policy` accepts `"continue"` or `"kill"` (case-insensitive).
3. `cpu_quota` must match `<positive_integer>%` (e.g., `"200%"`, `"50%"`) with value `> 0`. On Windows it converts to `JOBOBJECT_CPU_RATE_CONTROL_INFORMATION.CpuRate` (basis points of total logical CPU capacity): `round(quota_pct * 100 / max(logical_cpus, 1))`, clamped to `[1, 10000]`.
4. `tasks_max` must be an integer `> 0`.
5. `warn_ratio` must be a finite float within `(0.0, 1.0]`.
6. `nested_policy` accepts `"passthrough"` or `"deny"` (case-insensitive).

### 2.3 Precedence Rules

Effective policy follows **`CLI explicit flag > config.toml > built-in defaults`** per field. If `memory_high` is set and `memory_high > memory_max`, validation returns an error.

### 2.4 Session Naming & Unit Mapping

1. When `--name <id>` is explicitly provided:
   * Characters are restricted to `[A-Za-z0-9._-]`, length `1..=64`, and must not contain `/` or `..`.
   * If `<id>` already exists in runtime metadata or active scopes, reject with an error.
2. When `--name` is omitted, auto-generate `<prefix>-<4hex>`:
   * `<prefix>` is derived from the CWD basename by replacing characters outside `[A-Za-z0-9_-]` with `-`, collapsing repeated `-`, trimming leading/trailing `-`, and truncating to at most 24 chars; fallback to `session` if empty (e.g., `/`).
   * Suffix is 4 lowercase hex digits regenerated if colliding with an existing session.
3. Platform unit mapping: `agent-box-<id>.scope` on Linux/WSL2, and Named Job Object `Local\agent-box-<id>` on Windows.

## 3. Edge Cases & Error Handling

* If `config.toml` exists with malformed TOML syntax, invalid units/enums, or out-of-range ratios, return a descriptive error naming the offending field rather than silently ignoring it.
* Invalid `--name` inputs (whitespace, slashes, empty string, > 64 chars) fail immediately during validation.

## 4. Test Case Registry (`T-CFG-*`)

| Test ID | Scenario | Preconditions / Input | Expected Outcome / Assertions | Test Function Prefix |
| :--- | :--- | :--- | :--- | :--- |
| `T-CFG-001` | Missing config file falls back to defaults | Non-existent `config.toml` path | Returns default policy: `memory_max=4G`, `memory_swap_max=0`, `memory_high=None`, `oom_policy=Continue`, `tasks_max=256`, `warn_ratio=0.75` | `t_cfg_001_` |
| `T-CFG-002` | Byte-size string parsing and rejection | Valid `"0"`, `"512m"`, `"2G"`, `"1TiB"` and invalid `"-1G"`, `""`, `"10X"` | Valid strings return exact byte counts; invalid strings return `Err` | `t_cfg_002_` |
| `T-CFG-003` | TOML load with CLI override precedence | TOML sets `memory_max="2G"`, `tasks_max=128`; CLI passes `--mem 6G` | Effective policy has `memory_max=6G` and `tasks_max=128` | `t_cfg_003_` |
| `T-CFG-004` | Invalid policy rejection (`high > max` / bad `warn_ratio`) | `memory_high="5G"` with `memory_max="4G"`, or `warn_ratio=1.5` | Validation returns `Err` | `t_cfg_004_` |
| `T-CFG-005` | Explicit validation & auto session naming | Valid/invalid `--name`; CWD `"/tmp/my app.v1"` and `"/"` auto-naming | Invalid `--name` rejected; auto IDs match `my-app-v1-[0-9a-f]{4}` and `session-[0-9a-f]{4}` with platform-mapped unit name | `t_cfg_005_` |
| `T-CFG-006` | `nested_policy` parsing, CLI override & platform unit names | Test `"passthrough"`/`"deny"`/invalid, TOML vs `--nested` override, and Linux/Windows unit helpers | Invalid value rejected; CLI override wins; `linux_scope_unit_for_id`, `windows_job_name_for_id`, and `id_from_unit_name` round-trip cleanly | `t_cfg_006_` |
| `T-CFG-007` | Windows CPU quota percentage-to-`CpuRate` conversion & clamping | Test `200%` (8 cores), `1%` (64 cores), `1600%` (4 cores), and invalid quota | Produces `2500`, `1` (clamped low), `10000` (clamped high); invalid input returns `Err` | `t_cfg_007_` |
