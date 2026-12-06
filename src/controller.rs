use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

use thiserror::Error;

use crate::collector::{CollectorPaths, read_scope_pids};
use crate::config::validate_session_name;
use crate::launcher::SessionMetadata;
use crate::paths::{UNIT_PREFIX, UNIT_SUFFIX, id_from_unit_name, unit_name_for_id};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KillOutcome {
    FullTeardown {
        unit: String,
    },
    ChildrenSwept {
        signaled_pids: Vec<u32>,
        signal: i32,
    },
    PidSignaled {
        pid: u32,
        signal: i32,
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

pub struct RealSystemctlRunner;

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
    fn send_signal(&self, pid: u32, sig: i32) -> Result<(), ControllerError>;
}

pub struct RealSignalSender;

impl SignalSender for RealSignalSender {
    fn send_signal(&self, pid: u32, sig: i32) -> Result<(), ControllerError> {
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

/// Normalizes either `<id>` or `agent-box-<id>.scope` into `(id, unit)`.
pub fn normalize_session_target(raw: &str) -> Result<(String, String), ControllerError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ControllerError::InvalidTarget(raw.to_string()));
    }
    let id = if let Some(inner) = id_from_unit_name(trimmed) {
        inner
    } else if trimmed.starts_with(UNIT_PREFIX) || trimmed.ends_with(UNIT_SUFFIX) {
        return Err(ControllerError::InvalidTarget(raw.to_string()));
    } else {
        trimmed
    };

    validate_session_name(id).map_err(|_| ControllerError::InvalidTarget(raw.to_string()))?;
    Ok((id.to_string(), unit_name_for_id(id)))
}

/// Resolves `(id, unit)` and verifies the session exists in cgroupfs or runtime metadata.
pub fn resolve_existing_session(
    raw: &str,
    paths: &CollectorPaths,
) -> Result<(String, String), ControllerError> {
    let (id, unit) = normalize_session_target(raw)?;
    let scope_exists = paths.app_slice_dir.join(&unit).is_dir();
    let meta_exists = paths.runtime_dir.join(format!("{id}.json")).is_file();
    if !scope_exists && !meta_exists {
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
        let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
        for &pid in &child_pids {
            signaler.send_signal(pid, sig)?;
        }
        return Ok(KillOutcome::ChildrenSwept {
            signaled_pids: child_pids,
            signal: sig,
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
    let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
    signaler.send_signal(pid, sig)?;
    Ok(KillOutcome::PidSignaled { pid, signal: sig })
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
        sent: RefCell<Vec<(u32, i32)>>,
    }

    impl SignalSender for MockSignaler {
        fn send_signal(&self, pid: u32, sig: i32) -> Result<(), ControllerError> {
            self.sent.borrow_mut().push((pid, sig));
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
        fs::create_dir_all(app_slice_dir.join(&unit)).unwrap();
        fs::create_dir_all(&runtime_dir).unwrap();
        fs::write(
            app_slice_dir.join(&unit).join("cgroup.procs"),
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
        assert_eq!(
            (id1, unit1),
            ("api-1234".into(), "agent-box-api-1234.scope".into())
        );
        assert_eq!(
            (id2, unit2),
            ("api-1234".into(), "agent-box-api-1234.scope".into())
        );

        assert!(matches!(
            resolve_existing_session("missing", &paths),
            Err(ControllerError::SessionNotFound(_))
        ));
    }

    /// Spec: T-CTL-002
    #[test]
    fn t_ctl_002_children_only_pid_filtering_and_signals() {
        let (_tmp, paths) = make_paths_with_session("api-1234", &[100, 101, 102], 100);
        let systemctl = MockSystemctl::default();

        let sig_term = MockSignaler::default();
        let out_term =
            kill_session_with("api-1234", true, false, &paths, &systemctl, &sig_term).unwrap();
        assert_eq!(
            out_term,
            KillOutcome::ChildrenSwept {
                signaled_pids: vec![101, 102],
                signal: libc::SIGTERM,
            }
        );
        assert_eq!(
            &*sig_term.sent.borrow(),
            &[(101, libc::SIGTERM), (102, libc::SIGTERM)]
        );
        assert!(paths.runtime_dir.join("api-1234.json").exists());

        let sig_kill = MockSignaler::default();
        let out_kill =
            kill_session_with("api-1234", true, true, &paths, &systemctl, &sig_kill).unwrap();
        assert_eq!(
            out_kill,
            KillOutcome::ChildrenSwept {
                signaled_pids: vec![101, 102],
                signal: libc::SIGKILL,
            }
        );
        assert_eq!(
            &*sig_kill.sent.borrow(),
            &[(101, libc::SIGKILL), (102, libc::SIGKILL)]
        );
    }

    /// Spec: T-CTL-003
    #[test]
    fn t_ctl_003_full_teardown_invokes_systemctl_and_cleans_metadata() {
        let (_tmp, paths) = make_paths_with_session("api-1234", &[100, 101], 100);
        let systemctl = MockSystemctl::default();
        let signaler = MockSignaler::default();

        let outcome =
            kill_session_with("api-1234", false, false, &paths, &systemctl, &signaler).unwrap();
        assert_eq!(
            outcome,
            KillOutcome::FullTeardown {
                unit: "agent-box-api-1234.scope".to_string()
            }
        );
        assert_eq!(&*systemctl.stopped.borrow(), &["agent-box-api-1234.scope"]);
        assert!(!paths.runtime_dir.join("api-1234.json").exists());
    }

    /// Spec: T-CTL-004
    #[test]
    fn t_ctl_004_single_pid_membership_guard_and_signal_escalation() {
        let (_tmp, paths) = make_paths_with_session("api-1234", &[100, 101], 100);

        let sig_term = MockSignaler::default();
        let out_term = kill_single_pid_with("api-1234", 101, false, &paths, &sig_term).unwrap();
        assert_eq!(
            out_term,
            KillOutcome::PidSignaled {
                pid: 101,
                signal: libc::SIGTERM,
            }
        );
        assert_eq!(&*sig_term.sent.borrow(), &[(101, libc::SIGTERM)]);

        let sig_kill = MockSignaler::default();
        let out_kill = kill_single_pid_with("api-1234", 101, true, &paths, &sig_kill).unwrap();
        assert_eq!(
            out_kill,
            KillOutcome::PidSignaled {
                pid: 101,
                signal: libc::SIGKILL,
            }
        );
        assert_eq!(&*sig_kill.sent.borrow(), &[(101, libc::SIGKILL)]);

        let err = kill_single_pid_with("api-1234", 999, false, &paths, &sig_kill).unwrap_err();
        assert!(matches!(
            err,
            ControllerError::PidNotInSession { pid: 999, .. }
        ));
    }
}
