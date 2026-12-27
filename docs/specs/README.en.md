# Module Specifications Index & Authoring Template

[简体中文](./README.zh.md) | [English](./README.en.md) · Back to Entry: [README](../../README.md)

---

This directory holds the authoritative bilingual specifications (`<module>.zh.md` and `<module>.en.md`) for every `agent-box` functional module.

Per the standards in the [Contributing Guide](../contributing.en.md):
* **No Behavior Code Without Spec First**: Each module establishes its paired bilingual spec files here when implementation begins and evolves them in lockstep with code.
* **Unified Prose & Test IDs**: Every spec defines both normative behavioral rules and `T-<MOD>-<NNN>` test IDs mapped 1-to-1 to `fn t_<mod>_<nnn>_*` test functions in the codebase.

---

## 1. Module Codes & Spec Registry

| Module Code (`<MOD>`) | Module Name | Spec Files | Scope | Status |
| :--- | :--- | :--- | :--- | :--- |
| `CFG` | Config & Session Naming | [config.zh.md](./config.zh.md) / [config.en.md](./config.en.md) | Cross-platform `config.toml` parsing, byte-unit & Windows CPU rate conversion, `nested_policy`, CLI override precedence, default session IDs & unit mapping | Implemented (Cross-Platform) |
| `DOC` | Environment Diagnostics | [doctor.zh.md](./doctor.zh.md) / [doctor.en.md](./doctor.en.md) | Linux/WSL2 (`cgroup2`, systemd delegation, controllers, PSI, Swap) & Windows (Job Object, version, memory, VT, runtime dir) checks and remediations | Implemented (Cross-Platform) |
| `RUN` | Launcher & Guardrails | [launcher.zh.md](./launcher.zh.md) / [launcher.en.md](./launcher.en.md) | Linux `systemd-run` & Windows Job Object launch, nesting guard, TTY/Console guard, unified exit auto-cleanup, metadata lifecycle | Implemented (Cross-Platform) |
| `COL` | Collector & Health Status | [collector.zh.md](./collector.zh.md) / [collector.en.md](./collector.en.md) | Pure kernel-state Linux cgroup/`/proc` & Windows Job Object/Win32 collection, process tree & orphan detection, port mapping, metadata GC | Implemented (Cross-Platform) |
| `CTL` | Tiered Controller | [controller.zh.md](./controller.zh.md) / [controller.en.md](./controller.en.md) | Cross-platform target resolution, single-PID kill, children-only sweep (`--children-only`), full scope / Job teardown | Implemented (Cross-Platform) |
| `CLI` | CLI & JSON Contract | [cli.zh.md](./cli.zh.md) / [cli.en.md](./cli.en.md) | CLI flag parsing (including `--nested`, `update`), exit codes, `status --json` Schema v3 serialization contract | Implemented (Cross-Platform) |
| `TUI` | Interactive TUI | [tui.zh.md](./tui.zh.md) / [tui.en.md](./tui.en.md) | `top` view state machine, dual-color memory bar rendering, cross-platform keybindings & confirmation flows | Implemented (Cross-Platform) |
| `UPD` | Self-Update & Version Management | [updater.zh.md](./updater.zh.md) / [updater.en.md](./updater.en.md) | Install-source detection, zero-dependency `update` delegation, Windows `.exe.old` staging/rollback & cleanup | Implemented (Cross-Platform) |

> When introducing a new module, register a unique `<MOD>` code in the table above before creating its `.zh.md` and `.en.md` files.

---

## 2. Standard Module Spec Template

Every `docs/specs/<module>.en.md` (and matching `.zh.md`) follows this four-section layout:

```markdown
# <Module Name> Specification (`<MOD>`)

[简体中文](./<module>.zh.md) | [English](./<module>.en.md) · Back to: [Spec Index](./README.en.md) | [README](../../README.md)

---

## 1. Scope & Responsibilities

Define input boundaries, core responsibilities, and explicit non-goals of this module.

## 2. Normative Rules & Behavior

Describe happy-path logic, data structures, state transitions, and precedence rules across numbered subsections (`2.1`, `2.2`, ...).

## 3. Edge Cases & Error Handling

Specify deterministic handling and error outcomes for abnormal conditions (e.g., transient `ENOENT` races, missing permissions, invalid configuration values, external signals).

## 4. Test Case Registry (`T-<MOD>-*`)

| Test ID | Scenario | Preconditions / Input | Expected Outcome / Assertions | Test Function Prefix |
| :--- | :--- | :--- | :--- | :--- |
| `T-<MOD>-001` | <concise scenario summary> | <input or fixture state> | <exact assertable output or side effect> | `t_<mod>_001_` |
| `T-<MOD>-002` | <concise scenario summary> | <input or fixture state> | <exact assertable output or side effect> | `t_<mod>_002_` |
```
