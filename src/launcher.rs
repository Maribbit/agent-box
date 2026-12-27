use std::collections::HashSet;
use std::fs;
use std::io;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;
#[cfg(any(unix, target_os = "windows"))]
use std::process::Stdio;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::collector::{list_active_scope_ids, read_scope_pids};
use crate::config::{EffectivePolicy, NestedPolicy, resolve_session_identity};
#[cfg(unix)]
use crate::doctor::parse_systemd_major_version;
use crate::paths::{atomic_write_file, id_from_unit_name, now_rfc3339};

pub const ENV_AGENT_BOX_SESSION: &str = "AGENT_BOX_SESSION";
pub const ENV_AGENT_BOX_DEPTH: &str = "AGENT_BOX_DEPTH";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMetadata {
    pub id: String,
    pub unit: String,
    pub cwd: String,
    pub cmd: String,
    pub root_pid: u32,
    pub created_at: String,
    pub warn_ratio: f64,
    #[serde(default)]
    pub memory_max_bytes: Option<u64>,
    #[serde(default)]
    pub tasks_max: Option<u64>,
    #[serde(default)]
    pub oom_kills: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NestingAction {
    LaunchGuarded,
    Passthrough { enclosing_id: String },
}

#[derive(Debug, Error)]
pub enum LauncherError {
    #[error("command cannot be empty")]
    EmptyCommand,
    #[error(transparent)]
    Config(#[from] crate::config::ConfigError),
    #[error(
        "nested `agent-box run` denied (already inside session `{enclosing_id}`; use `--nested passthrough` to execute inside the enclosing boundary)"
    )]
    NestedSessionDenied { enclosing_id: String },
    #[error("failed to write runtime metadata in {path}: {source}")]
    MetadataIo {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "failed to launch guarded session: {0}. Run `agent-box doctor` to inspect your environment."
    )]
    SpawnFailed(String),
}

/// Parses an enclosing `agent-box-<id>.scope` session ID from Linux `/proc/self/cgroup`.
pub fn parse_agent_box_scope_from_proc_cgroup(content: &str) -> Option<String> {
    for line in content.lines() {
        // cgroup v2 format: `0::/user.slice/.../app.slice/agent-box-<id>.scope`
        let path_part = line.rsplit(':').next().unwrap_or("");
        for segment in path_part.split('/') {
            if let Some(id) = id_from_unit_name(segment) {
                return Some(id.to_string());
            }
        }
    }
    None
}

/// Combines environment and kernel-level nesting signals into an enclosing session ID, if any.
pub fn detect_nesting_from_signals(
    env_session: Option<&str>,
    env_depth: Option<&str>,
    os_session: Option<&str>,
) -> Option<String> {
    if let Some(os_id) = os_session.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(os_id.to_string());
    }
    if let Some(env_id) = env_session.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(env_id.to_string());
    }
    if let Some(depth) = env_depth.and_then(|d| d.trim().parse::<u32>().ok())
        && depth > 0
    {
        return Some("active-session".to_string());
    }
    None
}

/// Evaluates whether a launch should create a new boundary, pass through, or deny.
pub fn evaluate_nesting_action(
    enclosing: Option<String>,
    policy: NestedPolicy,
) -> Result<NestingAction, LauncherError> {
    match (enclosing, policy) {
        (None, _) => Ok(NestingAction::LaunchGuarded),
        (Some(enclosing_id), NestedPolicy::Passthrough) => {
            Ok(NestingAction::Passthrough { enclosing_id })
        }
        (Some(enclosing_id), NestedPolicy::Deny) => {
            Err(LauncherError::NestedSessionDenied { enclosing_id })
        }
    }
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

/// RAII guard that snapshots TTY `termios` on stdin and restores it on drop (Unix only).
#[cfg(unix)]
pub struct TermiosGuard {
    fd: i32,
    saved: Option<libc::termios>,
}

#[cfg(unix)]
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

#[cfg(unix)]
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

/// RAII guard enforcing unified exit cleanup on cgroup-backed scopes:
/// if the scope still contains lingering orphan PIDs when dropped, invokes `stop_fn(unit)`.
pub struct ScopeCleanupGuard<F: FnMut(&str)> {
    scope_dir: PathBuf,
    unit: String,
    stop_fn: F,
    armed: bool,
}

impl<F: FnMut(&str)> ScopeCleanupGuard<F> {
    pub fn new(scope_dir: PathBuf, unit: String, stop_fn: F) -> Self {
        Self {
            scope_dir,
            unit,
            stop_fn,
            armed: true,
        }
    }

    /// Runs cleanup immediately (if lingering PIDs remain) and disarms drop execution.
    pub fn cleanup_now(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        if let Ok(pids) = read_scope_pids(&self.scope_dir)
            && !pids.is_empty()
        {
            (self.stop_fn)(&self.unit);
        }
    }
}

impl<F: FnMut(&str)> Drop for ScopeCleanupGuard<F> {
    fn drop(&mut self) {
        self.cleanup_now();
    }
}

#[cfg(unix)]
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

fn detect_host_nesting(runtime_dir: &Path) -> Option<String> {
    let env_session = std::env::var(ENV_AGENT_BOX_SESSION).ok();
    let env_depth = std::env::var(ENV_AGENT_BOX_DEPTH).ok();
    #[cfg(target_os = "windows")]
    let os_session = crate::platform::windows::detect_windows_job_nesting(runtime_dir);
    #[cfg(unix)]
    let os_session = {
        let _ = runtime_dir;
        crate::platform::linux::detect_os_nesting()
    };
    #[cfg(not(any(unix, target_os = "windows")))]
    let os_session: Option<String> = {
        let _ = runtime_dir;
        None
    };
    detect_nesting_from_signals(
        env_session.as_deref(),
        env_depth.as_deref(),
        os_session.as_deref(),
    )
}

fn exit_status_to_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    if let Some(sig) = status.signal() {
        return 128 + sig;
    }
    1
}

fn run_passthrough(enclosing_id: &str, cmd: &[String]) -> Result<i32, LauncherError> {
    eprintln!(
        "[agent-box] already inside session `{enclosing_id}`; running command directly without nesting"
    );
    let next_depth = std::env::var(ENV_AGENT_BOX_DEPTH)
        .ok()
        .and_then(|d| d.parse::<u32>().ok())
        .unwrap_or(1)
        .saturating_add(1);

    #[cfg(unix)]
    let _termios_guard = TermiosGuard::capture_stdin();
    #[cfg(target_os = "windows")]
    let _console_guard = crate::platform::windows::ConsoleModeGuard::capture_stdio();

    let mut command = std::process::Command::new(&cmd[0]);
    command
        .args(&cmd[1..])
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .env(ENV_AGENT_BOX_SESSION, enclosing_id)
        .env(ENV_AGENT_BOX_DEPTH, next_depth.to_string());

    let mut child = command
        .spawn()
        .map_err(|e| LauncherError::SpawnFailed(e.to_string()))?;

    #[cfg(unix)]
    let status = {
        // SAFETY: `signal(SIGINT, SIG_IGN)` is POSIX-standard; child already inherited original disposition.
        let prev_sigint = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
        let res = child.wait();
        unsafe {
            libc::signal(libc::SIGINT, prev_sigint);
        }
        res
    };
    #[cfg(target_os = "windows")]
    let status = {
        let _ctrl_guard = crate::platform::windows::CtrlHandlerGuard::ignore_ctrl_c();
        child.wait()
    };

    let status = status.map_err(|e| LauncherError::SpawnFailed(e.to_string()))?;
    Ok(exit_status_to_code(status))
}

/// Launches the wrapped command inside a guarded session boundary and returns its exit code.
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

    let enclosing = detect_host_nesting(runtime_dir);
    if let NestingAction::Passthrough { enclosing_id } =
        evaluate_nesting_action(enclosing, policy.nested_policy)?
    {
        return run_passthrough(&enclosing_id, cmd);
    }

    let cwd_path = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let existing = collect_existing_ids(runtime_dir, app_slice_dir);
    let (id, unit) = resolve_session_identity(explicit_name, &cwd_path, &existing)?;

    #[cfg(target_os = "windows")]
    {
        let guarded = crate::platform::windows::create_guarded_job(&unit, policy)
            .map_err(LauncherError::SpawnFailed)?;
        let _console_guard = crate::platform::windows::ConsoleModeGuard::capture_stdio();

        let env_vars = vec![
            (ENV_AGENT_BOX_SESSION, id.clone()),
            (ENV_AGENT_BOX_DEPTH, "1".to_string()),
        ];
        let mut child = crate::platform::windows::spawn_in_job(&guarded.job, cmd, &env_vars)
            .map_err(LauncherError::SpawnFailed)?;

        let root_pid = child.id();
        let metadata = SessionMetadata {
            id: id.clone(),
            unit: unit.clone(),
            cwd: cwd_path.display().to_string(),
            cmd: cmd.join(" "),
            root_pid,
            created_at: now_rfc3339(),
            warn_ratio: policy.warn_ratio,
            memory_max_bytes: Some(policy.memory_max_bytes),
            tasks_max: Some(policy.tasks_max),
            oom_kills: 0,
        };
        let meta_guard = MetadataGuard::write(runtime_dir, &metadata)?;
        let mut iocp_monitor = crate::platform::windows::IocpMonitor::start(
            guarded.job.raw(),
            guarded.iocp.raw(),
            policy.oom_policy,
            meta_guard.path().to_path_buf(),
            metadata,
        );

        // Install Ctrl+C ignore AFTER spawn so child receives Ctrl+C normally.
        let status = {
            let _ctrl_guard = crate::platform::windows::CtrlHandlerGuard::ignore_ctrl_c();
            child.wait()
        };

        iocp_monitor.shutdown();
        drop(meta_guard);
        // Dropping `guarded.job` closes the handle and triggers `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
        drop(guarded);

        let status = status.map_err(|e| LauncherError::SpawnFailed(e.to_string()))?;
        Ok(exit_status_to_code(status))
    }

    #[cfg(unix)]
    {
        let systemd_major = detect_systemd_major();
        let args = build_systemd_run_args(&unit, policy, systemd_major, cmd);

        let _termios_guard = TermiosGuard::capture_stdin();

        let mut child = Command::new("systemd-run")
            .args(&args)
            .env(ENV_AGENT_BOX_SESSION, &id)
            .env(ENV_AGENT_BOX_DEPTH, "1")
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| LauncherError::SpawnFailed(e.to_string()))?;

        let scope_dir = app_slice_dir.join(&unit);
        let mut cleanup_guard = ScopeCleanupGuard::new(scope_dir, unit.clone(), |u| {
            let _ = Command::new("systemctl")
                .args(["--user", "stop", u])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        });

        let root_pid = child.id();
        let metadata = SessionMetadata {
            id,
            unit,
            cwd: cwd_path.display().to_string(),
            cmd: cmd.join(" "),
            root_pid,
            created_at: now_rfc3339(),
            warn_ratio: policy.warn_ratio,
            memory_max_bytes: Some(policy.memory_max_bytes),
            tasks_max: Some(policy.tasks_max),
            oom_kills: 0,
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

        // Unified exit auto-cleanup: tear down lingering orphans if any remain in the scope.
        cleanup_guard.cleanup_now();

        let status = status.map_err(|e| LauncherError::SpawnFailed(e.to_string()))?;
        Ok(exit_status_to_code(status))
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
            nested_policy: NestedPolicy::Passthrough,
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
            memory_max_bytes: Some(4 * 1024_u64.pow(3)),
            tasks_max: Some(256),
            oom_kills: 0,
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
    #[cfg(unix)]
    #[test]
    fn t_run_004_non_tty_termios_guard_is_safe_noop() {
        let pipe = tempfile::tempfile().unwrap();
        use std::os::unix::io::AsRawFd;
        let guard = TermiosGuard::capture(pipe.as_raw_fd());
        assert!(!guard.is_active());
        drop(guard);
    }

    /// Spec: T-RUN-005
    #[test]
    fn t_run_005_nesting_detection_and_policy_decision() {
        let cg = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/agent-box-outer-a1b2.scope\n";
        assert_eq!(
            parse_agent_box_scope_from_proc_cgroup(cg),
            Some("outer-a1b2".to_string())
        );
        assert_eq!(
            parse_agent_box_scope_from_proc_cgroup(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/tmux.scope\n"
            ),
            None
        );

        // OS signal beats cleared env vars
        assert_eq!(
            detect_nesting_from_signals(None, None, Some("outer-a1b2")),
            Some("outer-a1b2".to_string())
        );
        assert_eq!(
            detect_nesting_from_signals(Some("env-sess"), None, None),
            Some("env-sess".to_string())
        );
        assert_eq!(detect_nesting_from_signals(None, None, None), None);

        assert_eq!(
            evaluate_nesting_action(None, NestedPolicy::Deny).unwrap(),
            NestingAction::LaunchGuarded
        );
        assert_eq!(
            evaluate_nesting_action(Some("outer-a1b2".to_string()), NestedPolicy::Passthrough)
                .unwrap(),
            NestingAction::Passthrough {
                enclosing_id: "outer-a1b2".to_string()
            }
        );
        assert!(matches!(
            evaluate_nesting_action(Some("outer-a1b2".to_string()), NestedPolicy::Deny),
            Err(LauncherError::NestedSessionDenied { .. })
        ));
    }

    /// Spec: T-RUN-006
    #[test]
    fn t_run_006_exit_cleanup_guard_tears_down_lingering_scope() {
        let tmp = TempDir::new().unwrap();
        let lingering = tmp.path().join("agent-box-lingering.scope");
        let empty = tmp.path().join("agent-box-empty.scope");
        let missing = tmp.path().join("agent-box-missing.scope");
        fs::create_dir_all(&lingering).unwrap();
        fs::create_dir_all(&empty).unwrap();
        fs::write(lingering.join("cgroup.procs"), "1234\n").unwrap();
        fs::write(empty.join("cgroup.procs"), "\n").unwrap();

        let mut stopped = Vec::new();
        {
            let _g1 =
                ScopeCleanupGuard::new(lingering, "agent-box-lingering.scope".to_string(), |u| {
                    stopped.push(u.to_string())
                });
        }
        {
            let _g2 = ScopeCleanupGuard::new(empty, "agent-box-empty.scope".to_string(), |u| {
                stopped.push(u.to_string())
            });
        }
        {
            let _g3 = ScopeCleanupGuard::new(missing, "agent-box-missing.scope".to_string(), |u| {
                stopped.push(u.to_string())
            });
        }

        assert_eq!(stopped, vec!["agent-box-lingering.scope".to_string()]);
    }

    /// Spec: T-RUN-007
    #[cfg(windows)]
    #[test]
    fn t_run_007_windows_job_object_guardrail_and_exit_cleanup() {
        use crate::platform::windows::{
            ConsoleModeGuard, create_guarded_job, is_process_alive, spawn_in_job,
        };

        let _console_guard = ConsoleModeGuard::capture_stdio();
        let tmp = TempDir::new().unwrap();
        let pid_file = tmp.path().join("grandchild.pid");
        let runtime_dir = tmp.path().join("runtime");
        fs::create_dir_all(&runtime_dir).unwrap();

        let id = format!("runtest-{}", std::process::id());
        let unit = crate::paths::windows_job_name_for_id(&id);
        let policy = EffectivePolicy {
            memory_max_bytes: 256 * 1024 * 1024,
            tasks_max: 32,
            ..EffectivePolicy::default()
        };
        let guarded = create_guarded_job(&unit, &policy).unwrap();

        // Spawn a parent PowerShell process that launches a detached sleeping grandchild,
        // records its PID to disk, and exits immediately while the grandchild tries to linger.
        let ps_script = format!(
            "$p = Start-Process -FilePath 'powershell.exe' -ArgumentList '-NoProfile','-Command','Start-Sleep -Seconds 30' -PassThru; Set-Content -Path '{}' -Value $p.Id",
            pid_file.display().to_string().replace('\'', "''")
        );
        let mut child = spawn_in_job(
            &guarded.job,
            &[
                "powershell.exe".to_string(),
                "-NoProfile".to_string(),
                "-Command".to_string(),
                ps_script,
            ],
            &[(ENV_AGENT_BOX_SESSION, id.clone())],
        )
        .unwrap();

        let status = child.wait().unwrap();
        assert!(status.success());

        let grandchild_pid: u32 = fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(is_process_alive(grandchild_pid));

        // Dropping the Job handle must atomically kill the lingering grandchild (`KILL_ON_JOB_CLOSE`).
        drop(guarded);
        let mut dead = false;
        for _ in 0..40 {
            if !is_process_alive(grandchild_pid) {
                dead = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(dead, "grandchild pid {grandchild_pid} survived Job close!");
    }

    /// Spec: T-RUN-005
    #[test]
    fn t_run_005_nesting_detection_and_policy_decision() {
        let cg = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/agent-box-outer-a1b2.scope\n";
        assert_eq!(
            parse_agent_box_scope_from_proc_cgroup(cg),
            Some("outer-a1b2".to_string())
        );
        assert_eq!(
            parse_agent_box_scope_from_proc_cgroup(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/tmux.scope\n"
            ),
            None
        );

        // OS signal beats cleared env vars
        assert_eq!(
            detect_nesting_from_signals(None, None, Some("outer-a1b2")),
            Some("outer-a1b2".to_string())
        );
        assert_eq!(
            detect_nesting_from_signals(Some("env-sess"), None, None),
            Some("env-sess".to_string())
        );
        assert_eq!(detect_nesting_from_signals(None, None, None), None);

        assert_eq!(
            evaluate_nesting_action(None, NestedPolicy::Deny).unwrap(),
            NestingAction::LaunchGuarded
        );
        assert_eq!(
            evaluate_nesting_action(Some("outer-a1b2".to_string()), NestedPolicy::Passthrough)
                .unwrap(),
            NestingAction::Passthrough {
                enclosing_id: "outer-a1b2".to_string()
            }
        );
        assert!(matches!(
            evaluate_nesting_action(Some("outer-a1b2".to_string()), NestedPolicy::Deny),
            Err(LauncherError::NestedSessionDenied { .. })
        ));
    }

    /// Spec: T-RUN-006
    #[test]
    fn t_run_006_exit_cleanup_guard_tears_down_lingering_scope() {
        let tmp = TempDir::new().unwrap();
        let lingering = tmp.path().join("agent-box-lingering.scope");
        let empty = tmp.path().join("agent-box-empty.scope");
        let missing = tmp.path().join("agent-box-missing.scope");
        fs::create_dir_all(&lingering).unwrap();
        fs::create_dir_all(&empty).unwrap();
        fs::write(lingering.join("cgroup.procs"), "1234\n").unwrap();
        fs::write(empty.join("cgroup.procs"), "\n").unwrap();

        let mut stopped = Vec::new();
        {
            let _g1 = ScopeCleanupGuard::new(
                lingering,
                "agent-box-lingering.scope".to_string(),
                |u| stopped.push(u.to_string()),
            );
        }
        {
            let _g2 = ScopeCleanupGuard::new(empty, "agent-box-empty.scope".to_string(), |u| {
                stopped.push(u.to_string())
            });
        }
        {
            let _g3 =
                ScopeCleanupGuard::new(missing, "agent-box-missing.scope".to_string(), |u| {
                    stopped.push(u.to_string())
                });
        }

        assert_eq!(stopped, vec!["agent-box-lingering.scope".to_string()]);
    }

    /// Spec: T-RUN-007
    #[cfg(windows)]
    #[test]
    fn t_run_007_windows_job_object_guardrail_and_exit_cleanup() {
        use crate::platform::windows::{
            ConsoleModeGuard, create_guarded_job, is_process_alive, spawn_in_job,
        };

        let _console_guard = ConsoleModeGuard::capture_stdio();
        let tmp = TempDir::new().unwrap();
        let pid_file = tmp.path().join("grandchild.pid");
        let runtime_dir = tmp.path().join("runtime");
        fs::create_dir_all(&runtime_dir).unwrap();

        let id = format!("runtest-{}", std::process::id());
        let unit = crate::paths::windows_job_name_for_id(&id);
        let policy = EffectivePolicy {
            memory_max_bytes: 256 * 1024 * 1024,
            tasks_max: 32,
            ..EffectivePolicy::default()
        };
        let guarded = create_guarded_job(&unit, &policy).unwrap();

        // Spawn a parent PowerShell process that launches a detached sleeping grandchild,
        // records its PID to disk, and exits immediately while the grandchild tries to linger.
        let ps_script = format!(
            "$p = Start-Process -FilePath 'powershell.exe' -ArgumentList '-NoProfile','-Command','Start-Sleep -Seconds 30' -PassThru; Set-Content -Path '{}' -Value $p.Id",
            pid_file.display().to_string().replace('\'', "''")
        );
        let mut child = spawn_in_job(
            &guarded.job,
            &[
                "powershell.exe".to_string(),
                "-NoProfile".to_string(),
                "-Command".to_string(),
                ps_script,
            ],
            &[(ENV_AGENT_BOX_SESSION, id.clone())],
        )
        .unwrap();

        let status = child.wait().unwrap();
        assert!(status.success());

        let grandchild_pid: u32 = fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(is_process_alive(grandchild_pid));

        // Dropping the Job handle must atomically kill the lingering grandchild (`KILL_ON_JOB_CLOSE`).
        drop(guarded);
        let mut dead = false;
        for _ in 0..40 {
            if !is_process_alive(grandchild_pid) {
                dead = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(dead, "grandchild pid {grandchild_pid} survived Job close!");
    }
}
