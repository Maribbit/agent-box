use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

pub const UNIT_PREFIX: &str = "agent-box-";
pub const UNIT_SUFFIX: &str = ".scope";
pub const WIN_JOB_PREFIX: &str = "Local\\agent-box-";

/// Returns current user's effective UID on Unix (0 on non-Unix platforms).
pub fn current_uid() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: `geteuid` is always safe to call and has no preconditions.
        unsafe { libc::geteuid() }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// Resolves config file path:
/// - Unix: `$XDG_CONFIG_HOME/agent-box/config.toml` or `~/.config/agent-box/config.toml`
/// - Windows: `%APPDATA%\agent-box\config.toml` or `%USERPROFILE%\.config\agent-box\config.toml`
pub fn default_config_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = env::var("APPDATA")
            && !appdata.trim().is_empty()
        {
            return Some(PathBuf::from(appdata).join("agent-box").join("config.toml"));
        }
        env::var("USERPROFILE")
            .ok()
            .filter(|h| !h.trim().is_empty())
            .map(|h| {
                PathBuf::from(h)
                    .join(".config")
                    .join("agent-box")
                    .join("config.toml")
            })
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg) = env::var("XDG_CONFIG_HOME")
            && !xdg.trim().is_empty()
        {
            return Some(PathBuf::from(xdg).join("agent-box").join("config.toml"));
        }
        env::var("HOME")
            .ok()
            .filter(|h| !h.trim().is_empty())
            .map(|h| {
                PathBuf::from(h)
                    .join(".config")
                    .join("agent-box")
                    .join("config.toml")
            })
    }
}

/// Resolves runtime metadata directory:
/// - Unix: `$XDG_RUNTIME_DIR/agent-box` or `/run/user/<uid>/agent-box`
/// - Windows: `%LOCALAPPDATA%\agent-box\run` or `%TEMP%\agent-box`
pub fn default_runtime_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = env::var("LOCALAPPDATA")
            && !local_app_data.trim().is_empty()
        {
            return PathBuf::from(local_app_data).join("agent-box").join("run");
        }
        env::temp_dir().join("agent-box")
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg) = env::var("XDG_RUNTIME_DIR")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("agent-box");
        }
        PathBuf::from(format!("/run/user/{}/agent-box", current_uid()))
    }
}

/// Resolves the systemd user `app.slice` cgroup directory for the current UID.
pub fn default_app_slice_dir() -> PathBuf {
    let uid = current_uid();
    PathBuf::from(format!(
        "/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/app.slice"
    ))
}

/// Resolves the user systemd service cgroup directory (`user@<uid>.service`).
pub fn default_user_service_cgroup_dir() -> PathBuf {
    let uid = current_uid();
    PathBuf::from(format!(
        "/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service"
    ))
}

/// Converts a session ID to its Linux systemd transient scope unit name.
pub fn linux_scope_unit_for_id(id: &str) -> String {
    format!("{UNIT_PREFIX}{id}{UNIT_SUFFIX}")
}

/// Converts a session ID to its Windows Named Job Object name.
pub fn windows_job_name_for_id(id: &str) -> String {
    format!("{WIN_JOB_PREFIX}{id}")
}

/// Converts a session ID to the active platform's unit / kernel object name.
pub fn unit_name_for_id(id: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        windows_job_name_for_id(id)
    }
    #[cfg(not(target_os = "windows"))]
    {
        linux_scope_unit_for_id(id)
    }
}

/// Extracts session ID from either `agent-box-<id>.scope` or `Local\agent-box-<id>`.
pub fn id_from_unit_name(unit: &str) -> Option<&str> {
    if let Some(id) = unit
        .strip_prefix(UNIT_PREFIX)
        .and_then(|rest| rest.strip_suffix(UNIT_SUFFIX))
        .filter(|id| !id.is_empty())
    {
        return Some(id);
    }
    unit.strip_prefix(WIN_JOB_PREFIX)
        .filter(|id| !id.is_empty())
}

/// Formats the current local timestamp (falling back to UTC) as RFC 3339.
pub fn now_rfc3339() -> String {
    let dt = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    dt.format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

/// Atomically writes bytes to `target` by writing a sibling temp file and renaming.
/// On Windows, retries up to 3 times on transient sharing-violation `PermissionDenied`.
pub fn atomic_write_file(target: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = target.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let pid = std::process::id();
    let tmp_path = target.with_file_name(format!(".{file_name}.{pid}.tmp"));
    fs::write(&tmp_path, data)?;

    #[cfg(target_os = "windows")]
    let rename_res = {
        let mut last_err = None;
        let mut ok = false;
        for attempt in 0..4 {
            match fs::rename(&tmp_path, target) {
                Ok(()) => {
                    ok = true;
                    break;
                }
                Err(err) if err.kind() == io::ErrorKind::PermissionDenied && attempt < 3 => {
                    last_err = Some(err);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(err) => {
                    last_err = Some(err);
                    break;
                }
            }
        }
        if ok {
            Ok(())
        } else {
            Err(last_err.unwrap_or_else(|| io::Error::other("rename failed")))
        }
    };

    #[cfg(not(target_os = "windows"))]
    let rename_res = fs::rename(&tmp_path, target);

    if let Err(err) = rename_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}
