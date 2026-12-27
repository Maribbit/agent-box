# Changelog

All notable changes to `agent-box` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-27

### Added

- **Native Windows support (`x86_64-pc-windows-msvc`)**: Guard any foreground process tree via Named Job Objects (`Local\agent-box-<id>`), memory/process ceilings, optional CPU hard cap, IOCP memory-limit notifications, `ConsoleModeGuard` / `CtrlHandlerGuard`, Windows `doctor` diagnostics, Win32 process/memory/`GetExtendedTcpTable` collection, and PowerShell installer (`scripts/install.ps1`).
- **Zero-dependency `agent-box update` command**: Detects install source (`Cargo` vs standalone binary), normalizes target versions (`--version`, `--force`), delegates downloads to `install.sh` / `install.ps1`, and stages running Windows executables as `.exe.old` with automatic rollback on failure and stale backup cleanup on next startup.
- **Standalone uninstall scripts**: Added `scripts/uninstall.sh` and `scripts/uninstall.ps1` with active-session safety checks, default `config.toml` preservation (`--purge` / `-Purge` to remove), and automatic User `PATH` cleanup on Windows.
- **Dual-layer nesting & recursion guard**: Injected `AGENT_BOX_SESSION` / `AGENT_BOX_DEPTH` combined with OS-level detection (Linux `/proc/self/cgroup`, Windows `IsProcessInJob`). Added `--nested <passthrough|deny>` and `nested_policy` config option (default: `passthrough`).
- **Cross-platform CI & Release artifacts**: Added `windows-latest` CI verification and `x86_64-pc-windows-msvc` `.zip` + `install.ps1` / `uninstall.ps1` release publishing.

### Changed

- **Unified exit auto-cleanup across Linux & Windows**: Orphans remain visible and sweepable (`--children-only`) while the root process runs, and any lingering descendants are automatically torn down when the root process exits (Windows `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, Linux `ScopeCleanupGuard`).
- **Platform abstraction boundary**: Consolidated OS-specific implementations under `src/platform/` (`linux.rs` and `windows.rs`, with room reserved for a future degraded `macos` backend).
- **CI hygiene**: Fixed `clippy::needless_bool` in non-Unix `is_transient_proc_error` and escaped PowerShell `$s` interpolation in `.github/workflows/ci.yml`.

### Breaking Changes

- **Removed Git dirty probing**: Removed `git status --porcelain` collection (`workspace_dirty_files`, `DIRTY` table column, and TUI `r` refresh key) so collection remains 100% pure kernel-state with zero external subprocesses.
- **JSON contract bumped to Schema v3**: `agent-box status --json` now outputs `"schema_version": 3` without the `workspace_dirty_files` field.

## [0.1.2] - 2026-12-06

### Fixed

- Staged release artifacts outside the git working tree before running `cargo publish` in the release workflow.

## [0.1.1] - 2026-12-06

### Changed

- Polished English-first `README.md` and optimized `Cargo.toml` metadata for `crates.io`.

### Fixed

- Cleaned up TUI memory bar header legend and reset the Git refresh status notice properly upon completion.

## [0.1.0] - 2026-12-06

### Added

- Initial Linux / WSL2 release with `systemd --user` transient scopes and `cgroups v2` resource guardrails.
- CLI commands: `doctor`, `run`, `status` (table & JSON Schema v2), `kill` (full teardown & `--children-only`), and interactive `top` TUI (`ratatui`).
- Listening TCP/TCPv6 port mapping via `/proc/net/tcp{,6}` and `/proc/<pid>/fd/*`.
- Bilingual engineering specs with 1-to-1 spec-to-test traceability (`scripts/verify-docs.sh`).
- Automated static `musl` binary releases (`x86_64` & `aarch64`), `SHA256SUMS`, and `scripts/install.sh`.

[Unreleased]: https://github.com/Maribbit/agent-box/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/Maribbit/agent-box/compare/v0.1.2...v0.2.0
[0.1.2]: https://github.com/Maribbit/agent-box/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/Maribbit/agent-box/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/Maribbit/agent-box/releases/tag/v0.1.0
