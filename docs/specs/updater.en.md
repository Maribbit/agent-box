# Self-Update & Version Management Specification (`UPD`)

[简体中文](./updater.zh.md) | [English](./updater.en.md) · Back to: [Spec Index](./README.en.md) | [README](../../README.md)

---

## 1. Scope & Responsibilities

The `UPD` module implements the **zero-extra-network/TLS-dependency** `agent-box update [--version <ver>] [--force]` command: detecting install source (`Cargo` vs `Standalone`), normalizing version tags, short-circuiting already-up-to-date requests, delegating downloads to `install.sh` / `install.ps1`, and handling Windows running-`.exe` staging (`.old`), rollback on failure, and stale backup cleanup on next startup.

This module **does not** handle uninstallation (provided by standalone `scripts/uninstall.sh` and `scripts/uninstall.ps1` to avoid antivirus false positives on self-deleting binaries) and **does not** pull HTTP/TLS or archive crates into `Cargo.toml`.

## 2. Normative Rules & Behavior

### 2.1 Install-Source Detection

Given the current executable path `exe_path`:
1. Classify as `InstallSource::Cargo` when its parent directory is `bin` and its grandparent is `.cargo` (case-insensitive), or when its parent matches `$CARGO_HOME/bin`.
2. Classify all other locations as `InstallSource::Standalone`.
3. When `Cargo`-managed, `agent-box update` modifies no files and prints guidance to run `cargo binstall agent-box` or `cargo install agent-box --force`.

### 2.2 Version Normalization & Up-to-Date Check

1. Empty strings or `"latest"` (case-insensitive) normalize to `"latest"`; other versions are trimmed and prefixed with `"v"` if missing (e.g., `"0.2.0"` → `"v0.2.0"`).
2. `"latest"` always delegates to the install script to resolve the newest release tag; explicit versions strip any leading `"v"` and short-circuit with `AlreadyUpToDate` when equal to the running version and `--force` is unset.

### 2.3 Installer Delegation Plan

Always fetch `install.{sh,ps1}` from `https://github.com/<repo>/releases/latest/download/install.{sh,ps1}` and pass environment variables:
* `AGENT_BOX_REPO`
* `AGENT_BOX_VERSION` (normalized target tag)
* `AGENT_BOX_INSTALL_DIR` (directory containing the running executable)
* `AGENT_BOX_CURRENT_VERSION` (current binary version)
* `AGENT_BOX_FORCE=1` (only when `--force` is set)

Platform invocations:
* **Windows**: `powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "irm '<url>' | iex"`.
* **Linux / Unix**: `sh -c` preferring `curl -fsSL '<url>' | sh` and falling back to `wget -qO- '<url>' | sh`.

### 2.4 Windows Running `.exe` Staging, Rollback & Cleanup

1. Windows allows renaming (though not overwriting/deleting) a running `.exe`: before delegating, `WindowsExeStagingGuard::stage` clears any stale backup and renames `agent-box.exe` → `agent-box.exe.old`.
2. After the installer exits, `finish(succeeded)` runs:
   * Commits only when `succeeded == true` AND the new `agent-box.exe` exists (leaving `.old` for silent cleanup on next run).
   * Rolls back `agent-box.exe.old` → `agent-box.exe` on installer failure, missing output binary, or unexpected guard drop.
3. On every startup, `agent-box` performs best-effort removal of a sibling `.old` backup (ignoring missing/permission errors).

## 3. Edge Cases & Error Handling

* Executables under `.cargo/bin` safely refuse self-modification with actionable Cargo instructions.
* Network failures, non-zero installer exit codes, or missing output binaries return clear errors while ensuring Windows restores the original executable.

## 4. Test Case Registry (`T-UPD-*`)

| Test ID | Scenario | Preconditions / Input | Expected Outcome / Assertions | Test Function Prefix |
| :--- | :--- | :--- | :--- | :--- |
| `T-UPD-001` | Install-source detection (`Cargo` vs `Standalone`) | Test Unix `~/.cargo/bin/agent-box`, Windows `C:\Users\dev\.cargo\bin\agent-box.exe`, and standalone paths | `.cargo/bin` paths yield `Cargo`; standalone paths yield `Standalone` | `t_upd_001_` |
| `T-UPD-002` | Update command plan construction (Linux & Windows) | Build plans for `is_windows=false` and `is_windows=true` with `force=true` | Contains `powershell.exe` or `sh`/`curl`/`wget`, installer URL, and all `AGENT_BOX_*` env vars | `t_upd_002_` |
| `T-UPD-003` | Windows `.exe.old` staging, rollback, commit & cleanup | Temp dir binary: test failure rollback, missing-target rollback, commit with new binary, and `cleanup_stale_old_binary` | Failure/missing target restores original; commit preserves new file and cleanup removes `.old` | `t_upd_003_` |
| `T-UPD-004` | Version normalization & up-to-date comparison | Inputs `""`, `"LATEST"`, `"0.2.0"`, `"v0.2.0"` compared against current version | Normalizes to `"latest"` / `"v0.2.0"`; returns `true` only for matching explicit versions | `t_upd_004_` |
