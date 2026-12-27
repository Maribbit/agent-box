# Contributing Guide & Engineering Standards

[简体中文](./contributing.zh.md) | [English](./contributing.en.md) · Back to Entry: [README](../README.md)

---

This project enforces a **Documentation-Driven, Bilingual Spec-First** engineering standard with **1-to-1 correspondence between specification test IDs and test code**. Every new feature, behavioral change, contract update, or bug fix must follow the workflow defined in this guide.

---

## 1. Documentation Architecture

The root [README.md](../README.md) serves as the **sole entry point** of the repository. All other documentation lives under `docs/`, keeping the repository root free of scattered markdown files:

```text
agent-box/
├── README.md                    # Sole entry point: documentation map & live user guide synced with implementation
├── CHANGELOG.md                 # Release changelog (Keep a Changelog format, gated & published by Release CI)
└── docs/
    ├── contributing.zh.md       # Contributing Guide & Engineering Standards (Chinese)
    ├── contributing.en.md       # Contributing Guide & Engineering Standards (English)
    ├── design.zh.md             # System Architecture & Design (Chinese, latest version only)
    ├── design.en.md             # System Architecture & Design (English, latest version only)
    └── specs/
        ├── README.zh.md         # Spec Registry, Module Codes & Authoring Template (Chinese)
        ├── README.en.md         # Spec Registry, Module Codes & Authoring Template (English)
        └── <module>.{zh,en}.md  # Bilingual module specifications & test case definitions (created with code)
```

### Responsibilities by Document Layer

| Layer | Path | Primary Responsibility | Maintenance Rule |
| :--- | :--- | :--- | :--- |
| **Sole Entry Point** | `README.md` | Repository navigation map and user guide for **implemented** features | Document only what is currently built; never advertise unimplemented features prematurely |
| **Changelog** | `CHANGELOG.md` | Release notes & breaking changes (Keep a Changelog) | Kept at root per OSS convention; every release must include a non-empty `## [X.Y.Z]` section |
| **System Design** | `docs/design.{zh,en}.md` | High-level architecture, layer boundaries, tech stack, and global trade-offs | **Keep only the latest version**; no legacy drafts or diff copies (use Git history for evolution) |
| **Module Specs** | `docs/specs/<module>.{zh,en}.md` | Authoritative behavioral rules, I/O contracts, edge cases, and **canonical test IDs** | Updated before or alongside code; `.zh.md` and `.en.md` must match 100% in structure and test IDs |
| **Contributing Guide** | `docs/contributing.{zh,en}.md` | Doc architecture, bilingual rules, Spec-Test mapping, and commit workflow | Keep `.zh.md` and `.en.md` updated together whenever standards evolve |

---

## 2. Bilingual Parity Standard

1. **Paired Files**: Every core document and module spec under `docs/` is maintained as a pair: `<name>.zh.md` (Simplified Chinese) and `<name>.en.md` (English). Each file must include a language switcher and a link back to `README.md` at the top.
2. **Strict Structural & ID Equivalence**: Paired `.zh.md` and `.en.md` files must maintain:
   * Identical section hierarchy and numbering (e.g., `## 1.` / `### 2.1`);
   * Identical test ID sets in the exact same order (e.g., `T-DOC-001`);
   * Equivalent preconditions, input constraints, and assertion semantics.
3. **No Single-Language Drift**: Updating only one language is prohibited. Every commit touching documentation must update both `.zh.md` and `.en.md` together.

---

## 3. 1-to-1 Mapping Between Specs and Test Code

Each module spec serves simultaneously as **prose behavioral specification** and **canonical test registry**, eliminating drift between what documentation promises and what automated tests verify.

### 1. Test ID Format

All specification test cases use a fixed three-part identifier:

```text
T-<MOD>-<NNN>
```

* `<MOD>`: 2–4 uppercase letters identifying the module (registered centrally in [docs/specs/README.en.md](./specs/README.en.md), e.g., `CFG`, `DOC`, `RUN`, `COL`, `CTL`, `CLI`, `TUI`).
* `<NNN>`: Zero-padded 3-digit sequential number starting at `001` (e.g., `T-COL-001`, `T-COL-002`).
* **Never Reuse IDs**: Once merged to `main`, an ID is permanently bound to its semantics. If a behavior is later retired, mark the entry as `Deprecated` (keeping a one-line tombstone in the spec) and allocate fresh sequential numbers for new cases.

### 2. Test Function Naming & Annotation

In Rust unit tests (`src/**`) or integration tests (`tests/**`), every active spec test ID maps **1-to-1 to a single test function**:

1. **Function Name Prefix**: Start the test function name with lowercase `t_<mod>_<nnn>_` followed by a descriptive `snake_case` summary.
2. **Doc Comment Tag**: Annotate immediately above `#[test]` with `/// Spec: T-<MOD>-<NNN>`.

Example:

```rust
/// Spec: T-COL-003
#[test]
fn t_col_003_marks_reparented_process_as_orphan() {
    // Arrange -> Act -> Assert verifying the exact preconditions & outcomes of T-COL-003
}
```

Engineering benefits of this convention:
* **Run a single spec case by ID**: `cargo test t_col_003`
* **Run an entire module's spec suite**: `cargo test t_col_`
* **Bidirectional auditability**:
  * Forward check: Every active `T-<MOD>-<NNN>` in `docs/specs/*.{zh,en}.md` must have a matching `fn t_<mod>_<nnn>_*` in the codebase.
  * Reverse check: Every `fn t_<mod>_<nnn>_*` in the codebase must be defined in both `.zh.md` and `.en.md` of the corresponding module spec (purely internal micro-helper tests must not use the `t_<mod>_<nnn>_` prefix, while all externally observable behaviors and edge cases must be assigned a spec ID).

---

## 4. Development & Test Environment Standards

**Native Linux (`x86_64` / `aarch64`), Windows + WSL2, and Native Windows (MSVC)** are equally supported as first-class development environments.

### 1. Environment & Test Matrix

| Environment | Unit Tests (`cargo test`) | Live E2E (`systemd-run` / Job Object) | Notes |
| :--- | :---: | :---: | :--- |
| **Native Linux** (Debian / Ubuntu / Fedora / Arch, etc.) | Supported | Supported | Requires `systemd` + unified `cgroup2` + user delegation (`agent-box doctor` has no `Fail`) |
| **Windows + WSL2** (modern Linux distros) | Supported | Supported | Requires `systemd=true` and unified `cgroup2` |
| **Native Windows** (PowerShell / Windows Terminal) | Supported | Supported | Uses Win32 Named Job Objects (`windows-sys`); `agent-box doctor` has no `Fail` |
| **Non-systemd containers / GitHub Actions `ubuntu-latest` & `windows-latest`** | Supported | Per platform | All `T-<MOD>-*` unit tests run hermetically via `tempfile` and injected stubs; Windows also runs live Job Object tests |

### 2. Required Toolchain & WSL2 Conventions

1. **Toolchain**: Platform-native Rust `stable` (with `rustfmt` and `clippy`), C linker (Linux `build-essential` / Windows MSVC Build Tools), and `git`.
2. **WSL2 Cross-Filesystem Build Speed**: When source files live on a Windows NTFS drive (`/mnt/c/...`), configure `build.target-dir` inside WSL `~/.cargo/config.toml` to point at Linux `ext4` (e.g., `/home/<user>/.cache/cargo-target`) to avoid 9P filesystem overhead.
3. **Line Endings**: Repository line endings are enforced as `LF` via [.gitattributes](../.gitattributes).

---

## 5. Standard Development & Commit Workflow (Doc-First)

All engineering work follows the strict loop: **Update Docs → Implement Code & Tests → Commit Atomically**:

1. **Step 1 — Update Documentation First**
   * If global architecture or cross-module contracts change, update `docs/design.{zh,en}.md` first.
   * Create or update `docs/specs/<module>.{zh,en}.md`: write clear prose rules and edge cases, and assign or update `T-<MOD>-<NNN>` test entries in both languages.
2. **Step 2 — Implement Code & 1-to-1 Tests**
   * Write the production implementation.
   * Write or update the matching `fn t_<mod>_<nnn>_*` test functions.
   * If user-facing commands, flags, or usage change, update the root `README.md` in lockstep.
3. **Step 3 — Local Verification**
   * Run and pass on Native Linux or WSL2:
     * `cargo fmt -- --check`
     * `cargo clippy --all-targets -- -D warnings`
     * `cargo test`
     * `./scripts/verify-docs.sh` (verifies bilingual heading parity, relative links, and 1-to-1 `T-<MOD>-<NNN>` ↔ Rust test mapping)
4. **Step 4 — Atomic Commit of Docs + Code**
   * **Never commit bare behavior changes with "docs later", and never change code behavior without updating its spec.**
   * Each logical change must bundle `bilingual spec updates + implementation + mapped tests (+ README updates if applicable)` in the same commit (or atomic PR), ensuring every commit on `main` keeps documentation, code, and tests mutually consistent.

---

## 6. Release Workflow

Releases are automated via [.github/workflows/release.yml](../.github/workflows/release.yml):

1. Bump `version = "X.Y.Z"` in `Cargo.toml` (keeping `Cargo.lock` updated).
2. Move `[Unreleased]` entries in [CHANGELOG.md](../CHANGELOG.md) into `## [X.Y.Z] - YYYY-MM-DD`, update the footer compare links, and commit to `main`.
3. Tag and push the matching semver tag:
   ```bash
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```
4. The workflow verifies tag-to-manifest version parity, **enforces a non-empty `## [X.Y.Z]` section in `CHANGELOG.md`**, runs all tests and `./scripts/verify-docs.sh`, builds Linux static `musl` binaries (`x86_64` & `aarch64`) plus the Windows `MSVC` package, generates `SHA256SUMS`, and publishes the extracted changelog section plus install instructions as GitHub Release Notes (with `install.{sh,ps1}` and `uninstall.{sh,ps1}`); if `CARGO_REGISTRY_TOKEN` is configured, it also publishes to `crates.io`.
5. You can also trigger `workflow_dispatch` manually in GitHub Actions to dry-run full builds without creating a release.
