# agent-box

[![CI](https://github.com/Maribbit/agent-box/actions/workflows/ci.yml/badge.svg)](https://github.com/Maribbit/agent-box/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/agent-box.svg)](https://crates.io/crates/agent-box)
[![Release](https://img.shields.io/github/v/release/Maribbit/agent-box)](https://github.com/Maribbit/agent-box/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](./LICENSE)
[![Platform: Linux / WSL2 / Windows](https://img.shields.io/badge/platform-Linux%20%7C%20WSL2%20%7C%20Windows-informational)](#prerequisites)

**A lightweight session-level resource guardrail and task manager for foreground process trees & CLI Coding Agents on Linux, WSL2 & Windows.**  
> 面向 Linux / WSL2 / 原生 Windows 的轻量级前台进程树与 Coding Agent 会话级资源护栏与任务管理器（[中文设计文档](./docs/design.zh.md) · [中文规格索引](./docs/specs/README.zh.md) · [中文贡献指南](./docs/contributing.zh.md)）。

---

## Why `agent-box`?

Running multiple Coding Agents (`claude`, `codex`, `opencode`, `gemini`, or custom shell loops) side by side on WSL2 or a Linux workstation is great—until a single runaway test suite, bundler, or leaked dev server eats all your RAM, thrashes Swap, and freezes your entire VM (taking your editor with it).

**`agent-box`** wraps any CLI command in a kernel-enforced boundary — `systemd --user` transient scope (`cgroups v2`) on Linux/WSL2 or Named Job Object (`Local\agent-box-<id>`) on Native Windows — with zero Docker overhead:

* 🛡️ **Stop the runaway child, keep your conversation** — Enforces memory, swap/commit, process/task count, optional CPU quota, and `OOMPolicy=continue` by default: when a child process blows past the ceiling, the kernel stops *that child* without swap-thrashing your host or wiping out your main Agent chat.
* 🔍 **Kernel truth, no page-cache false alarms** — Reads `cgroups v2` (`anon` working set vs. reclaimable `file` cache + Linux PSI `memory.pressure`) and `/proc` on Linux, or Named Job Objects / `PrivateUsage` / `GetExtendedTcpTable` directly on Windows.
* 🧹 **Unified exit cleanup & full observability** — Track process trees (including detached orphans) and listening TCP/TCPv6 ports with zero external subprocesses. Sweep only child/orphan processes (`--children-only`) while running, and automatically tear down any lingering descendants when the root process exits on both Linux and Windows.
* 🔒 **Nesting & recursion guard** — Combines env vars with kernel-level detection (`/proc/self/cgroup` on Linux, `IsProcessInJob` on Windows). Defaults to `--nested passthrough` so calling `agent-box run` inside an existing session neither spawns escaping sibling scopes nor creates duplicate sessions.
* 🧩 **Process-agnostic & composable** — Zero coupling to any specific Agent or security sandbox. Works with CLI Agents, builds, test suites, dev servers, or entire shells, and exports a versioned JSON contract (`status --json`).

---

## Quick Start

### 1. Install

**Prebuilt static binary (Linux / WSL2 — `x86_64` & `aarch64`, zero runtime dependencies):**

```bash
curl -fsSL https://github.com/Maribbit/agent-box/releases/latest/download/install.sh | sh
```

**Prebuilt binary (Native Windows — `x86_64`, zero runtime dependencies):**

```powershell
irm https://github.com/Maribbit/agent-box/releases/latest/download/install.ps1 | iex
```

**Or via Cargo / `cargo-binstall` (Linux, WSL2, or Windows with Rust installed):**

```bash
# Fast prebuilt binary via cargo-binstall
cargo binstall agent-box

# Or compile from crates.io
cargo install agent-box
```

### 2. Check your host environment

```bash
agent-box doctor
```

`doctor` verifies unified `cgroup2`, `systemd` PID 1, `user@$UID.service` delegation, controllers (`cpu`, `memory`, `pids`), PSI, and host Swap—and prints exact fix commands if anything is missing.

### 3. Run any Coding Agent inside a guardrail

```bash
# Uses defaults (MemoryMax=4G, MemorySwapMax=0, TasksMax=256, OOMPolicy=continue)
agent-box run -- claude

# Or customize per session
agent-box run --name api-refactor --mem 2G --swap 0 --cpu 200% -- codex
```

### 4. Monitor & clean up

```bash
# Interactive dual-pane TUI task manager
agent-box top

# Snapshot table or Schema v3 JSON (for scripts / editor integrations)
agent-box status
agent-box status --json

# Sweep stray test runners / orphan dev servers while keeping the main Agent alive
agent-box kill api-refactor --children-only

# Atomic full-session teardown (eliminates double-fork / nohup orphans too)
agent-box kill api-refactor
```

Example `agent-box status` output:

```text
SESSION                STATUS    MEM (ANON / MAX)     PROCS    PORTS            CWD
api-refactor           normal    312.4M / 2.00G       3 (1o)   :3000,:5173      /home/dev/backend
```

---

## Interactive TUI (`agent-box top`)

`agent-box top` opens a dual-pane dashboard with a **Session Overview** on top (status badge, dual-color `anon` + `file` memory bar, PSI `some/full`, orphan count, listening ports) and a **Hierarchical Process Tree** below (`[root]` and `[orphan]` badges, per-PID RSS, bound ports, command line).

| Key | Action |
| :--- | :--- |
| `Tab` | Switch focus between Sessions pane and Process Tree pane |
| `↑` / `↓` | Move selection |
| `k` | Send `SIGTERM` to selected PID (press `k` again on the same PID to escalate to `SIGKILL`) |
| `c` | Sweep children & orphans of selected session (`--children-only`, keeps main Agent alive) |
| `K` | Tear down entire session (asks for `y` / `Enter` confirmation first) |
| `q` / `Ctrl+C` | Quit and restore terminal cleanly |

---

## Zero-Friction Daily Setup

Put your preferred defaults in `~/.config/agent-box/config.toml` (Linux/WSL2) or `%APPDATA%\agent-box\config.toml` (Windows):

```toml
[defaults]
memory_max = "4G"
memory_swap_max = "0"
# memory_high = "3G"       # Optional; unset by default to avoid swapless kernel reclaim stalls
oom_policy = "continue"    # "continue" | "kill"
tasks_max = 256
# cpu_quota = "200%"       # Optional
warn_ratio = 0.75          # anon / memory_max warning ratio
nested_policy = "passthrough" # "passthrough" | "deny"
```

Then add shell aliases to `~/.bashrc` or `~/.zshrc` (or functions in your PowerShell `$PROFILE`) so every session is protected automatically (session names auto-generate from your current folder, e.g. `backend-a3f1`):

```bash
alias claude='agent-box run -- claude'
alias codex='agent-box run -- codex'
```

---

## Prerequisites

* **Linux / WSL2**: Native Linux (`x86_64` / `aarch64`) or Windows **WSL2** with `systemd=true`, unified `cgroup2`, and user cgroup delegation (`Delegate=yes`).
* **Native Windows**: Windows 8 / 10 / 11 (`x86_64`) with nested Job Object support. No administrator privileges required.
* Run `agent-box doctor` on any platform to verify prerequisites in one second.

---

## Update & Uninstall

### Update

* **Standalone binary (Linux / WSL2 / Windows)**:
  ```bash
  # Zero-dependency updater (delegates to install.sh / install.ps1)
  agent-box update

  # Pin a version or force reinstall
  agent-box update --version 0.2.0 --force
  ```
  You can also re-run the official installer directly (`install.sh` / `install.ps1`).
* **Cargo / `cargo-binstall`**:
  ```bash
  cargo binstall agent-box
  # or
  cargo install agent-box --force
  ```

### Uninstall

* **Standalone binary (Linux / WSL2)**:
  ```bash
  curl -fsSL https://github.com/Maribbit/agent-box/releases/latest/download/uninstall.sh | sh
  # To also remove ~/.config/agent-box/config.toml:
  AGENT_BOX_PURGE=1 curl -fsSL https://github.com/Maribbit/agent-box/releases/latest/download/uninstall.sh | sh
  ```
* **Standalone binary (Native Windows PowerShell)**:
  ```powershell
  irm https://github.com/Maribbit/agent-box/releases/latest/download/uninstall.ps1 | iex
  # To also remove %APPDATA%\agent-box\config.toml:
  $env:AGENT_BOX_PURGE = "1"; irm https://github.com/Maribbit/agent-box/releases/latest/download/uninstall.ps1 | iex
  ```
  *(Both uninstallers check for active sessions first, keep your `config.toml` by default, and on Windows cleanly remove the binary directory from your User `PATH`. Pass `--force` / `$env:AGENT_BOX_FORCE="1"` to override active-session checks.)*
* **Cargo**:
  ```bash
  cargo uninstall agent-box
  ```

---

## Documentation / 文档导航

All engineering docs and module specifications are maintained bilingually (English & 简体中文) with 1-to-1 spec-to-test traceability:

| Document / 文档 | English | 简体中文 |
| :--- | :--- | :--- |
| **System Architecture & Design** / 系统架构与总体设计 | [docs/design.en.md](./docs/design.en.md) | [docs/design.zh.md](./docs/design.zh.md) |
| **Module Specs & Test Registry** / 模块规格与测试索引 | [docs/specs/README.en.md](./docs/specs/README.en.md) | [docs/specs/README.zh.md](./docs/specs/README.zh.md) |
| **Contributing & Dev Standards** / 贡献指南与工程规范 | [docs/contributing.en.md](./docs/contributing.en.md) | [docs/contributing.zh.md](./docs/contributing.zh.md) |
| **Release Notes / Changelog** / 版本发布说明 | [CHANGELOG.md](./CHANGELOG.md) | [CHANGELOG.md](./CHANGELOG.md) |

---

## License

Released under the [MIT License](./LICENSE).
