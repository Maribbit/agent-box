# CLI & JSON Contract Specification (`CLI`)

[简体中文](./cli.zh.md) | [English](./cli.en.md) · Back to: [Spec Index](./README.en.md) | [README](../../README.md)

---

## 1. Scope & Responsibilities

The `CLI` module defines `agent-box` command-line subcommands and flag parsing, human-readable summary rendering, and the `status --json` Schema v2 serialization contract.

## 2. Normative Rules & Behavior

### 2.1 Subcommands

* `agent-box doctor [--json]`
* `agent-box run [--name <id>] [--mem <size>] [--swap <size>] [--high <size>] [--tasks <n>] [--cpu <quota>] [--oom-policy <continue|kill>] [--nested <passthrough|deny>] -- <cmd...>`
* `agent-box status [--json]`
* `agent-box kill <name> [--children-only] [--force]`
* `agent-box top [--interval-ms <ms>]`
* `agent-box update [--version <ver>] [--force]`

### 2.2 `status --json` Schema v2 Contract

1. Top-level fields: `schema_version` (fixed `2`), `timestamp` (RFC 3339), `sessions` (array, `[]` when empty).
2. Per-session fields:
   * `id`, `unit`, `cwd`, `cmd`, `root_pid`, `root_alive`, `created_at`, `status` (`"normal"` | `"warning"` | `"critical"`)
   * `memory`: `current_bytes`, `anon_bytes`, `file_bytes`, `high_bytes`, `max_bytes`, `swap_current_bytes`, `swap_max_bytes`, `psi_some_avg10`, `psi_full_avg10`, `oom_kills`
   * `tasks`: `current`, `max`
   * `ports`: array items with `port`, `proto`, `addr`, `pid`
   * `workspace_dirty_files`: Git workspace dirty file count or `null`
   * `processes`: array items with `pid`, `ppid`, `cmd`, `rss_bytes`, `is_orphan`

### 2.3 Exit Code Conventions

* `doctor`: returns `0` when all checks Pass or Warn; returns `1` if any check is Fail.
* `run`: propagates the wrapped command's exit code (`128 + sig` on signal termination); pre-launch validation errors exit non-zero.
* `status` / `kill`: returns `0` on success, non-zero on validation or execution failure.

## 3. Edge Cases & Error Handling

* Invoking `run` without a wrapped command after `--` fails during CLI argument parsing.
* With zero active sessions, `status` prints a clear empty-state message in table mode and valid JSON (`"sessions": []`) in `--json` mode.

## 4. Test Case Registry (`T-CLI-*`)

| Test ID | Scenario | Preconditions / Input | Expected Outcome / Assertions | Test Function Prefix |
| :--- | :--- | :--- | :--- | :--- |
| `T-CLI-001` | Subcommand flag parsing & trailing arg passthrough | Parse `doctor`, `run --mem 2G -- claude --flag -v`, `status --json`, `kill api --children-only --force` | Flags parse accurately and wrapped `--flag -v` pass through untouched | `t_cli_001_` |
| `T-CLI-002` | `status --json` Schema v2 serialization contract | Serialize populated snapshot with memory/PSI/orphan data | JSON contains `schema_version: 2` and all canonical fields (`ports: []`, `workspace_dirty_files: null`) | `t_cli_002_` |
| `T-CLI-003` | Empty session list JSON & table rendering | Snapshot with `sessions: []` | JSON parses with empty `sessions` array; human output renders clear empty-state notice | `t_cli_003_` |
| `T-CLI-004` | `top` flag parsing & `status` table ports/Git columns | Parse `top` and `top --interval-ms 1000`; render snapshot with ports & dirty count | Interval parses accurately; rendered table displays listening ports and dirty count | `t_cli_004_` |
| `T-CLI-005` | `run --nested` flag parsing | Parse `run --nested passthrough -- cmd`, `run --nested deny -- cmd`, and omitted `--nested` | Maps cleanly to `Some("passthrough")`, `Some("deny")`, and `None` | `t_cli_005_` |
| `T-CLI-006` | `update` subcommand flag parsing | Parse `update` and `update --version 0.2.0 --force` | Maps `version` and `force` flags accurately | `t_cli_006_` |
