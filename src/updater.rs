//! Zero-dependency self-update helper that delegates to the official install scripts.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;

pub const DEFAULT_REPO: &str = "Maribbit/agent-box";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallSource {
    Cargo,
    Standalone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCommandPlan {
    pub program: String,
    pub args: Vec<String>,
    pub envs: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    ManagedByCargo { exe_path: PathBuf },
    AlreadyUpToDate { version: String },
    Updated { target_tag: String },
}

#[derive(Debug, Error)]
pub enum UpdaterError {
    #[error("failed to resolve current executable path: {0}")]
    CurrentExe(io::Error),
    #[error("failed to stage executable for replacement: {0}")]
    Stage(io::Error),
    #[error("failed to invoke update installer `{program}`: {source}")]
    Spawn { program: String, source: io::Error },
    #[error("update installer exited with status {0}")]
    InstallerFailed(String),
}

/// Detects whether `exe_path` is managed by Cargo (`.cargo/bin` or `$CARGO_HOME/bin`).
pub fn detect_install_source(exe_path: &Path) -> InstallSource {
    let cargo_home_bin = std::env::var_os("CARGO_HOME").map(|h| PathBuf::from(h).join("bin"));
    detect_install_source_with_cargo_home(exe_path, cargo_home_bin.as_deref())
}

pub fn detect_install_source_with_cargo_home(
    exe_path: &Path,
    cargo_home_bin: Option<&Path>,
) -> InstallSource {
    if let Some(parent) = exe_path.parent() {
        if let Some(bin_dir) = cargo_home_bin
            && parent == bin_dir
        {
            return InstallSource::Cargo;
        }
        let parent_name = parent.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let grand_name = parent
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if parent_name.eq_ignore_ascii_case("bin") && grand_name.eq_ignore_ascii_case(".cargo") {
            return InstallSource::Cargo;
        }
    }
    InstallSource::Standalone
}

/// Normalizes a version string into `"latest"` or `"vX.Y.Z"`.
pub fn normalize_version_tag(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("latest") {
        return "latest".to_string();
    }
    if trimmed.starts_with('v') || trimmed.starts_with('V') {
        format!("v{}", &trimmed[1..])
    } else {
        format!("v{trimmed}")
    }
}

/// Returns `true` when `target` is an explicit version matching `current`.
pub fn is_already_up_to_date(current: &str, target: &str) -> bool {
    let norm_target = normalize_version_tag(target);
    if norm_target == "latest" {
        return false;
    }
    let cur = current
        .trim()
        .strip_prefix(['v', 'V'])
        .unwrap_or(current.trim());
    let tgt = norm_target.strip_prefix('v').unwrap_or(&norm_target);
    cur == tgt
}

/// Computes the sibling `.old` backup path (`agent-box.exe` -> `agent-box.exe.old`).
pub fn old_backup_path_for(exe_path: &Path) -> PathBuf {
    let mut name = exe_path.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe_path.with_file_name(name)
}

/// Best-effort cleanup of any stale `.old` binary left behind by a prior Windows self-update.
pub fn cleanup_stale_old_binary(exe_path: &Path) {
    let backup = old_backup_path_for(exe_path);
    let _ = fs::remove_file(backup);
}

/// RAII staging guard for Windows running-executable replacement (`exe` -> `exe.old`).
/// Rolls back automatically if the update fails, leaves the target missing, or drops unexpectedly.
pub struct WindowsExeStagingGuard {
    exe_path: PathBuf,
    backup_path: PathBuf,
    armed: bool,
}

impl WindowsExeStagingGuard {
    pub fn stage(exe_path: &Path) -> io::Result<Self> {
        let backup_path = old_backup_path_for(exe_path);
        if backup_path.exists() {
            let _ = fs::remove_file(&backup_path);
        }
        fs::rename(exe_path, &backup_path)?;
        Ok(Self {
            exe_path: exe_path.to_path_buf(),
            backup_path,
            armed: true,
        })
    }

    /// Commits if `succeeded && exe_path.exists()`; otherwise rolls back `backup_path` -> `exe_path`.
    pub fn finish(mut self, succeeded: bool) -> io::Result<()> {
        self.armed = false;
        if succeeded && self.exe_path.exists() {
            return Ok(());
        }
        if self.backup_path.exists() && !self.exe_path.exists() {
            fs::rename(&self.backup_path, &self.exe_path)?;
        }
        Ok(())
    }
}

impl Drop for WindowsExeStagingGuard {
    fn drop(&mut self) {
        if self.armed && self.backup_path.exists() && !self.exe_path.exists() {
            let _ = fs::rename(&self.backup_path, &self.exe_path);
        }
    }
}

/// Builds the platform installer delegation command plan (zero embedded HTTP/TLS crates).
pub fn build_update_command_plan(
    is_windows: bool,
    repo: &str,
    version_tag: &str,
    force: bool,
    install_dir: &Path,
    current_version: &str,
) -> UpdateCommandPlan {
    let mut envs = vec![
        ("AGENT_BOX_REPO".to_string(), repo.to_string()),
        ("AGENT_BOX_VERSION".to_string(), version_tag.to_string()),
        (
            "AGENT_BOX_INSTALL_DIR".to_string(),
            install_dir.display().to_string(),
        ),
        (
            "AGENT_BOX_CURRENT_VERSION".to_string(),
            current_version.to_string(),
        ),
    ];
    if force {
        envs.push(("AGENT_BOX_FORCE".to_string(), "1".to_string()));
    }

    if is_windows {
        let url = format!("https://github.com/{repo}/releases/latest/download/install.ps1");
        let script = format!("irm '{url}' | iex");
        UpdateCommandPlan {
            program: "powershell.exe".to_string(),
            args: vec![
                "-NoProfile".to_string(),
                "-ExecutionPolicy".to_string(),
                "Bypass".to_string(),
                "-Command".to_string(),
                script,
            ],
            envs,
        }
    } else {
        let url = format!("https://github.com/{repo}/releases/latest/download/install.sh");
        let script = format!(
            "if command -v curl >/dev/null 2>&1; then curl -fsSL '{url}' | sh; elif command -v wget >/dev/null 2>&1; then wget -qO- '{url}' | sh; else echo 'Neither curl nor wget is available.' >&2; exit 1; fi"
        );
        UpdateCommandPlan {
            program: "sh".to_string(),
            args: vec!["-c".to_string(), script],
            envs,
        }
    }
}

/// Executes the `agent-box update` flow against the running executable.
pub fn run_update(version: Option<&str>, force: bool) -> Result<UpdateOutcome, UpdaterError> {
    let exe_path = std::env::current_exe().map_err(UpdaterError::CurrentExe)?;
    if detect_install_source(&exe_path) == InstallSource::Cargo {
        return Ok(UpdateOutcome::ManagedByCargo { exe_path });
    }

    let current_version = env!("CARGO_PKG_VERSION");
    let target_tag = normalize_version_tag(version.unwrap_or("latest"));
    if !force && is_already_up_to_date(current_version, &target_tag) {
        return Ok(UpdateOutcome::AlreadyUpToDate {
            version: current_version.to_string(),
        });
    }

    let install_dir = exe_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let repo = std::env::var("AGENT_BOX_REPO")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_REPO.to_string());

    let plan = build_update_command_plan(
        cfg!(target_os = "windows"),
        &repo,
        &target_tag,
        force,
        &install_dir,
        current_version,
    );

    #[cfg(target_os = "windows")]
    let staging = WindowsExeStagingGuard::stage(&exe_path).map_err(UpdaterError::Stage)?;

    let status_res = Command::new(&plan.program)
        .args(&plan.args)
        .envs(plan.envs.iter().map(|(k, v)| (k, v)))
        .status();

    #[cfg(target_os = "windows")]
    {
        let ok = status_res.as_ref().is_ok_and(|s| s.success());
        let _ = staging.finish(ok);
    }

    let status = status_res.map_err(|source| UpdaterError::Spawn {
        program: plan.program.clone(),
        source,
    })?;
    if !status.success() {
        return Err(UpdaterError::InstallerFailed(status.to_string()));
    }

    Ok(UpdateOutcome::Updated { target_tag })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// Spec: T-UPD-001
    #[test]
    fn t_upd_001_install_source_detection() {
        let unix_cargo = Path::new("/home/dev/.cargo/bin/agent-box");
        let win_cargo = Path::new("C:/Users/dev/.cargo/bin/agent-box.exe");
        let custom_cargo_bin = Path::new("/opt/rust/cargo/bin");
        let custom_cargo_exe = Path::new("/opt/rust/cargo/bin/agent-box");
        let standalone_unix = Path::new("/home/dev/.local/bin/agent-box");
        let standalone_win = Path::new("C:/Users/dev/AppData/Local/agent-box/bin/agent-box.exe");

        assert_eq!(
            detect_install_source_with_cargo_home(unix_cargo, None),
            InstallSource::Cargo
        );
        assert_eq!(
            detect_install_source_with_cargo_home(win_cargo, None),
            InstallSource::Cargo
        );
        assert_eq!(
            detect_install_source_with_cargo_home(custom_cargo_exe, Some(custom_cargo_bin)),
            InstallSource::Cargo
        );
        assert_eq!(
            detect_install_source_with_cargo_home(standalone_unix, None),
            InstallSource::Standalone
        );
        assert_eq!(
            detect_install_source_with_cargo_home(standalone_win, None),
            InstallSource::Standalone
        );
    }

    /// Spec: T-UPD-002
    #[test]
    fn t_upd_002_update_plan_and_cargo_source_guard() {
        let win_plan = build_update_command_plan(
            true,
            "Maribbit/agent-box",
            "v0.2.0",
            true,
            Path::new("C:\\bin"),
            "0.1.2",
        );
        assert_eq!(win_plan.program, "powershell.exe");
        assert!(win_plan.args.iter().any(|a| a.contains("install.ps1")));
        assert!(
            win_plan
                .envs
                .contains(&("AGENT_BOX_VERSION".to_string(), "v0.2.0".to_string()))
        );
        assert!(
            win_plan
                .envs
                .contains(&("AGENT_BOX_FORCE".to_string(), "1".to_string()))
        );
        assert!(
            win_plan
                .envs
                .contains(&("AGENT_BOX_CURRENT_VERSION".to_string(), "0.1.2".to_string()))
        );

        let unix_plan = build_update_command_plan(
            false,
            "Maribbit/agent-box",
            "latest",
            false,
            Path::new("/home/dev/.local/bin"),
            "0.1.2",
        );
        assert_eq!(unix_plan.program, "sh");
        assert!(
            unix_plan
                .args
                .iter()
                .any(|a| a.contains("curl") && a.contains("wget") && a.contains("install.sh"))
        );
        assert!(!unix_plan.envs.iter().any(|(k, _)| k == "AGENT_BOX_FORCE"));
    }

    /// Spec: T-UPD-003
    #[test]
    fn t_upd_003_windows_exe_staging_rollback_and_old_cleanup() {
        let tmp = TempDir::new().unwrap();
        let exe = tmp.path().join("agent-box.exe");
        let backup = old_backup_path_for(&exe);
        fs::write(&exe, b"v1").unwrap();

        // Case A: installer fails -> rolls back original binary
        let g_fail = WindowsExeStagingGuard::stage(&exe).unwrap();
        assert!(!exe.exists());
        assert!(backup.exists());
        g_fail.finish(false).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"v1");
        assert!(!backup.exists());

        // Case B: installer reports success but did not produce new binary -> rolls back
        let g_missing = WindowsExeStagingGuard::stage(&exe).unwrap();
        g_missing.finish(true).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"v1");
        assert!(!backup.exists());

        // Case C: installer writes new binary and succeeds -> commits, cleanup removes `.old`
        let g_ok = WindowsExeStagingGuard::stage(&exe).unwrap();
        fs::write(&exe, b"v2").unwrap();
        g_ok.finish(true).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"v2");
        assert!(backup.exists());

        cleanup_stale_old_binary(&exe);
        assert!(!backup.exists());
        assert_eq!(fs::read(&exe).unwrap(), b"v2");
    }

    /// Spec: T-UPD-004
    #[test]
    fn t_upd_004_version_comparison_and_normalization() {
        assert_eq!(normalize_version_tag(""), "latest");
        assert_eq!(normalize_version_tag("LATEST"), "latest");
        assert_eq!(normalize_version_tag("0.2.0"), "v0.2.0");
        assert_eq!(normalize_version_tag("V0.2.0"), "v0.2.0");
        assert_eq!(normalize_version_tag("v0.2.0"), "v0.2.0");

        assert!(!is_already_up_to_date("0.1.2", "latest"));
        assert!(is_already_up_to_date("0.1.2", "0.1.2"));
        assert!(is_already_up_to_date("0.1.2", "v0.1.2"));
        assert!(!is_already_up_to_date("0.1.2", "0.2.0"));
    }
}
