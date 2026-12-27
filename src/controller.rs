use std::fs;
use std::io;
use std::path::Path;
#[cfg(unix)]
use std::process::Command;

use thiserror::Error;

use crate::collector::{CollectorPaths, read_scope_pids};
use crate::config::validate_session_name;
use crate::launcher::SessionMetadata;
use crate::paths::{UNIT_PREFIX, UNIT_SUFFIX, WIN_JOB_PREFIX, id_from_unit_name, unit_name_for_id};
use crate::platform::SignalMode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KillOutcome {
    FullTeardown {
        unit: String,
    },
    ChildrenSwept {
        signaled_pids: Vec<u32>,
        mode: SignalMode,
    },
    PidSignaled {
        pid: u32,
        mode: SignalMode,
    },
}

#[derive(Debug, Error)]
pub enum ControllerError {
    #[error("invalid session target `{0}`")]
    InvalidTarget(String),
    #[error("session `{0}` not found in active scopes or runtime metadata")]
    SessionNotFound(String),
    #[error("pid {pid} does not belong to session `{session_id}`")]
    PidNotInSession { pid: u32, session_id: String },
    #[error(
        "cannot perform --children-only: root_pid for `{0}` is unknown or no longer alive; use full teardown instead"
    )]
    RootPidUnavailable(String),
    #[error("failed to execute `{cmd}`: {detail}")]
    CommandFailed { cmd: String, detail: String },
    #[error("failed to signal pid {pid}: {source}")]
    SignalFailed {
        pid: u32,
        #[source]
        source: io::Error,
    },
    #[error("I/O error on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: io::Error,
    },
}

pub trait SystemctlRunner {
    fn stop_unit(&self, unit: &str) -> Result<(), ControllerError>;
}

#[cfg(unix)]
pub struct RealSystemctlRunner;

#[cfg(unix)]
impl SystemctlRunner for RealSystemctlRunner {
    fn stop_unit(&self, unit: &str) -> Result<(), ControllerError> {
        let output = Command::new("systemctl")
            .args(["--user", "stop", unit])
            .output()
            .map_err(|e| ControllerError::CommandFailed {
                cmd: format!("systemctl --user stop {unit}"),
                detail: e.to_string(),
            })?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(ControllerError::CommandFailed {
                cmd: format!("systemctl --user stop {unit}"),
                detail: if err.is_empty() {
                    format!("exit status {}", output.status)
                } else {
                    err
                },
            });
        }
        Ok(())
    }
}

pub trait SignalSender {
    fn send_signal(&self, pid: u32, mode: SignalMode) -> Result<(), ControllerError>;
}

#[cfg(unix)]
pub struct RealSignalSender;

#[cfg(unix)]
impl SignalSender for RealSignalSender {
    fn send_signal(&self, pid: u32, mode: SignalMode) -> Result<(), ControllerError> {
        let sig = mode.to_libc_signal();
        // SAFETY: `kill` with positive `pid` and standard POSIX signal number.
        let rc = unsafe { libc::kill(pid as libc::pid_t, sig) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            // Process exited concurrently; treat as already terminated.
            return Ok(());
        }
        Err(ControllerError::SignalFailed { pid, source: err })
    }
}

#[cfg(target_os = "windows")]
pub struct WindowsJobRunner;

#[cfg(target_os = "windows")]
impl SystemctlRunner for WindowsJobRunner {
    fn stop_unit(&self, unit: &str) -> Result<(), ControllerError> {
        crate::platform::windows::terminate_windows_job(unit).map_err(|detail| {
            ControllerError::CommandFailed {
                cmd: format!("TerminateJobObject({unit})"),
                detail,
            }
        })
    }
}

#[cfg(target_os = "windows")]
pub struct WindowsSignalSender;

#[cfg(target_os = "windows")]
impl SignalSender for WindowsSignalSender {
    fn send_signal(&self, pid: u32, mode: SignalMode) -> Result<(), ControllerError> {
        crate::platform::windows::signal_windows_pid(pid, mode)
            .map_err(|source| ControllerError::SignalFailed { pid, source })
    }
}

/// Normalizes `<id>`, `agent-box-<id>.scope`, or `Local\agent-box-<id>` into `(id, platform_unit)`.
pub fn normalize_session_target(raw: &str) -> Result<(String, String), ControllerError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ControllerError::InvalidTarget(raw.to_string()));
    }
    let id = if let Some(inner) = id_from_unit_name(trimmed) {
        inner
    } else if trimmed.starts_with(UNIT_PREFIX)
        || trimmed.ends_with(UNIT_SUFFIX)
        || trimmed.starts_with(WIN_JOB_PREFIX)
    {
        return Err(ControllerError::InvalidTarget(raw.to_string()));
    } else {
        trimmed
    };

    validate_session_name(id).map_err(|_| ControllerError::InvalidTarget(raw.to_string()))?;
    Ok((id.to_string(), unit_name_for_id(id)))
}

/// Resolves `(id, unit)` and verifies the session exists in OS state or runtime metadata.
pub fn resolve_existing_session(
    raw: &str,
    paths: &CollectorPaths,
) -> Result<(String, String), ControllerError> {
    let (id, unit) = normalize_session_target(raw)?;
    let scope_exists = paths.app_slice_dir.join(&unit).is_dir();
    let meta_exists = paths.runtime_dir.join(format!("{id}.json")).is_file();
    #[cfg(target_os = "windows")]
    let job_exists = crate::platform::windows::windows_job_exists(&unit);
    #[cfg(not(target_os = "windows"))]
    let job_exists = false;
    if !scope_exists && !meta_exists && !job_exists {
        return Err(ControllerError::SessionNotFound(id));
    }
    Ok((id, unit))
}

/// Filters active PIDs to child/orphan descendants (`pid != root_pid`).
pub fn select_children_pids(
    active_pids: &[u32],
    root_pid: Option<u32>,
    session_id: &str,
) -> Result<Vec<u32>, ControllerError> {
    let Some(root) = root_pid else {
        return Err(ControllerError::RootPidUnavailable(session_id.to_string()));
    };
    if !active_pids.contains(&root) {
        return Err(ControllerError::RootPidUnavailable(session_id.to_string()));
    }
    Ok(active_pids.iter().copied().filter(|&p| p != root).collect())
}

fn read_root_pid(runtime_dir: &Path, id: &str) -> Option<u32> {
    let meta_path = runtime_dir.join(format!("{id}.json"));
    let text = fs::read_to_string(meta_path).ok()?;
    let meta: SessionMetadata = serde_json::from_str(&text).ok()?;
    Some(meta.root_pid)
}

/// Executes full session teardown or children-only sweep using injected runners.
pub fn kill_session_with(
    target: &str,
    children_only: bool,
    force: bool,
    paths: &CollectorPaths,
    systemctl: &dyn SystemctlRunner,
    signaler: &dyn SignalSender,
) -> Result<KillOutcome, ControllerError> {
    let (id, unit) = resolve_existing_session(target, paths)?;
    let scope_dir = paths.app_slice_dir.join(&unit);

    if children_only {
        if !scope_dir.is_dir() {
            return Err(ControllerError::SessionNotFound(id));
        }
        let active_pids = read_scope_pids(&scope_dir).map_err(|source| ControllerError::Io {
            path: scope_dir.join("cgroup.procs").display().to_string(),
            source,
        })?;
        let root_pid = read_root_pid(&paths.runtime_dir, &id);
        let child_pids = select_children_pids(&active_pids, root_pid, &id)?;
        let mode = if force {
            SignalMode::Force
        } else {
            SignalMode::Graceful
        };
        for &pid in &child_pids {
            signaler.send_signal(pid, mode)?;
        }
        return Ok(KillOutcome::ChildrenSwept {
            signaled_pids: child_pids,
            mode,
        });
    }

    systemctl.stop_unit(&unit)?;
    let meta_path = paths.runtime_dir.join(format!("{id}.json"));
    match fs::remove_file(&meta_path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(ControllerError::Io {
                path: meta_path.display().to_string(),
                source,
            });
        }
    }

    Ok(KillOutcome::FullTeardown { unit })
}

/// Signals a single PID after verifying membership inside the target session's `cgroup.procs`.
pub fn kill_single_pid_with(
    target: &str,
    pid: u32,
    force: bool,
    paths: &CollectorPaths,
    signaler: &dyn SignalSender,
) -> Result<KillOutcome, ControllerError> {
    let (id, unit) = resolve_existing_session(target, paths)?;
    let scope_dir = paths.app_slice_dir.join(&unit);
    if !scope_dir.is_dir() {
        return Err(ControllerError::SessionNotFound(id));
    }
    let active_pids = read_scope_pids(&scope_dir).map_err(|source| ControllerError::Io {
        path: scope_dir.join("cgroup.procs").display().to_string(),
        source,
    })?;
    if !active_pids.contains(&pid) {
        return Err(ControllerError::PidNotInSession {
            pid,
            session_id: id,
        });
    }
    let mode = if force {
        SignalMode::Force
    } else {
        SignalMode::Graceful
    };
    signaler.send_signal(pid, mode)?;
    Ok(KillOutcome::PidSignaled { pid, mode })
}

/// Executes full teardown or children-only sweep using the active OS backend.
pub fn kill_host_session(
    target: &str,
    children_only: bool,
    force: bool,
    paths: &CollectorPaths,
) -> Result<KillOutcome, ControllerError> {
    #[cfg(target_os = "windows")]
    {
        let (id, unit) = resolve_existing_session(target, paths)?;
        let runner = WindowsJobRunner;
        let signaler = WindowsSignalSender;

        if children_only {
            let active_pids = crate::platform::windows::list_windows_job_pids(&unit)
                .map_err(|_| ControllerError::SessionNotFound(id.clone()))?;
            let root_pid = read_root_pid(&paths.runtime_dir, &id);
            let child_pids = select_children_pids(&active_pids, root_pid, &id)?;
            let mode = if force {
                SignalMode::Force
            } else {
                SignalMode::Graceful
            };
            for &pid in &child_pids {
                signaler.send_signal(pid, mode)?;
            }
            return Ok(KillOutcome::ChildrenSwept {
                signaled_pids: child_pids,
                mode,
            });
        }

        runner.stop_unit(&unit)?;
        let meta_path = paths.runtime_dir.join(format!("{id}.json"));
        match fs::remove_file(&meta_path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(ControllerError::Io {
                    path: meta_path.display().to_string(),
                    source,
                });
            }
        }
        Ok(KillOutcome::FullTeardown { unit })
    }
    #[cfg(not(target_os = "windows"))]
    {
        let systemctl = RealSystemctlRunner;
        let signaler = RealSignalSender;
        kill_session_with(target, children_only, force, paths, &systemctl, &signaler)
    }
}

/// Signals a single PID within a session using the active OS backend.
pub fn kill_host_single_pid(
    target: &str,
    pid: u32,
    force: bool,
    paths: &CollectorPaths,
) -> Result<KillOutcome, ControllerError> {
    #[cfg(target_os = "windows")]
    {
        let (id, unit) = resolve_existing_session(target, paths)?;
        let active_pids = crate::platform::windows::list_windows_job_pids(&unit)
            .map_err(|_| ControllerError::SessionNotFound(id.clone()))?;
        if !active_pids.contains(&pid) {
            return Err(ControllerError::PidNotInSession {
                pid,
                session_id: id,
            });
        }
        let mode = if force {
            SignalMode::Force
        } else {
            SignalMode::Graceful
        };
        let signaler = WindowsSignalSender;
        signaler.send_signal(pid, mode)?;
        Ok(KillOutcome::PidSignaled { pid, mode })
    }
    #[cfg(not(target_os = "windows"))]
    {
        let signaler = RealSignalSender;
        kill_single_pid_with(target, pid, force, paths, &signaler)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use tempfile::TempDir;

    #[derive(Default)]
    struct MockSystemctl {
        stopped: RefCell<Vec<String>>,
    }

    impl SystemctlRunner for MockSystemctl {
        fn stop_unit(&self, unit: &str) -> Result<(), ControllerError> {
            self.stopped.borrow_mut().push(unit.to_string());
            Ok(())
        }
    }

    #[derive(Default)]
    struct MockSignaler {
        sent: RefCell<Vec<(u32, SignalMode)>>,
    }

    impl SignalSender for MockSignaler {
        fn send_signal(&self, pid: u32, mode: SignalMode) -> Result<(), ControllerError> {
            self.sent.borrow_mut().push((pid, mode));
            Ok(())
        }
    }

    fn make_paths_with_session(
        id: &str,
        procs: &[u32],
        root_pid: u32,
    ) -> (TempDir, CollectorPaths) {
        let tmp = TempDir::new().unwrap();
        let app_slice_dir = tmp.path().join("cgroup");
        let runtime_dir = tmp.path().join("runtime");
        let unit = unit_name_for_id(id);
        let scope_dir = if cfg!(target_os = "windows") {
            app_slice_dir.join(format!("agent-box-{id}.scope"))
        } else {
            app_slice_dir.join(&unit)
        };
        fs::create_dir_all(&scope_dir).unwrap();
        fs::create_dir_all(&runtime_dir).unwrap();
        fs::write(
            scope_dir.join("cgroup.procs"),
            procs
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();
        let meta = SessionMetadata {
            id: id.to_string(),
            unit,
            cwd: "/tmp".to_string(),
            cmd: "claude".to_string(),
            root_pid,
            created_at: "2026-12-06T18:00:00+08:00".to_string(),
            warn_ratio: 0.75,
            memory_max_bytes: None,
            tasks_max: None,
            oom_kills: 0,
        };
        fs::write(
            runtime_dir.join(format!("{id}.json")),
            serde_json::to_vec(&meta).unwrap(),
        )
        .unwrap();
        let paths = CollectorPaths {
            app_slice_dir,
            proc_root: tmp.path().join("proc"),
            runtime_dir,
        };
        (tmp, paths)
    }

    /// Spec: T-CTL-001
    #[test]
    fn t_ctl_001_session_target_normalization_and_not_found() {
        let (_tmp, paths) = make_paths_with_session("api-1234", &[100], 100);

        let (id1, unit1) = resolve_existing_session("api-1234", &paths).unwrap();
        let (id2, unit2) = resolve_existing_session("agent-box-api-1234.scope", &paths).unwrap();
        let expected_unit = unit_name_for_id("api-1234");
        assert_eq!((id1, unit1), ("api-1234".into(), expected_unit.clone()));
        assert_eq!((id2, unit2), ("api-1234".into(), expected_unit));

        assert!(matches!(
            resolve_existing_session("missing", &paths),
            Err(ControllerError::SessionNotFound(_))
        ));
    }

    /// Spec: T-CTL-002
    #[test]
    fn t_ctl_002_children_only_pid_filtering_and_signals() {
        let (_tmp, paths) = make_paths_with_session("api-1234", &[100, 101, 102], 100);
        // Ensure fake cgroup scope dir exists under the platform unit name on Windows mocks.
        let unit = unit_name_for_id("api-1234");
        if cfg!(target_os = "windows") {
            let win_mock = paths.app_slice_dir.join(&unit);
            // Note: paths containing `\` create nested dirs on Windows; copy cgroup.procs there.
            let _ = fs::create_dir_all(&win_mock);
            let _ = fs::copy(
                paths
                    .app_slice_dir
                    .join("agent-box-api-1234.scope")
                    .join("cgroup.procs"),
                win_mock.join("cgroup.procs"),
            );
        }
        let systemctl = MockSystemctl::default();

        let sig_term = MockSignaler::default();
        let out_term =
            kill_session_with("api-1234", true, false, &paths, &systemctl, &sig_term).unwrap();
        assert_eq!(
            out_term,
            KillOutcome::ChildrenSwept {
                signaled_pids: vec![101, 102],
                mode: SignalMode::Graceful,
            }
        );
        assert_eq!(
            &*sig_term.sent.borrow(),
            &[(101, SignalMode::Graceful), (102, SignalMode::Graceful)]
        );
        assert!(paths.runtime_dir.join("api-1234.json").exists());

        let sig_kill = MockSignaler::default();
        let out_kill =
            kill_session_with("api-1234", true, true, &paths, &systemctl, &sig_kill).unwrap();
        assert_eq!(
            out_kill,
            KillOutcome::ChildrenSwept {
                signaled_pids: vec![101, 102],
                mode: SignalMode::Force,
            }
        );
        assert_eq!(
            &*sig_kill.sent.borrow(),
            &[(101, SignalMode::Force), (102, SignalMode::Force)]
        );
    }

    /// Spec: T-CTL-003
    #[test]
    fn t_ctl_003_full_teardown_invokes_systemctl_and_cleans_metadata() {
        let (_tmp, paths) = make_paths_with_session("api-1234", &[100, 101], 100);
        let systemctl = MockSystemctl::default();
        let signaler = MockSignaler::default();
        let expected_unit = unit_name_for_id("api-1234");

        let outcome =
            kill_session_with("api-1234", false, false, &paths, &systemctl, &signaler).unwrap();
        assert_eq!(
            outcome,
            KillOutcome::FullTeardown {
                unit: expected_unit.clone()
            }
        );
        assert_eq!(&*systemctl.stopped.borrow(), &[expected_unit]);
        assert!(!paths.runtime_dir.join("api-1234.json").exists());
    }

    /// Spec: T-CTL-004
    #[test]
    fn t_ctl_004_single_pid_membership_guard_and_signal_escalation() {
        let (_tmp, paths) = make_paths_with_session("api-1234", &[100, 101], 100);
        let unit = unit_name_for_id("api-1234");
        if cfg!(target_os = "windows") {
            let win_mock = paths.app_slice_dir.join(&unit);
            let _ = fs::create_dir_all(&win_mock);
            let _ = fs::copy(
                paths
                    .app_slice_dir
                    .join("agent-box-api-1234.scope")
                    .join("cgroup.procs"),
                win_mock.join("cgroup.procs"),
            );
        }

        let sig_term = MockSignaler::default();
        let out_term = kill_single_pid_with("api-1234", 101, false, &paths, &sig_term).unwrap();
        assert_eq!(
            out_term,
            KillOutcome::PidSignaled {
                pid: 101,
                mode: SignalMode::Graceful,
            }
        );
        assert_eq!(&*sig_term.sent.borrow(), &[(101, SignalMode::Graceful)]);

        let sig_kill = MockSignaler::default();
        let out_kill = kill_single_pid_with("api-1234", 101, true, &paths, &sig_kill).unwrap();
        assert_eq!(
            out_kill,
            KillOutcome::PidSignaled {
                pid: 101,
                mode: SignalMode::Force,
            }
        );
        assert_eq!(&*sig_kill.sent.borrow(), &[(101, SignalMode::Force)]);

        let err = kill_single_pid_with("api-1234", 999, false, &paths, &sig_kill).unwrap_err();
        assert!(matches!(
            err,
            ControllerError::PidNotInSession { pid: 999, .. }
        ));
    }

    /// Spec: T-CTL-005
    #[test]
    fn t_ctl_005_cross_platform_target_normalization_and_signal_modes() {
        let expected = unit_name_for_id("api-1");
        assert_eq!(
            normalize_session_target("api-1").unwrap(),
            ("api-1".to_string(), expected.clone())
        );
        assert_eq!(
            normalize_session_target("agent-box-api-1.scope").unwrap(),
            ("api-1".to_string(), expected.clone())
        );
        assert_eq!(
            normalize_session_target("Local\\agent-box-api-1").unwrap(),
            ("api-1".to_string(), expected)
        );
        assert!(normalize_session_target("").is_err());
        assert!(normalize_session_target("agent-box-.scope").is_err());
        assert!(normalize_session_target("Local\\agent-box-").is_err());
        assert!(!SignalMode::Graceful.display_name().is_empty());
        assert!(!SignalMode::Force.display_name().is_empty());
    }
}
