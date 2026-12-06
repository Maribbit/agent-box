use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

pub const UNIT_PREFIX: &str = "agent-box-";
pub const UNIT_SUFFIX: &str = ".scope";

/// Returns current user's effective UID.
pub fn current_uid() -> u32 {
    // SAFETY: `geteuid` is always safe to call and has no preconditions.
    unsafe { libc::geteuid() }
}

/// Resolves config file path (`$XDG_CONFIG_HOME/agent-box/config.toml` or `~/.config/agent-box/config.toml`).
pub fn default_config_path() -> Option<PathBuf> {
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

/// Resolves runtime metadata directory (`$XDG_RUNTIME_DIR/agent-box` or `/run/user/<uid>/agent-box`).
pub fn default_runtime_dir() -> PathBuf {
    if let Ok(xdg) = env::var("XDG_RUNTIME_DIR")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg).join("agent-box");
    }
    PathBuf::from(format!("/run/user/{}/agent-box", current_uid()))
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

/// Converts a session ID to its systemd transient scope unit name.
pub fn unit_name_for_id(id: &str) -> String {
    format!("{UNIT_PREFIX}{id}{UNIT_SUFFIX}")
}

/// Extracts session ID from `agent-box-<id>.scope`, returning `None` if it does not match.
pub fn id_from_unit_name(unit: &str) -> Option<&str> {
    unit.strip_prefix(UNIT_PREFIX)
        .and_then(|rest| rest.strip_suffix(UNIT_SUFFIX))
        .filter(|id| !id.is_empty())
}

/// Formats the current local timestamp (falling back to UTC) as RFC 3339.
pub fn now_rfc3339() -> String {
    let dt = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    dt.format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

/// Atomically writes bytes to `target` by writing a sibling temp file and renaming.
pub fn atomic_write_file(target: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = target.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let pid = std::process::id();
    let tmp_path = target.with_file_name(format!(".{file_name}.{pid}.tmp"));
    fs::write(&tmp_path, data)?;
    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}
