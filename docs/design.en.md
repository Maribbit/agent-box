# `agent-box` System Architecture & Design

[简体中文](./design.zh.md) | [English](./design.en.md) · Back to Entry: [README](../README.md)

---

## 1. Positioning, Ecosystem Fit & Design Principles

**Positioning**: A **session-level resource guardrail and task manager (CLI / TUI) for foreground process trees** on **Linux / WSL2 and Native Windows** (`agent-box`). Designed primarily for CLI Coding Agents, it works equally well for any foreground process tree such as builds, test suites, dev servers, or entire terminal workspaces.

It solves two core operational problems:

1. **OOM Isolation & Host Protection (Resource Guardrails)**: Wraps every session in kernel-enforced memory, swap/commit, process/task-count, and CPU guardrails across memory-constrained WSL2, Linux, and Windows workstations, preventing a single runaway build, test runner, or memory leak from freezing the host or crashing IDE remote servers.
2. **Blast-Radius Visibility & Tiered Cleanup (Session Operations)**: Reveals in real time which child/orphan processes a session has spawned, which ports it is listening on, and how many workspace files are dirty in Git—supporting targeted single-process kill, children-only cleanup (preserving the main Agent chat), and **unified automatic full-tree teardown when the root process exits**.

### 1.1 Ecosystem Differentiation

| Adjacent Category | Examples | Primary Focus | Relationship to `agent-box` |
| :--- | :--- | :--- | :--- |
| **Agent Security Sandboxes** | `sandbox-runtime` (`srt`), Claude `/sandbox`, Codex sandbox | Filesystem write restrictions (`bwrap`/Seatbelt) & network domain allowlists | **Orthogonal & complementary**: Sandboxes govern *what* an agent may access, not *how much* hardware resource it consumes or orphan cleanup. `agent-box` avoids reinventing security sandboxes and composes cleanly around them. |
| **Multi-Agent Dashboards** | `agtop`, `agent-manager`, `agents-dashboard` | `tmux` pane previews, conversation status, token/log views | Application-layer observability; lacks kernel-enforced resource ceilings and escape-proof process group cleanup. |
| **Containers / Devcontainers** | Docker, Podman, Devcontainer | Full filesystem and runtime isolation | `agent-box` requires zero images or volume mounts, reuses host toolchains directly, and runs with an order of magnitude less friction. |

### 1.2 Core Design Principles

* **Kernel as Source of Truth**: Never rely on Agent internal logs or wrapper hooks. Process trees, memory breakdown (Linux anonymous working set vs. page cache; Windows `PrivateUsage` private commit bytes), stall metrics (Linux PSI), and listening sockets are read directly from OS kernels (Linux `cgroups v2`/`/proc` or Windows Job Objects/Win32 APIs).
* **Process-Agnostic**: Operates strictly on process trees and working directories—equally capable of governing Claude Code, Codex, OpenCode, Gemini CLI, build/test commands, or arbitrary shell sessions.
* **Stateless Core + Versioned JSON Contract**: Distributed as a single native Rust binary exposing a versioned JSON schema consumed identically by the built-in TUI and future editor/terminal extensions.
* **Native OS Primitives + Unified Semantics**: Abstracts OS internals under `src/platform/` to leverage Linux/WSL2 (`systemd-run --user` + `cgroups v2` + `/proc`) and Native Windows (Named Job Objects + `KILL_ON_JOB_CLOSE` + Win32 APIs) directly while leaving room for a future degraded macOS backend; paired with `doctor` to smooth out setup differences.
* **Unified Exit Cleanup & Nesting Protection**: Orphans remain visible and sweepable while the root process runs, and the entire session tree is torn down automatically when the root exits on both Linux and Windows. Env + kernel nesting detection defaults to `passthrough`, preventing runaway recursion and sibling scope escapes on Linux.
* **Zero-Friction Daily Adoption**: Global defaults in `config.toml` plus automatic session naming allow transparent adoption via shell aliases or PowerShell functions.

---

## 2. Layered Architecture

The system is partitioned into three strict layers separating kernel enforcement, engine logic, and presentation:

| Layer | Core Components | Responsibilities |
| :--- | :--- | :--- |
| **1. OS Kernel Layer**<br>*(Enforcement)* | **Linux/WSL2**: `systemd-run --user` / `cgroups v2` / `/proc` / `PSI`<br>**Windows**: Named Job Object (`Local\agent-box-<id>`) / IOCP / Win32 API | Enforces hard limits (memory ceiling, swap/commit, OOM policy, process/task limit, CPU quota, exit auto-cleanup `KILL_ON_JOB_CLOSE`) and exposes authoritative process trees, memory, pressure, and socket tables. |
| **2. Core Engine Layer**<br>*(Core Engine)* | **Platform** (`src/platform/` adapter boundary; macOS reserved)<br>**Config** (defaults, policy & naming)<br>**Doctor** (environment checks)<br>**Launcher** (boundary, nesting guard, TTY/Console & exit cleanup)<br>**Collector** (sampling & GC)<br>**Controller** (tiered termination) | Isolates OS specifics; loads defaults and generates session IDs; validates host prerequisites; launches guarded sessions with nesting protection, terminal restoration, and exit cleanup; collects kernel snapshots; executes single-PID, children-only, or full-session termination. |
| **3. Presentation Layer**<br>*(Presentation)* | **CLI** (`doctor`/`run`/`status`/`kill`)<br>**Built-in TUI** (`top`)<br>**JSON API** (`status --json`) | Command-line entry points, interactive real-time task manager, and standardized JSON output for external integrations. |

---

## 3. Detailed Module Design

### 3.1 Environment Diagnostics Module (Doctor)

Provides `agent-box doctor` to validate host prerequisites across WSL2 and Linux distributions:

* **Inspection Checklist**:
  1. `/sys/fs/cgroup` is mounted as unified `cgroup2`.
  2. PID 1 is `systemd`, and `user@$UID.service` is `active` with `Delegate=yes`.
  3. `/sys/fs/cgroup/user.slice/user-$UID.slice/user@$UID.service/cgroup.subtree_control` delegates `memory`, `pids`, and `cpu`.
  4. `/proc/pressure/memory` (PSI) availability, plus current host RAM and Swap configuration.
  5. `systemd` version detection (e.g., support for `--expand-environment=no`).
* **Actionable Output**: Reports Pass / Warn / Fail per check and prints exact remediation snippets (such as `.wslconfig` or `/etc/systemd/system/user@.service.d/delegate.conf`) whenever a check fails.

### 3.2 Launch & Guardrail Module (Launcher & Config)

Wraps arbitrary CLI Agent commands inside isolated transient user-level `systemd` scopes.

#### 3.2.1 Naming & Default Configuration (Config)

* **Config path**: Linux/WSL2 reads `$XDG_CONFIG_HOME/agent-box/config.toml` or `~/.config/agent-box/config.toml`; Windows reads `%APPDATA%\agent-box\config.toml` (falling back to `%USERPROFILE%\.config\agent-box\config.toml`). Explicit CLI flags override config values.
* Auto-generates readable session IDs `<cwd_basename>-<4hex_or_seq>` when `--name` is omitted; maps to `agent-box-<id>.scope` on Linux and `Local\agent-box-<id>` Named Job Object on Windows.
* **Nesting & Recursion Guard**: Child processes receive `AGENT_BOX_SESSION=<id>` and `AGENT_BOX_DEPTH=<n>`, paired with kernel-level detection (Linux `/proc/self/cgroup` check for `agent-box-*.scope`; Windows `IsProcessInJob` check against active `agent-box` Jobs). Defaults to `nested_policy = "passthrough"` (executes directly inside the enclosing boundary without spawning a sibling scope or nested duplicate session); `deny` rejects nested invocations with an error.
* Recommended transparent shell alias setup:
  ```bash
  alias claude='agent-box run -- claude'
  alias codex='agent-box run -- codex'
  ```

#### 3.2.2 Guardrail Policy

| Parameter | Kernel Mapping | Default Policy | Rationale |
| :--- | :--- | :--- | :--- |
| **Hard Memory Limit** | `MemoryMax` | Enabled by default (e.g., `4G`) | Hard RAM ceiling protecting the WSL2 VM and sibling sessions. |
| **Swap Limit** | `MemorySwapMax` | `0` by default (configurable) | WSL2 mounts 4 GB swap by default; without capping swap, runaway processes thrash disk I/O and freeze the VM before hitting OOM. |
| **OOM Policy** | `OOMPolicy` | `continue` by default, `kill` optional | `continue` kills only the highest-OOM-score runaway child process (e.g., test runner or bundler) while **preserving the main Agent process and conversation context**; `--oom-policy=kill` opts into full-scope termination. |
| **Soft Memory Warning vs. `MemoryHigh`** | Monitor threshold / optional `MemoryHigh` | **Monitor-side soft warning** by default (e.g., `anon >= 75% max`); `--high` optional | Combining kernel `MemoryHigh` with `MemorySwapMax=0` causes multi-minute kernel reclaim throttling stalls between `high` and `max`. By default, `MemoryHigh` is left unset and warnings are driven by `anon` ratio + PSI; `--high` remains available when explicit throttling is desired. |
| **Task Limit** | `TasksMax` | `256` by default | Prevents runaway fork loops from exhausting host PIDs. |
| **CPU Quota** | `CPUQuota` | Optional (configurable, e.g., `200%`) | Prevents busy-loops from saturating all host CPU cores. |

#### 3.2.3 Launch Invocation, TTY/Console Guard & Unified Exit Cleanup

* **Linux / WSL2**:
  * Invocation pattern: `systemd-run --user --scope --unit=agent-box-<id>.scope --quiet [--expand-environment=no] -p ... -- <cmd...>` (`--expand-environment=no` on systemd >= 256).
  * **Terminal State Restoration**: When stdin is a TTY, snapshots `termios` prior to execution and restores it via a Rust `Drop` guard.
  * **Unified Exit Auto-Cleanup**: After `child.wait()` (or guard drop), inspects `cgroup.procs`; if any orphan descendants linger, automatically invokes `systemctl --user stop <unit>` (zero overhead on clean exit).
* **Native Windows**:
  * Creates Named Job Object `Local\agent-box-<id>` with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_ACTIVE_PROCESS`, and optional `JOBOBJECT_CPU_RATE_CONTROL_HARD_CAP` (converting per-core percentage to `1..=10000` scaled by logical CPU count).
  * Spawns target process with `CREATE_SUSPENDED` → `AssignProcessToJobObject` → resumes threads so no child process can escape.
  * Associates an IOCP listener for `JOB_OBJECT_MSG_JOB_MEMORY_LIMIT` / `JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT`, updating `oom_kills` and terminating the Job when `oom_policy = "kill"`.
  * Restores console mode via `ConsoleModeGuard` (`GetConsoleMode`/`SetConsoleMode`) and forwards Ctrl+C via `CtrlHandlerGuard` (`SetConsoleCtrlHandler`). Closing the Job handle on root exit atomically tears down all remaining descendants.

#### 3.2.4 Lightweight Metadata & Zombie GC

* Writes transient session metadata to the runtime dir (Linux: `/run/user/$UID/agent-box/<id>.json`; Windows: `%LOCALAPPDATA%\agent-box\run\<id>.json`): `id`, `unit`, `cmd`, `cwd`, `root_pid`, `created_at`, `warn_ratio`, plus backward-compatible optional fields `memory_max_bytes`, `tasks_max`, and `oom_kills`.
* **Dual-Layer Cleanup**:
  1. Launcher performs lingering-descendant cleanup and removes its metadata file immediately after the wrapped command exits.
  2. If Launcher itself is killed, Collector treats OS object existence (Linux scope directory / openable Windows Named Job Object) as the sole source of truth and garbage-collects stale JSON files automatically during scans.

### 3.3 Monitoring & Collection Module (Collector)

Uses **on-demand / low-frequency polling** directly against `/sys/fs/cgroup` and `/proc`, avoiding external subprocesses (`ps`/`ss`/`lsof`).

#### 3.3.1 Memory Breakdown & Pressure Metrics

Reads from `/sys/fs/cgroup/user.slice/user-$UID.slice/user@$UID.service/app.slice/<unit>/`:

* **Totals & Limits**: `memory.current`, `memory.max`, `memory.high`, `memory.swap.current`, `memory.swap.max`.
* **Working Set vs. Page Cache**: Parses `anon` (anonymous resident memory) and `file` (reclaimable page cache) from `memory.stat` so heavy file scans (`rg`, builds) do not trigger false memory warnings.
* **Pressure & Events**:
  * Parses `some.avg10` and `full.avg10` from `memory.pressure` (PSI) to detect genuine memory reclaim stalls.
  * Parses `high`, `max`, `oom`, and `oom_kill` from `memory.events`.
* **Session Health Status**:
  * `critical`: `oom_kills > 0` or `anon / max >= 0.90` or `psi.full_avg10 >= 5.0`.
  * `warning`: `anon / max >= warn_ratio` (default `0.75`) or `psi.some_avg10 >= 10.0`.
  * `normal`: Otherwise.

#### 3.3.2 Session Process Tree & Orphan Detection

* Reads active PID set $S$ from `cgroup.procs`.
* Per PID, reads:
  * `/proc/<pid>/stat`: Splits after the **last `)` character** of `comm` to extract `PPID` safely even when process names contain spaces or parentheses.
  * `/proc/<pid>/status`: Extracts `VmRSS`.
  * `/proc/<pid>/cmdline`: Extracts full command line (`\0` converted to spaces).
* **Root & Orphan Node Rule**:
  * Detached orphan processes are reparented to `user@$UID.service` (acting as subreaper) with a non-`1` system `PPID`.
  * Any process with **`ppid ∉ S`** is treated as a top-level node in the session tree; if `pid != root_pid` (or `root_pid` has already exited while descendants remain), it is flagged `is_orphan: true`.
* All `/proc/<pid>/*` reads silently tolerate `ENOENT` races from short-lived processes.

#### 3.3.3 Listening Port Mapping

* Parses `/proc/net/tcp` and `/proc/net/tcp6` (covering dual-stack `::` listeners common in Node / Vite / Next.js), filtering state `0A` (`LISTEN`) to extract local address, port, and `socket inode`.
* Matches `socket:[<inode>]` symlinks across `/proc/<pid>/fd/*` for PIDs in $S$ to bind `port <-> pid`.
* Applies independent lower-frequency throttling (e.g., every 2–3s) for FD scans so high-FD watcher processes never slow down TUI rendering.

#### 3.3.4 Workspace Git Blast Radius

* Deduplicates `cwd` across active sessions and runs `git status --porcelain` asynchronously with a timeout guard to avoid blocking on large monorepos.
* Exposed explicitly as `workspace_dirty_files` to clarify that it reflects workspace-wide dirty state rather than single-session exclusive edits.

### 3.4 Control & Cleanup Module (Controller)

Provides three graduated levels of intervention:

1. **Targeted PID Kill**: Sends `SIGTERM` to a selected child process, escalating to `SIGKILL` on repeat invocation.
2. **Children-Only Cleanup (`--children-only`)**: Sends `SIGTERM` (escalating to `SIGKILL` on timeout or `--force`) to all session processes except `root_pid`, sweeping hung test runners or orphan dev servers **without interrupting the active Agent conversation**.
3. **Full Session Teardown**: Invokes `systemctl --user stop <unit>`, instructing the kernel to terminate every process in the cgroup—including `nohup`, `setsid`, and `double-fork` descendants—and removes session metadata.

### 3.5 Data Contract (JSON Schema v2)

`agent-box status --json` serves as the canonical data contract consumed by both the built-in TUI and external integrations:

```json
{
  "schema_version": 2,
  "timestamp": "2026-12-06T15:45:00+08:00",
  "sessions": [
    {
      "id": "backend-a3f1",
      "unit": "agent-box-backend-a3f1.scope",
      "cwd": "/home/admin/projects/backend",
      "cmd": "claude",
      "root_pid": 1240,
      "root_alive": true,
      "created_at": "2026-12-06T15:10:00+08:00",
      "status": "warning",
      "memory": {
        "current_bytes": 1932735283,
        "anon_bytes": 1610612736,
        "file_bytes": 322122547,
        "high_bytes": null,
        "max_bytes": 2147483648,
        "swap_current_bytes": 0,
        "swap_max_bytes": 0,
        "psi_some_avg10": 4.2,
        "psi_full_avg10": 0.0,
        "oom_kills": 0
      },
      "tasks": {
        "current": 14,
        "max": 256
      },
      "ports": [
        { "port": 3000, "proto": "tcp6", "addr": "::", "pid": 1305 },
        { "port": 5173, "proto": "tcp", "addr": "127.0.0.1", "pid": 1420 }
      ],
      "workspace_dirty_files": 4,
      "processes": [
        { "pid": 1240, "ppid": 195, "cmd": "claude", "rss_bytes": 209715200, "is_orphan": false },
        { "pid": 1305, "ppid": 1240, "cmd": "node vite", "rss_bytes": 1400897536, "is_orphan": false },
        { "pid": 1420, "ppid": 195, "cmd": "node dev-worker", "rss_bytes": 62914560, "is_orphan": true }
      ]
    }
  ]
}
```

### 3.6 User Interfaces (CLI + Config + Built-in TUI)

#### 3.6.1 Configuration File (`~/.config/agent-box/config.toml`)

```toml
[defaults]
memory_max = "4G"
memory_swap_max = "0"
# memory_high = "3G"       # Unset by default to avoid swapless kernel reclaim stalls
oom_policy = "continue"    # "continue" | "kill"
tasks_max = 256
# cpu_quota = "200%"       # Optional
warn_ratio = 0.75          # anon / memory_max warning threshold
```

#### 3.6.2 CLI Subcommands

* `agent-box doctor`: Validates cgroup v2, systemd delegation, PSI, and Swap setup with remediation guidance.
* `agent-box run [OPTIONS] -- <cmd...>`: Launches a guarded session (`--name`, `--mem`, `--swap`, `--high`, `--tasks`, `--cpu`, `--oom-policy`).
* `agent-box status [--json]`: Outputs active session snapshots as a summary table or versioned JSON.
* `agent-box kill <name> [--children-only] [--force]`: Tears down an entire session or sweeps child/orphan processes only.
* `agent-box top`: Launches the interactive TUI task manager.
* `agent-box update [--version <ver>] [--force]`: Zero-dependency updater for standalone binaries (prints Cargo upgrade instructions for Cargo-managed installs).

#### 3.6.3 Built-in TUI (`agent-box top`)

* **Upper Pane (Session Overview)**: Session ID, dual-segment memory bar (highlighted `anon` working set + dimmed `file` cache), PSI/health indicator, process count (with orphan count), listening ports, and `Workspace Dirty` file count.
* **Lower Pane (Selected Session Process Tree)**: Hierarchical tree showing PID, badges (`[root]` / `[orphan]`), per-process RSS, bound ports, and command line.
* **Keybindings**: `k` terminate selected process, `c` sweep children/orphans only, `K` tear down entire session, `r` refresh Git status, `q` quit.

---

## 4. Tech Stack & Phased Roadmap

### 4.1 Tech Stack (Rust)

* **CLI Parsing**: `clap`
* **Config & Serialization**: `serde` + `serde_json` + `toml`
* **TUI Rendering**: `ratatui` + `crossterm`
* **System Interaction**: Direct `std::fs` reads over `/sys/fs/cgroup` and `/proc`; minimal `nix` (or `libc`) usage restricted to `termios` snapshot/restore and signal delivery; `systemd-run` / `systemctl` invoked solely on scope creation and full teardown.

### 4.2 Phased Delivery Roadmap

1. **Phase 1: Usable MVP (CLI Closed Loop)**
   * Implement `doctor` diagnostics and remediation hints.
   * Implement `config.toml` loading and `run` (guardrails, `--expand-environment=no` compatibility, `termios` restoration, auto-naming, metadata lifecycle).
   * Implement `status` and `status --json` (`anon`/`file`/PSI memory metrics + subreaper-aware process tree + stale metadata GC).
   * Implement `kill` (full teardown + `--children-only` sweep).
2. **Phase 2: Built-in TUI & Complete Observability**
   * Add `/proc/net/tcp` + `/proc/net/tcp6` socket mapping with rate-limited FD scans.
   * Add deduplicated asynchronous `git status` collection.
   * Build `agent-box top` interactive TUI (dual-color memory bar, orphan badges, `k`/`c`/`K` controls, health alerts).
3. **Phase 3: Ecosystem Composition & Extensions**
   * **Orthogonal Sandbox Composition**: Seamless wrapping of external security sandboxes (e.g., `agent-box run -- srt -- claude`) without duplicating `bwrap`.
   * **Worktree Awareness**: Detect `git worktree` checkouts and display branch names in overview panes.
   * **Host Integrations**: Thin editor sidebar or terminal plugins consuming the `schema_version: 2` JSON contract.

### 4.3 Build & Distribution Strategy

Because the dependency graph stays pure Rust plus minimal platform APIs (Linux `libc`, Windows `windows-sys`, zero heavy native C dynamic libraries), the primary deliverable for Linux, WSL2, and Windows users is a **zero-dependency standalone single binary**:

1. **Primary Channel (GitHub Releases Single Binaries)**:
   * Targets: `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl` (`.tar.gz` + `install.sh` / `uninstall.sh`), and `x86_64-pc-windows-msvc` (`.zip` + `install.ps1` / `uninstall.ps1`), accompanied by `SHA256SUMS`.
2. **Rust Ecosystem (`crates.io` + `cargo-binstall`)**:
   * Published to `crates.io` for `cargo install agent-box`, with `[package.metadata.binstall]` metadata so `cargo binstall agent-box` fetches prebuilt binaries directly.
3. **Automated CI & Releases (GitHub Actions)**:
   * PR / Push Gate: Runs `cargo fmt -- --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` in parallel on `ubuntu-latest` and `windows-latest`; the Linux job also runs `./scripts/verify-docs.sh` (bilingual spec & 1-to-1 test ID audit).
   * Tag Release: Pushing a semver tag (e.g., `v0.1.0`) cross-compiles both Linux musl targets and the Windows MSVC package and publishes the GitHub Release automatically.
4. **Deferred Channels & Explicit Non-Goals**:
   * Optional later additions: degraded macOS backend, Homebrew Tap, `.deb`, `winget`, or AUR packages.
   * **Non-goals**: Docker images (conflicts with lightweight host-process supervision).

---

## Appendix A: WSL2 + Debian 13 Empirical Baseline

Verified on baseline hardware/OS (Windows + WSL `3.0.5.0` + Kernel `6.18.58.1-microsoft-standard-WSL2` + `Debian 13 trixie` / `systemd 257`):

* **Out-of-the-Box Unified cgroup v2**: Mounted as `cgroup2 (nsdelegate)` by default; `user@1000.service` runs with `Delegate=yes` and delegates `cpu`, `memory`, and `pids` controllers out of the box.
* **Accurate Limit Enforcement**: `MemoryMax`, `MemorySwapMax=0`, `TasksMax`, and `CPUQuota` write exact byte/quota values to cgroup control files; `memory.pressure` (PSI) is natively available.
* **OOM & Isolation Behavior**: Under `MemoryMax` + `MemorySwapMax=0` + `OOMPolicy=continue`, over-limit child processes are OOM-killed (`exit 137`, `oom_kill=1`) while the parent shell survives intact; empirical testing confirmed `MemoryHigh` + `MemorySwapMax=0` induces multi-minute kernel reclaim stalls, motivating monitor-side soft warnings by default.
* **Orphan Cleanup**: Detached `setsid nohup` processes are reparented to `user@1000.service` (`PPID != 1`) while remaining confined to the transient scope, and are 100% terminated by `systemctl --user stop`.
* **Interactive PTY Passthrough**: `systemd-run --user --scope --quiet` preserves `stdin`/`stdout` TTY descriptors cleanly inside a PTY.
