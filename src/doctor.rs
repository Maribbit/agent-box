use std::fs;
use std::path::Path;
use std::process::Command;

use serde::Serialize;

use crate::paths::{current_uid, default_user_service_cgroup_dir};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiagnosticCheck {
    pub id: &'static str,
    pub title: &'static str,
    pub status: CheckStatus,
    pub detail: String,
    pub remediation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DoctorReport {
    pub overall_ok: bool,
    pub checks: Vec<DiagnosticCheck>,
}

/// Snapshot of host environment signals evaluated by `doctor`.
#[derive(Debug, Clone)]
pub struct HostEnvironment {
    pub uid: u32,
    pub cgroup_mount_type: Result<String, String>,
    pub pid1_comm: Result<String, String>,
    pub user_service_active: Result<String, String>,
    pub user_service_delegate: Result<String, String>,
    pub subtree_controllers: Result<Vec<String>, String>,
    pub psi_memory_readable: bool,
    pub mem_total_kb: Option<u64>,
    pub swap_total_kb: Option<u64>,
    pub systemd_major_version: Option<u32>,
    pub systemd_version_raw: Option<String>,
}

/// Parses systemd major version from `systemctl --version` first line (e.g. `systemd 257 (...)`).
pub fn parse_systemd_major_version(output: &str) -> Option<u32> {
    let first_line = output.lines().next()?.trim();
    let token = first_line.split_whitespace().nth(1)?;
    let digits: String = token.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// Parses cgroup mount type for `/sys/fs/cgroup` from `/proc/mounts`.
pub fn detect_cgroup_mount_from_proc_mounts(mounts_content: &str) -> Result<String, String> {
    let mut found_types = Vec::new();
    for line in mounts_content.lines() {
        let mut parts = line.split_whitespace();
        let _src = parts.next();
        let mountpoint = parts.next();
        let fstype = parts.next();
        if mountpoint == Some("/sys/fs/cgroup")
            && let Some(fs) = fstype
        {
            found_types.push(fs.to_string());
        }
    }
    if found_types.iter().any(|t| t == "cgroup2") {
        Ok("cgroup2".to_string())
    } else if let Some(first) = found_types.into_iter().next() {
        Ok(first)
    } else {
        Err("/sys/fs/cgroup mount entry not found".to_string())
    }
}

fn parse_meminfo_field_kb(meminfo: &str, key: &str) -> Option<u64> {
    for line in meminfo.lines() {
        if let Some(rest) = line.strip_prefix(key) {
            let num = rest.split_whitespace().next()?;
            return num.parse().ok();
        }
    }
    None
}

fn run_systemctl_show(unit: &str, prop: &str) -> Result<String, String> {
    let output = Command::new("systemctl")
        .args(["show", unit, "-p", prop, "--value"])
        .output()
        .map_err(|e| format!("failed to run systemctl: {e}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if err.is_empty() {
            format!("systemctl exited with {}", output.status)
        } else {
            err
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Probes the live Linux/WSL2 host environment.
pub fn probe_host_environment() -> HostEnvironment {
    let uid = current_uid();
    let cgroup_mount_type = fs::read_to_string("/proc/mounts")
        .map_err(|e| format!("cannot read /proc/mounts: {e}"))
        .and_then(|m| detect_cgroup_mount_from_proc_mounts(&m));

    let pid1_comm = fs::read_to_string("/proc/1/comm")
        .map(|s| s.trim().to_string())
        .map_err(|e| format!("cannot read /proc/1/comm: {e}"));

    let user_unit = format!("user@{uid}.service");
    let user_service_active = run_systemctl_show(&user_unit, "ActiveState");
    let user_service_delegate = run_systemctl_show(&user_unit, "Delegate");

    let subtree_path = default_user_service_cgroup_dir().join("cgroup.subtree_control");
    let subtree_controllers = fs::read_to_string(&subtree_path)
        .map(|s| s.split_whitespace().map(str::to_string).collect())
        .map_err(|e| format!("cannot read {}: {e}", subtree_path.display()));

    let psi_memory_readable = Path::new("/proc/pressure/memory").exists()
        && fs::read_to_string("/proc/pressure/memory").is_ok();

    let meminfo = fs::read_to_string("/proc/meminfo").ok();
    let mem_total_kb = meminfo
        .as_deref()
        .and_then(|m| parse_meminfo_field_kb(m, "MemTotal:"));
    let swap_total_kb = meminfo
        .as_deref()
        .and_then(|m| parse_meminfo_field_kb(m, "SwapTotal:"));

    let (systemd_major_version, systemd_version_raw) =
        match Command::new("systemctl").arg("--version").output() {
            Ok(out) if out.status.success() => {
                let text = String::from_utf8_lossy(&out.stdout).to_string();
                let first = text.lines().next().map(str::trim).map(str::to_string);
                let major = parse_systemd_major_version(&text);
                (major, first)
            }
            _ => (None, None),
        };

    HostEnvironment {
        uid,
        cgroup_mount_type,
        pid1_comm,
        user_service_active,
        user_service_delegate,
        subtree_controllers,
        psi_memory_readable,
        mem_total_kb,
        swap_total_kb,
        systemd_major_version,
        systemd_version_raw,
    }
}

/// Evaluates a probed `HostEnvironment` into structured checks and remediations.
pub fn evaluate_environment(env: &HostEnvironment) -> DoctorReport {
    let mut checks = Vec::with_capacity(5);

    // 1. cgroup_v2
    let cgroup_check = match &env.cgroup_mount_type {
        Ok(fs) if fs == "cgroup2" => DiagnosticCheck {
            id: "cgroup_v2",
            title: "Unified cgroup v2 mount",
            status: CheckStatus::Pass,
            detail: "/sys/fs/cgroup is mounted as unified cgroup2".to_string(),
            remediation: None,
        },
        Ok(other) => DiagnosticCheck {
            id: "cgroup_v2",
            title: "Unified cgroup v2 mount",
            status: CheckStatus::Fail,
            detail: format!("/sys/fs/cgroup uses `{other}` instead of `cgroup2`"),
            remediation: Some(
                "Add `kernelCommandLine = cgroup_no_v1=all systemd.unified_cgroup_hierarchy=1` under `[wsl2]` in `%UserProfile%\\.wslconfig`, then run `wsl --shutdown`."
                    .to_string(),
            ),
        },
        Err(err) => DiagnosticCheck {
            id: "cgroup_v2",
            title: "Unified cgroup v2 mount",
            status: CheckStatus::Fail,
            detail: err.clone(),
            remediation: Some(
                "Ensure Linux cgroup2 is mounted at /sys/fs/cgroup (check `[wsl2]` in `.wslconfig`)."
                    .to_string(),
            ),
        },
    };
    checks.push(cgroup_check);

    // 2. systemd_user
    let systemd_check = match (&env.pid1_comm, &env.user_service_active, &env.user_service_delegate) {
        (Ok(comm), _, _) if comm != "systemd" => DiagnosticCheck {
            id: "systemd_user",
            title: "systemd PID 1 & user delegation",
            status: CheckStatus::Fail,
            detail: format!("PID 1 is `{comm}`, expected `systemd`"),
            remediation: Some(
                "Add `[boot]\\nsystemd=true` to `/etc/wsl.conf` and restart the distro (`wsl --terminate <distro>`)."
                    .to_string(),
            ),
        },
        (Err(err), _, _) => DiagnosticCheck {
            id: "systemd_user",
            title: "systemd PID 1 & user delegation",
            status: CheckStatus::Fail,
            detail: err.clone(),
            remediation: Some("Verify `/etc/wsl.conf` sets `[boot]\\nsystemd=true`.".to_string()),
        },
        (Ok(_), Ok(active), _) if active != "active" => DiagnosticCheck {
            id: "systemd_user",
            title: "systemd PID 1 & user delegation",
            status: CheckStatus::Fail,
            detail: format!("user@{}.service state is `{active}` (expected `active`)", env.uid),
            remediation: Some(format!(
                "Run `sudo systemctl start user@{}.service` and verify XDG_RUNTIME_DIR is set.",
                env.uid
            )),
        },
        (Ok(_), Err(err), _) => DiagnosticCheck {
            id: "systemd_user",
            title: "systemd PID 1 & user delegation",
            status: CheckStatus::Fail,
            detail: format!("cannot inspect user@{}.service: {err}", env.uid),
            remediation: Some("Ensure systemd user session is running (`systemctl --user status`).".to_string()),
        },
        (Ok(_), Ok(_), Ok(delegate)) if delegate == "yes" => DiagnosticCheck {
            id: "systemd_user",
            title: "systemd PID 1 & user delegation",
            status: CheckStatus::Pass,
            detail: format!("PID 1 is systemd; user@{}.service is active with Delegate=yes", env.uid),
            remediation: None,
        },
        (Ok(_), Ok(_), Ok(delegate)) => DiagnosticCheck {
            id: "systemd_user",
            title: "systemd PID 1 & user delegation",
            status: CheckStatus::Fail,
            detail: format!("user@{}.service Delegate={delegate} (expected `yes`)", env.uid),
            remediation: Some(
                "Create `/etc/systemd/system/user@.service.d/delegate.conf` with `[Service]\\nDelegate=yes`, then run `sudo systemctl daemon-reload && sudo systemctl restart user@$UID.service`."
                    .to_string(),
            ),
        },
        (Ok(_), Ok(_), Err(err)) => DiagnosticCheck {
            id: "systemd_user",
            title: "systemd PID 1 & user delegation",
            status: CheckStatus::Warn,
            detail: format!("user@{}.service is active, but Delegate could not be read: {err}", env.uid),
            remediation: Some(
                "If memory limits fail to apply, verify `Delegate=yes` on `user@.service`."
                    .to_string(),
            ),
        },
    };
    checks.push(systemd_check);

    // 3. controllers
    let controllers_check = match &env.subtree_controllers {
        Ok(ctrls) => {
            let has_mem = ctrls.iter().any(|c| c == "memory");
            let has_pids = ctrls.iter().any(|c| c == "pids");
            let has_cpu = ctrls.iter().any(|c| c == "cpu");
            if has_mem && has_pids && has_cpu {
                DiagnosticCheck {
                    id: "controllers",
                    title: "Delegated cgroup controllers",
                    status: CheckStatus::Pass,
                    detail: format!("subtree_control includes: {}", ctrls.join(" ")),
                    remediation: None,
                }
            } else if has_mem && has_pids {
                DiagnosticCheck {
                    id: "controllers",
                    title: "Delegated cgroup controllers",
                    status: CheckStatus::Warn,
                    detail: format!(
                        "subtree_control has `{}`; missing `cpu` (CPUQuota will be unavailable)",
                        ctrls.join(" ")
                    ),
                    remediation: Some(
                        "Enable `DefaultCPUAccounting=yes` and `Delegate=cpu memory pids` if CPUQuota is needed."
                            .to_string(),
                    ),
                }
            } else {
                DiagnosticCheck {
                    id: "controllers",
                    title: "Delegated cgroup controllers",
                    status: CheckStatus::Fail,
                    detail: format!(
                        "subtree_control `{}` is missing required `memory` or `pids` controller",
                        ctrls.join(" ")
                    ),
                    remediation: Some(
                        "Configure `Delegate=yes` in `/etc/systemd/system/user@.service.d/delegate.conf` and `DefaultMemoryAccounting=yes` in `/etc/systemd/system.conf.d/delegate.conf`."
                            .to_string(),
                    ),
                }
            }
        }
        Err(err) => DiagnosticCheck {
            id: "controllers",
            title: "Delegated cgroup controllers",
            status: CheckStatus::Fail,
            detail: err.clone(),
            remediation: Some(
                "Ensure `user@$UID.service` is active and cgroup v2 delegation (`Delegate=yes`) is enabled."
                    .to_string(),
            ),
        },
    };
    checks.push(controllers_check);

    // 4. psi_and_swap
    let mem_gb = env
        .mem_total_kb
        .map(|kb| format!("{:.1} GiB", kb as f64 / (1024.0 * 1024.0)))
        .unwrap_or_else(|| "unknown".to_string());
    let swap_gb = env
        .swap_total_kb
        .map(|kb| format!("{:.1} GiB", kb as f64 / (1024.0 * 1024.0)))
        .unwrap_or_else(|| "unknown".to_string());
    let psi_check = if env.psi_memory_readable {
        DiagnosticCheck {
            id: "psi_and_swap",
            title: "PSI pressure & host memory",
            status: CheckStatus::Pass,
            detail: format!(
                "/proc/pressure/memory available (Host RAM: {mem_gb}, Swap: {swap_gb}; MemorySwapMax=0 enforced by default)"
            ),
            remediation: None,
        }
    } else {
        DiagnosticCheck {
            id: "psi_and_swap",
            title: "PSI pressure & host memory",
            status: CheckStatus::Warn,
            detail: format!(
                "/proc/pressure/memory unavailable; falling back to anon-ratio warnings (Host RAM: {mem_gb}, Swap: {swap_gb})"
            ),
            remediation: Some(
                "Enable `CONFIG_PSI=y` (or omit `psi=0` kernel boot arg) for stall pressure alerts."
                    .to_string(),
            ),
        }
    };
    checks.push(psi_check);

    // 5. systemd_version
    let ver_check = match env.systemd_major_version {
        Some(v) if v >= 256 => DiagnosticCheck {
            id: "systemd_version",
            title: "systemd CLI compatibility",
            status: CheckStatus::Pass,
            detail: format!(
                "{} (`--expand-environment=no` supported)",
                env.systemd_version_raw
                    .as_deref()
                    .unwrap_or("systemd >= 256")
            ),
            remediation: None,
        },
        Some(v) => DiagnosticCheck {
            id: "systemd_version",
            title: "systemd CLI compatibility",
            status: CheckStatus::Warn,
            detail: format!(
                "systemd {v} (< 256); omitting `--expand-environment=no` for compatibility"
            ),
            remediation: None,
        },
        None => DiagnosticCheck {
            id: "systemd_version",
            title: "systemd CLI compatibility",
            status: CheckStatus::Warn,
            detail: "could not detect systemd version; omitting `--expand-environment=no`"
                .to_string(),
            remediation: None,
        },
    };
    checks.push(ver_check);

    let overall_ok = !checks.iter().any(|c| c.status == CheckStatus::Fail);
    DoctorReport { overall_ok, checks }
}

/// Snapshot of Windows host environment signals evaluated by `doctor`.
#[derive(Debug, Clone)]
pub struct WindowsHostEnvironment {
    /// `(major, minor, build)` reported by `RtlGetVersion`.
    pub os_version: Option<(u32, u32, u32)>,
    pub job_object_api: Result<(), String>,
    pub total_phys_bytes: Option<u64>,
    pub avail_phys_bytes: Option<u64>,
    pub console_vt_ok: bool,
    pub runtime_dir_writable: Result<String, String>,
    pub logical_cpus: u32,
}

/// Evaluates a probed `WindowsHostEnvironment` into structured checks and remediations.
pub fn evaluate_windows_environment(env: &WindowsHostEnvironment) -> DoctorReport {
    let mut checks = Vec::with_capacity(5);

    // 1. windows_version (nested Job Objects require Windows 8 / NT 6.2+)
    let version_check = match env.os_version {
        Some((major, minor, build)) if (major, minor) >= (6, 2) => DiagnosticCheck {
            id: "windows_version",
            title: "Windows version & nested Job support",
            status: CheckStatus::Pass,
            detail: format!(
                "Windows NT {major}.{minor}.{build} ({} logical CPUs)",
                env.logical_cpus
            ),
            remediation: None,
        },
        Some((major, minor, build)) => DiagnosticCheck {
            id: "windows_version",
            title: "Windows version & nested Job support",
            status: CheckStatus::Fail,
            detail: format!("Windows NT {major}.{minor}.{build} is older than NT 6.2 (Windows 8)"),
            remediation: Some(
                "Upgrade to Windows 8 / 10 / 11 for nested Job Object support.".to_string(),
            ),
        },
        None => DiagnosticCheck {
            id: "windows_version",
            title: "Windows version & nested Job support",
            status: CheckStatus::Warn,
            detail: "could not determine Windows NT version".to_string(),
            remediation: None,
        },
    };
    checks.push(version_check);

    // 2. job_object_api
    let job_check = match &env.job_object_api {
        Ok(()) => DiagnosticCheck {
            id: "job_object_api",
            title: "Windows Job Object API",
            status: CheckStatus::Pass,
            detail: "CreateJobObjectW / SetInformationJobObject / IOCP ready".to_string(),
            remediation: None,
        },
        Err(err) => DiagnosticCheck {
            id: "job_object_api",
            title: "Windows Job Object API",
            status: CheckStatus::Fail,
            detail: err.clone(),
            remediation: Some(
                "Ensure your user account can create Named Job Objects (`Local\\agent-box-*`) and is not blocked by endpoint security policy."
                    .to_string(),
            ),
        },
    };
    checks.push(job_check);

    // 3. host_memory
    let mem_check = match (env.total_phys_bytes, env.avail_phys_bytes) {
        (Some(total), Some(avail)) => DiagnosticCheck {
            id: "host_memory",
            title: "Host physical memory",
            status: CheckStatus::Pass,
            detail: format!(
                "{:.1} GiB total, {:.1} GiB available",
                total as f64 / (1024.0 * 1024.0 * 1024.0),
                avail as f64 / (1024.0 * 1024.0 * 1024.0),
            ),
            remediation: None,
        },
        _ => DiagnosticCheck {
            id: "host_memory",
            title: "Host physical memory",
            status: CheckStatus::Warn,
            detail: "GlobalMemoryStatusEx unavailable".to_string(),
            remediation: None,
        },
    };
    checks.push(mem_check);

    // 4. console_vt
    let vt_check = if env.console_vt_ok {
        DiagnosticCheck {
            id: "console_vt",
            title: "Console VT support",
            status: CheckStatus::Pass,
            detail: "VT processing available (or output redirected)".to_string(),
            remediation: None,
        }
    } else {
        DiagnosticCheck {
            id: "console_vt",
            title: "Console VT support",
            status: CheckStatus::Warn,
            detail: "interactive console does not support VT sequences".to_string(),
            remediation: Some(
                "Use Windows Terminal or modern PowerShell for best `agent-box top` rendering."
                    .to_string(),
            ),
        }
    };
    checks.push(vt_check);

    // 5. runtime_dir
    let rt_check = match &env.runtime_dir_writable {
        Ok(dir) => DiagnosticCheck {
            id: "runtime_dir",
            title: "Runtime metadata directory",
            status: CheckStatus::Pass,
            detail: format!("writable: {dir}"),
            remediation: None,
        },
        Err(err) => DiagnosticCheck {
            id: "runtime_dir",
            title: "Runtime metadata directory",
            status: CheckStatus::Fail,
            detail: err.clone(),
            remediation: Some(
                "Check write permissions for `%LOCALAPPDATA%\\agent-box\\run` or `%TEMP%\\agent-box`."
                    .to_string(),
            ),
        },
    };
    checks.push(rt_check);

    let overall_ok = !checks.iter().any(|c| c.status == CheckStatus::Fail);
    DoctorReport { overall_ok, checks }
}

/// Probes and evaluates host environment prerequisites for the active OS.
pub fn probe_and_evaluate_host() -> DoctorReport {
    #[cfg(target_os = "windows")]
    {
        let env = crate::platform::windows::probe_windows_host_environment();
        evaluate_windows_environment(&env)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let env = probe_host_environment();
        evaluate_environment(&env)
    }
}

/// Renders a human-readable diagnostic report.
pub fn render_doctor_report(report: &DoctorReport) -> String {
    let mut out = String::new();
    for c in &report.checks {
        let tag = match c.status {
            CheckStatus::Pass => "[PASS]",
            CheckStatus::Warn => "[WARN]",
            CheckStatus::Fail => "[FAIL]",
        };
        out.push_str(&format!("{tag} {}: {}\n", c.title, c.detail));
        if let Some(ref fix) = c.remediation {
            out.push_str(&format!("       Fix: {fix}\n"));
        }
    }
    out.push_str(if report.overall_ok {
        "Overall: READY (agent-box prerequisites satisfied)\n"
    } else {
        "Overall: NOT READY (resolve FAIL items above)\n"
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn healthy_env() -> HostEnvironment {
        HostEnvironment {
            uid: 1000,
            cgroup_mount_type: Ok("cgroup2".to_string()),
            pid1_comm: Ok("systemd".to_string()),
            user_service_active: Ok("active".to_string()),
            user_service_delegate: Ok("yes".to_string()),
            subtree_controllers: Ok(vec![
                "cpu".to_string(),
                "memory".to_string(),
                "pids".to_string(),
            ]),
            psi_memory_readable: true,
            mem_total_kb: Some(16 * 1024 * 1024),
            swap_total_kb: Some(4 * 1024 * 1024),
            systemd_major_version: Some(257),
            systemd_version_raw: Some("systemd 257 (257.13-1~deb13u1)".to_string()),
        }
    }

    /// Spec: T-DOC-001
    #[test]
    fn t_doc_001_healthy_host_passes_all_checks() {
        let report = evaluate_environment(&healthy_env());
        assert!(report.overall_ok);
        assert_eq!(report.checks.len(), 5);
        assert!(report.checks.iter().all(|c| c.status == CheckStatus::Pass));
    }

    /// Spec: T-DOC-002
    #[test]
    fn t_doc_002_missing_memory_delegation_fails_with_remediation() {
        let mut env = healthy_env();
        env.user_service_delegate = Ok("no".to_string());
        env.subtree_controllers = Ok(vec!["pids".to_string()]);

        let report = evaluate_environment(&env);
        assert!(!report.overall_ok);

        let sysd = report
            .checks
            .iter()
            .find(|c| c.id == "systemd_user")
            .unwrap();
        let ctrl = report
            .checks
            .iter()
            .find(|c| c.id == "controllers")
            .unwrap();
        assert_eq!(sysd.status, CheckStatus::Fail);
        assert_eq!(ctrl.status, CheckStatus::Fail);
        assert!(
            sysd.remediation
                .as_deref()
                .unwrap_or("")
                .contains("Delegate=yes")
        );
    }

    /// Spec: T-DOC-003
    #[test]
    fn t_doc_003_missing_cpu_and_old_systemd_only_warn() {
        let mut env = healthy_env();
        env.subtree_controllers = Ok(vec!["memory".to_string(), "pids".to_string()]);
        env.systemd_major_version = Some(252);
        env.psi_memory_readable = false;

        let report = evaluate_environment(&env);
        assert!(report.overall_ok);
        assert!(!report.checks.iter().any(|c| c.status == CheckStatus::Fail));
        assert_eq!(
            report
                .checks
                .iter()
                .find(|c| c.id == "controllers")
                .unwrap()
                .status,
            CheckStatus::Warn
        );
        assert_eq!(
            report
                .checks
                .iter()
                .find(|c| c.id == "systemd_version")
                .unwrap()
                .status,
            CheckStatus::Warn
        );
        assert_eq!(
            report
                .checks
                .iter()
                .find(|c| c.id == "psi_and_swap")
                .unwrap()
                .status,
            CheckStatus::Warn
        );
    }

    /// Spec: T-DOC-004
    #[test]
    fn t_doc_004_non_cgroup2_or_non_systemd_pid1_fails() {
        let mut env = healthy_env();
        env.cgroup_mount_type = detect_cgroup_mount_from_proc_mounts(
            "cgroup /sys/fs/cgroup/memory cgroup rw,memory 0 0\ntmpfs /sys/fs/cgroup tmpfs rw 0 0\n",
        );
        env.pid1_comm = Ok("init".to_string());

        let report = evaluate_environment(&env);
        assert!(!report.overall_ok);

        let cg = report.checks.iter().find(|c| c.id == "cgroup_v2").unwrap();
        let sysd = report
            .checks
            .iter()
            .find(|c| c.id == "systemd_user")
            .unwrap();
        assert_eq!(cg.status, CheckStatus::Fail);
        assert_eq!(sysd.status, CheckStatus::Fail);
        assert!(
            cg.remediation
                .as_deref()
                .unwrap_or("")
                .contains(".wslconfig")
        );
        assert!(
            sysd.remediation
                .as_deref()
                .unwrap_or("")
                .contains("wsl.conf")
        );
    }

    fn healthy_windows_env() -> WindowsHostEnvironment {
        WindowsHostEnvironment {
            os_version: Some((10, 0, 26100)),
            job_object_api: Ok(()),
            total_phys_bytes: Some(32 * 1024 * 1024 * 1024),
            avail_phys_bytes: Some(16 * 1024 * 1024 * 1024),
            console_vt_ok: true,
            runtime_dir_writable: Ok("C:\\Users\\dev\\AppData\\Local\\agent-box\\run".to_string()),
            logical_cpus: 16,
        }
    }

    /// Spec: T-DOC-005
    #[test]
    fn t_doc_005_windows_healthy_host_passes_all_checks() {
        let report = evaluate_windows_environment(&healthy_windows_env());
        assert!(report.overall_ok);
        assert_eq!(report.checks.len(), 5);
        assert!(report.checks.iter().all(|c| c.status == CheckStatus::Pass));
    }

    /// Spec: T-DOC-006
    #[test]
    fn t_doc_006_windows_job_api_failure_and_vt_warning() {
        // Case A: old Windows + Job API failure -> Fail
        let mut failing = healthy_windows_env();
        failing.os_version = Some((6, 1, 7601));
        failing.job_object_api = Err("access denied".to_string());
        let report_a = evaluate_windows_environment(&failing);
        assert!(!report_a.overall_ok);
        assert_eq!(
            report_a
                .checks
                .iter()
                .find(|c| c.id == "windows_version")
                .unwrap()
                .status,
            CheckStatus::Fail
        );
        assert_eq!(
            report_a
                .checks
                .iter()
                .find(|c| c.id == "job_object_api")
                .unwrap()
                .status,
            CheckStatus::Fail
        );

        // Case B: only VT unavailable -> Warn, still overall_ok
        let mut warn_only = healthy_windows_env();
        warn_only.console_vt_ok = false;
        let report_b = evaluate_windows_environment(&warn_only);
        assert!(report_b.overall_ok);
        assert_eq!(
            report_b
                .checks
                .iter()
                .find(|c| c.id == "console_vt")
                .unwrap()
                .status,
            CheckStatus::Warn
        );
    }
}
