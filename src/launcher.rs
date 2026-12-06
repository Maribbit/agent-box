use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::collector::list_active_scope_ids;
use crate::config::{EffectivePolicy, resolve_session_identity};
use crate::doctor::parse_systemd_major_version;
use crate::paths::{atomic_write_file, now_rfc3339};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMetadata {
    pub id: String,
    pub unit: String,
    pub cwd: String,
    pub cmd: String,
    pub root_pid: u32,
    pub created_at: String,
    pub warn_ratio: f64,
}

#[derive(Debug, Error)]
pub enum LauncherError {
    #[error("command cannot be empty")]
    EmptyCommand,
    #[error(transparent)]
    Config(#[from] crate::config::ConfigError),
    #[error("failed to write runtime metadata in {path}: {source}")]
    MetadataIo {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "failed to invoke `systemd-run`: {0}. Run `agent-box doctor` to inspect your environment."
    )]
    SpawnFailed(String),
}

/// Builds the argument list passed to `systemd-run`.
pub fn build_systemd_run_args(
    unit: &str,
    policy: &EffectivePolicy,
    systemd_major: Option<u32>,
    cmd: &[String],
) -> Vec<String> {
    let mut args = vec![
        "--user".to_string(),
        "--scope".to_string(),
        format!("--unit={unit}"),
        "--quiet".to_string(),
    ];

    if systemd_major.is_some_and(|v| v >= 256) {
        args.push("--expand-environment=no".to_string());
    }

    args.push("-p".to_string());
    args.push(format!("MemoryMax={}", policy.memory_max_bytes));
    args.push("-p".to_string());
    args.push(format!("MemorySwapMax={}", policy.memory_swap_max_bytes));

    if let Some(high) = policy.memory_high_bytes {
        args.push("-p".to_string());
        args.push(format!("MemoryHigh={high}"));
    }

    args.push("-p".to_string());
    args.push(format!("TasksMax={}", policy.tasks_max));

    if let Some(ref cpu) = policy.cpu_quota {
        args.push("-p".to_string());
        args.push(format!("CPUQuota={cpu}"));
    }

    args.push("-p".to_string());
    args.push(format!("OOMPolicy={}", policy.oom_policy.as_str()));

    args.push("--".to_string());
    args.extend(cmd.iter().cloned());
    args
}

/// RAII guard that snapshots TTY `termios` on stdin and restores it on drop.
pub struct TermiosGuard {
    fd: i32,
    saved: Option<libc::termios>,
}

impl TermiosGuard {
    /// Captures `termios` for the given file descriptor if it refers to a TTY.
    pub fn capture(fd: i32) -> Self {
        // SAFETY: `isatty` and `tcgetattr` are standard POSIX calls with initialized storage.
        unsafe {
            if libc::isatty(fd) != 1 {
                return Self { fd, saved: None };
            }
            let mut term = std::mem::MaybeUninit::<libc::termios>::uninit();
            if libc::tcgetattr(fd, term.as_mut_ptr()) == 0 {
                Self {
                    fd,
                    saved: Some(term.assume_init()),
                }
            } else {
                Self { fd, saved: None }
            }
        }
    }

    /// Captures stdin (`fd 0`) `termios` if interactive.
    pub fn capture_stdin() -> Self {
        Self::capture(libc::STDIN_FILENO)
    }

    pub fn is_active(&self) -> bool {
        self.saved.is_some()
    }
}

impl Drop for TermiosGuard {
    fn drop(&mut self) {
        if let Some(ref term) = self.saved {
            // SAFETY: `term` was initialized by `tcgetattr` on the same open `fd`.
            unsafe {
                let _ = libc::tcsetattr(self.fd, libc::TCSAFLUSH, term);
            }
        }
    }
}

/// RAII guard that removes the transient metadata JSON file when dropped.
pub struct MetadataGuard {
    path: PathBuf,
}

impl MetadataGuard {
    pub fn write(runtime_dir: &Path, metadata: &SessionMetadata) -> Result<Self, LauncherError> {
        let path = runtime_dir.join(format!("{}.json", metadata.id));
        let json = serde_json::to_vec_pretty(metadata).map_err(|e| LauncherError::MetadataIo {
            path: path.display().to_string(),
            source: io::Error::other(e),
        })?;
        atomic_write_file(&path, &json).map_err(|source| LauncherError::MetadataIo {
            path: path.display().to_string(),
            source,
        })?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for MetadataGuard {
    fn drop(&mut self) {
        match fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => {}
        }
    }
}

fn detect_systemd_major() -> Option<u32> {
    let output = Command::new("systemctl").arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_systemd_major_version(&text)
}

fn collect_existing_ids(runtime_dir: &Path, app_slice_dir: &Path) -> HashSet<String> {
    let mut ids = list_active_scope_ids(app_slice_dir);
    if let Ok(entries) = fs::read_dir(runtime_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                ids.insert(stem.to_string());
            }
        }
    }
    ids
}

/// Launches the wrapped command inside a guarded `systemd --user --scope` and returns its exit code.
pub fn run_session(
    explicit_name: Option<&str>,
    policy: &EffectivePolicy,
    cmd: &[String],
    runtime_dir: &Path,
    app_slice_dir: &Path,
) -> Result<i32, LauncherError> {
    if cmd.is_empty() {
        return Err(LauncherError::EmptyCommand);
    }

    let cwd_path = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let existing = collect_existing_ids(runtime_dir, app_slice_dir);
    let (id, unit) = resolve_session_identity(explicit_name, &cwd_path, &existing)?;

    let systemd_major = detect_systemd_major();
    let args = build_systemd_run_args(&unit, policy, systemd_major, cmd);

    let _termios_guard = TermiosGuard::capture_stdin();

    let mut child = Command::new("systemd-run")
        .args(&args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| LauncherError::SpawnFailed(e.to_string()))?;

    let root_pid = child.id();
    let metadata = SessionMetadata {
        id,
        unit,
        cwd: cwd_path.display().to_string(),
        cmd: cmd.join(" "),
        root_pid,
        created_at: now_rfc3339(),
        warn_ratio: policy.warn_ratio,
    };
    let _meta_guard = MetadataGuard::write(runtime_dir, &metadata)?;

    // Let foreground interactive children (e.g. bash/claude/vim) handle Ctrl+C
    // without terminating the supervising `agent-box` waiter prematurely.
    // SAFETY: `signal(SIGINT, SIG_IGN)` is POSIX-standard; `child` already spawned with original disposition.
    let prev_sigint = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    let status = child.wait();
    unsafe {
        libc::signal(libc::SIGINT, prev_sigint);
    }

    let status = status.map_err(|e| LauncherError::SpawnFailed(e.to_string()))?;
    if let Some(code) = status.code() {
        Ok(code)
    } else if let Some(sig) = status.signal() {
        Ok(128 + sig)
    } else {
        Ok(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::OomPolicy;
    use tempfile::TempDir;

    /// Spec: T-RUN-001
    #[test]
    fn t_run_001_default_systemd_run_args() {
        let policy = EffectivePolicy::default();
        let cmd = vec!["claude".to_string(), "--help".to_string()];
        let args = build_systemd_run_args("agent-box-demo.scope", &policy, Some(257), &cmd);

        assert_eq!(args[0], "--user");
        assert_eq!(args[1], "--scope");
        assert_eq!(args[2], "--unit=agent-box-demo.scope");
        assert_eq!(args[3], "--quiet");
        assert!(args.contains(&"--expand-environment=no".to_string()));
        assert!(args.contains(&format!("MemoryMax={}", policy.memory_max_bytes)));
        assert!(args.contains(&"MemorySwapMax=0".to_string()));
        assert!(args.contains(&"OOMPolicy=continue".to_string()));
        assert!(args.contains(&"TasksMax=256".to_string()));
        assert!(!args.iter().any(|a| a.starts_with("MemoryHigh=")));

        let tail = &args[args.len() - 3..];
        assert_eq!(tail, &["--", "claude", "--help"]);
    }

    /// Spec: T-RUN-002
    #[test]
    fn t_run_002_legacy_systemd_compat_and_optional_guardrails() {
        let policy = EffectivePolicy {
            memory_max_bytes: 4 * 1024_u64.pow(3),
            memory_swap_max_bytes: 0,
            memory_high_bytes: Some(2 * 1024_u64.pow(3)),
            oom_policy: OomPolicy::Kill,
            tasks_max: 128,
            cpu_quota: Some("200%".to_string()),
            warn_ratio: 0.75,
        };
        let cmd = vec!["codex".to_string()];
        let args = build_systemd_run_args("agent-box-leg.scope", &policy, Some(252), &cmd);

        assert!(!args.contains(&"--expand-environment=no".to_string()));
        assert!(args.contains(&format!("MemoryHigh={}", 2 * 1024_u64.pow(3))));
        assert!(args.contains(&"CPUQuota=200%".to_string()));
        assert!(args.contains(&"OOMPolicy=kill".to_string()));
    }

    /// Spec: T-RUN-003
    #[test]
    fn t_run_003_atomic_metadata_write_and_drop_cleanup() {
        let dir = TempDir::new().unwrap();
        let meta = SessionMetadata {
            id: "api-1234".to_string(),
            unit: "agent-box-api-1234.scope".to_string(),
            cwd: "/tmp/api".to_string(),
            cmd: "claude".to_string(),
            root_pid: 4242,
            created_at: "2026-12-06T18:00:00+08:00".to_string(),
            warn_ratio: 0.75,
        };

        let meta_path = {
            let guard = MetadataGuard::write(dir.path(), &meta).unwrap();
            let path = guard.path().to_path_buf();
            assert!(path.exists());
            let loaded: SessionMetadata =
                serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(loaded, meta);
            path
        };

        assert!(!meta_path.exists());
    }

    /// Spec: T-RUN-004
    #[test]
    fn t_run_004_non_tty_termios_guard_is_safe_noop() {
        let pipe = tempfile::tempfile().unwrap();
        use std::os::unix::io::AsRawFd;
        let guard = TermiosGuard::capture(pipe.as_raw_fd());
        assert!(!guard.is_active());
        drop(guard);
    }
}
