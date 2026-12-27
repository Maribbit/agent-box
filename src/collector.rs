use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use thiserror::Error;

use crate::config::DEFAULT_WARN_RATIO;
use crate::launcher::SessionMetadata;
use crate::paths::{
    default_app_slice_dir, default_runtime_dir, id_from_unit_name, linux_scope_unit_for_id,
    now_rfc3339,
};

pub const DEFAULT_GIT_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct CollectOptions<'a> {
    pub include_ports: bool,
    pub include_git: bool,
    pub git_timeout: Duration,
    pub cached_ports: Option<&'a HashMap<u32, Vec<PortBinding>>>,
    pub cached_git: Option<&'a HashMap<String, Option<u64>>>,
}

impl Default for CollectOptions<'_> {
    fn default() -> Self {
        Self {
            include_ports: true,
            include_git: true,
            git_timeout: DEFAULT_GIT_TIMEOUT,
            cached_ports: None,
            cached_git: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectorPaths {
    pub app_slice_dir: PathBuf,
    pub proc_root: PathBuf,
    pub runtime_dir: PathBuf,
}

impl CollectorPaths {
    pub fn host_default() -> Self {
        Self {
            app_slice_dir: default_app_slice_dir(),
            proc_root: PathBuf::from("/proc"),
            runtime_dir: default_runtime_dir(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    Normal,
    Warning,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StatusSnapshot {
    pub schema_version: u32,
    pub timestamp: String,
    pub sessions: Vec<SessionSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionSnapshot {
    pub id: String,
    pub unit: String,
    pub cwd: String,
    pub cmd: String,
    pub root_pid: Option<u32>,
    pub root_alive: bool,
    pub created_at: Option<String>,
    pub status: SessionStatus,
    pub memory: MemoryMetrics,
    pub tasks: TasksMetrics,
    pub ports: Vec<PortBinding>,
    pub workspace_dirty_files: Option<u64>,
    pub processes: Vec<ProcessInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemoryMetrics {
    pub current_bytes: u64,
    pub anon_bytes: u64,
    pub file_bytes: u64,
    pub high_bytes: Option<u64>,
    pub max_bytes: Option<u64>,
    pub swap_current_bytes: u64,
    pub swap_max_bytes: Option<u64>,
    pub psi_some_avg10: f64,
    pub psi_full_avg10: f64,
    pub oom_kills: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TasksMetrics {
    pub current: u64,
    pub max: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PortBinding {
    pub port: u16,
    pub proto: String,
    pub addr: String,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub ppid: u32,
    pub cmd: String,
    pub rss_bytes: u64,
    pub is_orphan: bool,
}

#[derive(Debug, Error)]
pub enum CollectorError {
    #[error("failed to read {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: io::Error,
    },
}

/// Lists active session IDs discovered directly from `agent-box-*.scope` directories.
pub fn list_active_scope_ids(app_slice_dir: &Path) -> HashSet<String> {
    let mut ids = HashSet::new();
    let Ok(entries) = fs::read_dir(app_slice_dir) else {
        return ids;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if let Some(unit) = name.to_str()
            && entry.path().is_dir()
            && let Some(id) = id_from_unit_name(unit)
        {
            ids.insert(id.to_string());
        }
    }
    ids
}

fn read_u64_opt(path: &Path) -> Option<u64> {
    let text = fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    if trimmed == "max" {
        None
    } else {
        trimmed.parse().ok()
    }
}

fn read_u64_or_zero(path: &Path) -> u64 {
    read_u64_opt(path).unwrap_or(0)
}

fn parse_keyed_u64_file(path: &Path) -> HashMap<String, u64> {
    let mut map = HashMap::new();
    let Ok(text) = fs::read_to_string(path) else {
        return map;
    };
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(k), Some(v)) = (parts.next(), parts.next())
            && let Ok(val) = v.parse::<u64>()
        {
            map.insert(k.to_string(), val);
        }
    }
    map
}

fn parse_psi_avg10(path: &Path) -> (f64, f64) {
    let Ok(text) = fs::read_to_string(path) else {
        return (0.0, 0.0);
    };
    let mut some_avg10 = 0.0;
    let mut full_avg10 = 0.0;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(kind) = parts.next() else { continue };
        for token in parts {
            if let Some(val_str) = token.strip_prefix("avg10=")
                && let Ok(v) = val_str.parse::<f64>()
            {
                match kind {
                    "some" => some_avg10 = v,
                    "full" => full_avg10 = v,
                    _ => {}
                }
            }
        }
    }
    (some_avg10, full_avg10)
}

/// Evaluates session health strictly from `anon`, `max`, `oom_kills`, and PSI.
pub fn evaluate_health(mem: &MemoryMetrics, warn_ratio: f64) -> SessionStatus {
    let anon_ratio = match mem.max_bytes {
        Some(max) if max > 0 => Some(mem.anon_bytes as f64 / max as f64),
        _ => None,
    };

    if mem.oom_kills > 0 || anon_ratio.is_some_and(|r| r >= 0.90) || mem.psi_full_avg10 >= 5.0 {
        return SessionStatus::Critical;
    }

    if anon_ratio.is_some_and(|r| r >= warn_ratio) || mem.psi_some_avg10 >= 10.0 {
        return SessionStatus::Warning;
    }

    SessionStatus::Normal
}

/// Parses `(comm, ppid)` from `/proc/<pid>/stat`, splitting at the last `)` to handle parentheses/spaces.
pub fn parse_proc_stat(stat_line: &str) -> Option<(String, u32)> {
    let open = stat_line.find('(')?;
    let close = stat_line.rfind(')')?;
    if close <= open {
        return None;
    }
    let comm = stat_line[open + 1..close].to_string();
    let rest = stat_line[close + 1..].trim_start();
    // Fields after `)`: 0=state, 1=ppid, ...
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    let ppid = fields.next()?.parse::<u32>().ok()?;
    Some((comm, ppid))
}

fn parse_vm_rss_bytes(status_text: &str) -> u64 {
    for line in status_text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:")
            && let Some(kb_str) = rest.split_whitespace().next()
            && let Ok(kb) = kb_str.parse::<u64>()
        {
            return kb.saturating_mul(1024);
        }
    }
    0
}

fn format_cmdline(raw: &[u8], fallback_comm: &str) -> String {
    if raw.is_empty() {
        return fallback_comm.to_string();
    }
    let parts: Vec<String> = raw
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    if parts.is_empty() {
        fallback_comm.to_string()
    } else {
        parts.join(" ")
    }
}

/// Reads active PIDs in `cgroup.procs` for a scope directory.
pub fn read_scope_pids(scope_dir: &Path) -> io::Result<Vec<u32>> {
    let text = fs::read_to_string(scope_dir.join("cgroup.procs"))?;
    let mut pids: Vec<u32> = text
        .lines()
        .filter_map(|l| l.trim().parse::<u32>().ok())
        .collect();
    pids.sort_unstable();
    pids.dedup();
    Ok(pids)
}

fn is_transient_proc_error(err: &io::Error) -> bool {
    if matches!(err.kind(), io::ErrorKind::NotFound) {
        return true;
    }
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(libc::ESRCH)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn read_process_info(
    proc_root: &Path,
    pid: u32,
    active_pids: &HashSet<u32>,
    root_pid: Option<u32>,
) -> Option<ProcessInfo> {
    let pid_dir = proc_root.join(pid.to_string());
    let stat_text = match fs::read_to_string(pid_dir.join("stat")) {
        Ok(s) => s,
        Err(e) if is_transient_proc_error(&e) => return None,
        Err(_) => return None,
    };
    let (comm, ppid) = parse_proc_stat(&stat_text)?;

    let rss_bytes = match fs::read_to_string(pid_dir.join("status")) {
        Ok(s) => parse_vm_rss_bytes(&s),
        Err(e) if is_transient_proc_error(&e) => return None,
        Err(_) => 0,
    };

    let cmd = match fs::read(pid_dir.join("cmdline")) {
        Ok(bytes) => format_cmdline(&bytes, &comm),
        Err(e) if is_transient_proc_error(&e) => return None,
        Err(_) => comm,
    };

    let is_orphan = !active_pids.contains(&ppid) && Some(pid) != root_pid;

    Some(ProcessInfo {
        pid,
        ppid,
        cmd,
        rss_bytes,
        is_orphan,
    })
}

fn load_and_gc_metadata(
    runtime_dir: &Path,
    proc_root: &Path,
    active_units: &HashSet<String>,
) -> HashMap<String, SessionMetadata> {
    let mut meta_by_unit = HashMap::new();
    let Ok(entries) = fs::read_dir(runtime_dir) else {
        return meta_by_unit;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<SessionMetadata>(&content) else {
            // Best-effort check: if stem corresponds to missing scope, GC even if JSON was corrupted.
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                let candidate_unit = linux_scope_unit_for_id(stem);
                if !active_units.contains(&candidate_unit) {
                    let _ = fs::remove_file(&path);
                }
            }
            continue;
        };

        if !active_units.contains(&meta.unit) {
            // Do not GC while `root_pid` is alive (protects the startup window before systemd creates the scope dir).
            if !proc_root.join(meta.root_pid.to_string()).exists() {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        meta_by_unit.insert(meta.unit.clone(), meta);
    }

    meta_by_unit
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ListeningSocket {
    port: u16,
    proto: String,
    addr: String,
}

fn decode_ipv4_hex(hex: &str) -> Option<String> {
    if hex.len() != 8 {
        return None;
    }
    let val = u32::from_str_radix(hex, 16).ok()?;
    let bytes = val.to_ne_bytes();
    Some(Ipv4Addr::from(bytes).to_string())
}

fn decode_ipv6_hex(hex: &str) -> Option<String> {
    if hex.len() != 32 {
        return None;
    }
    let mut octets = [0u8; 16];
    for i in 0..4 {
        let word = u32::from_str_radix(&hex[i * 8..(i + 1) * 8], 16).ok()?;
        let bytes = word.to_ne_bytes();
        octets[i * 4..i * 4 + 4].copy_from_slice(&bytes);
    }
    Some(Ipv6Addr::from(octets).to_string())
}

fn parse_proc_net_listen_table(
    content: &str,
    proto: &str,
    is_ipv6: bool,
    out: &mut HashMap<u64, ListeningSocket>,
) {
    // Format: sl local_address rem_address st ... inode
    for line in content.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 {
            continue;
        }
        // 0A == TCP_LISTEN
        if !fields[3].eq_ignore_ascii_case("0A") {
            continue;
        }
        let Some((ip_hex, port_hex)) = fields[1].split_once(':') else {
            continue;
        };
        let Ok(port) = u16::from_str_radix(port_hex, 16) else {
            continue;
        };
        let Ok(inode) = fields[9].parse::<u64>() else {
            continue;
        };
        if inode == 0 {
            continue;
        }
        let addr = if is_ipv6 {
            decode_ipv6_hex(ip_hex)
        } else {
            decode_ipv4_hex(ip_hex)
        };
        let Some(addr) = addr else {
            continue;
        };
        out.insert(
            inode,
            ListeningSocket {
                port,
                proto: proto.to_string(),
                addr,
            },
        );
    }
}

/// Scans `<proc_root>/net/tcp{,6}` and `<proc_root>/<pid>/fd/*` to map listening sockets to PIDs.
pub fn collect_ports_for_pids(
    proc_root: &Path,
    pids: &HashSet<u32>,
) -> HashMap<u32, Vec<PortBinding>> {
    let mut result: HashMap<u32, Vec<PortBinding>> = HashMap::new();
    if pids.is_empty() {
        return result;
    }

    let mut listen_by_inode: HashMap<u64, ListeningSocket> = HashMap::new();
    if let Ok(tcp) = fs::read_to_string(proc_root.join("net/tcp")) {
        parse_proc_net_listen_table(&tcp, "tcp", false, &mut listen_by_inode);
    }
    if let Ok(tcp6) = fs::read_to_string(proc_root.join("net/tcp6")) {
        parse_proc_net_listen_table(&tcp6, "tcp6", true, &mut listen_by_inode);
    }
    if listen_by_inode.is_empty() {
        return result;
    }

    for &pid in pids {
        let fd_dir = proc_root.join(pid.to_string()).join("fd");
        let Ok(entries) = fs::read_dir(&fd_dir) else {
            continue;
        };
        let mut bindings = Vec::new();
        for entry in entries.flatten() {
            let Ok(target) = fs::read_link(entry.path()) else {
                continue;
            };
            let Some(target_str) = target.to_str() else {
                continue;
            };
            let Some(inode_str) = target_str
                .strip_prefix("socket:[")
                .and_then(|s| s.strip_suffix(']'))
            else {
                continue;
            };
            let Ok(inode) = inode_str.parse::<u64>() else {
                continue;
            };
            if let Some(sock) = listen_by_inode.get(&inode) {
                bindings.push(PortBinding {
                    port: sock.port,
                    proto: sock.proto.clone(),
                    addr: sock.addr.clone(),
                    pid,
                });
            }
        }
        if !bindings.is_empty() {
            bindings.sort_by(|a, b| {
                a.port
                    .cmp(&b.port)
                    .then_with(|| a.proto.cmp(&b.proto))
                    .then_with(|| a.addr.cmp(&b.addr))
                    .then_with(|| a.pid.cmp(&b.pid))
            });
            bindings.dedup();
            result.insert(pid, bindings);
        }
    }

    result
}

/// Runs `git -C <cwd> status --porcelain` with a hard timeout, returning `Some(dirty_lines)` or `None`.
pub fn query_git_dirty_count(cwd: &Path, timeout: Duration) -> Option<u64> {
    if !cwd.is_dir() {
        return None;
    }
    let mut child = Command::new("git")
        .args(["-C"])
        .arg(cwd)
        .args(["status", "--porcelain"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let mut stdout = child.stdout.take()?;
    let reader = thread::spawn(move || {
        let mut buf = String::new();
        let _ = stdout.read_to_string(&mut buf);
        buf
    });

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let output = reader.join().unwrap_or_default();
                if !status.success() {
                    return None;
                }
                let count = output.lines().filter(|l| !l.trim().is_empty()).count() as u64;
                return Some(count);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return None;
            }
        }
    }
}

/// Deduplicates non-empty CWDs and queries Git dirty file counts in parallel.
pub fn collect_git_dirty_counts(
    cwds: &[String],
    timeout: Duration,
) -> HashMap<String, Option<u64>> {
    let unique: Vec<String> = {
        let mut set = HashSet::new();
        cwds.iter()
            .filter(|c| !c.is_empty())
            .filter(|c| set.insert((*c).clone()))
            .cloned()
            .collect()
    };

    let mut results = HashMap::with_capacity(unique.len());
    if unique.is_empty() {
        return results;
    }
    if unique.len() == 1 {
        let cwd = unique.into_iter().next().unwrap();
        let count = query_git_dirty_count(Path::new(&cwd), timeout);
        results.insert(cwd, count);
        return results;
    }

    let handles: Vec<_> = unique
        .into_iter()
        .map(|cwd| {
            thread::spawn(move || {
                let count = query_git_dirty_count(Path::new(&cwd), timeout);
                (cwd, count)
            })
        })
        .collect();

    for h in handles {
        if let Ok((cwd, count)) = h.join() {
            results.insert(cwd, count);
        }
    }
    results
}

/// Raw listener row produced by Windows `GetExtendedTcpTable`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsTcpListenerRow {
    pub port: u16,
    pub proto: String,
    pub addr: String,
    pub pid: u32,
}

/// Filters, sorts, and deduplicates raw Windows TCP/TCPv6 listener rows against `target_pids`.
pub fn parse_windows_tcp_listeners(
    rows: &[WindowsTcpListenerRow],
    target_pids: &HashSet<u32>,
) -> HashMap<u32, Vec<PortBinding>> {
    let mut result: HashMap<u32, Vec<PortBinding>> = HashMap::new();
    for row in rows {
        if !target_pids.contains(&row.pid) {
            continue;
        }
        result.entry(row.pid).or_default().push(PortBinding {
            port: row.port,
            proto: row.proto.clone(),
            addr: row.addr.clone(),
            pid: row.pid,
        });
    }
    for bindings in result.values_mut() {
        bindings.sort_by(|a, b| {
            a.port
                .cmp(&b.port)
                .then_with(|| a.proto.cmp(&b.proto))
                .then_with(|| a.addr.cmp(&b.addr))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        bindings.dedup();
    }
    result
}

/// Dispatches port collection to the active OS backend.
pub fn collect_host_ports(proc_root: &Path, pids: &HashSet<u32>) -> HashMap<u32, Vec<PortBinding>> {
    #[cfg(target_os = "windows")]
    {
        let _ = proc_root;
        crate::platform::windows::collect_windows_ports(pids)
    }
    #[cfg(not(target_os = "windows"))]
    {
        collect_ports_for_pids(proc_root, pids)
    }
}

/// Collects a full `StatusSnapshot` using the active OS backend.
pub fn collect_host_status(paths: &CollectorPaths) -> Result<StatusSnapshot, CollectorError> {
    collect_host_status_with_options(paths, &CollectOptions::default())
}

/// Collects a `StatusSnapshot` with configurable options using the active OS backend.
pub fn collect_host_status_with_options(
    paths: &CollectorPaths,
    options: &CollectOptions<'_>,
) -> Result<StatusSnapshot, CollectorError> {
    #[cfg(target_os = "windows")]
    {
        crate::platform::windows::collect_windows_sessions(paths, options)
    }
    #[cfg(not(target_os = "windows"))]
    {
        collect_status_with_options(paths, options)
    }
}

/// Collects a full `StatusSnapshot` with default Phase 2 options (ports + deduplicated Git status).
pub fn collect_status(paths: &CollectorPaths) -> Result<StatusSnapshot, CollectorError> {
    collect_status_with_options(paths, &CollectOptions::default())
}

/// Collects a `StatusSnapshot` with configurable port/Git sampling and optional caches.
pub fn collect_status_with_options(
    paths: &CollectorPaths,
    options: &CollectOptions<'_>,
) -> Result<StatusSnapshot, CollectorError> {
    let mut active_scopes: Vec<(String, String, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&paths.app_slice_dir) {
        for entry in entries.flatten() {
            let scope_path = entry.path();
            if !scope_path.is_dir() {
                continue;
            }
            if let Some(unit) = entry.file_name().to_str()
                && let Some(id) = id_from_unit_name(unit)
            {
                active_scopes.push((id.to_string(), unit.to_string(), scope_path));
            }
        }
    }

    let active_units: HashSet<String> = active_scopes.iter().map(|(_, u, _)| u.clone()).collect();
    let mut meta_by_unit =
        load_and_gc_metadata(&paths.runtime_dir, &paths.proc_root, &active_units);

    let mut sessions = Vec::with_capacity(active_scopes.len());
    let mut all_active_pids: HashSet<u32> = HashSet::new();

    for (id, unit, scope_dir) in active_scopes {
        let meta = meta_by_unit.remove(&unit);
        let warn_ratio = meta
            .as_ref()
            .map(|m| m.warn_ratio)
            .unwrap_or(DEFAULT_WARN_RATIO);
        let root_pid = meta.as_ref().map(|m| m.root_pid);

        let stat_map = parse_keyed_u64_file(&scope_dir.join("memory.stat"));
        let events_map = parse_keyed_u64_file(&scope_dir.join("memory.events"));
        let (psi_some_avg10, psi_full_avg10) = parse_psi_avg10(&scope_dir.join("memory.pressure"));

        let memory = MemoryMetrics {
            current_bytes: read_u64_or_zero(&scope_dir.join("memory.current")),
            anon_bytes: *stat_map.get("anon").unwrap_or(&0),
            file_bytes: *stat_map.get("file").unwrap_or(&0),
            high_bytes: read_u64_opt(&scope_dir.join("memory.high")),
            max_bytes: read_u64_opt(&scope_dir.join("memory.max")),
            swap_current_bytes: read_u64_or_zero(&scope_dir.join("memory.swap.current")),
            swap_max_bytes: read_u64_opt(&scope_dir.join("memory.swap.max")),
            psi_some_avg10,
            psi_full_avg10,
            oom_kills: *events_map.get("oom_kill").unwrap_or(&0),
        };

        let pids = match read_scope_pids(&scope_dir) {
            Ok(p) => p,
            Err(e) if is_transient_proc_error(&e) => continue,
            Err(e) => {
                return Err(CollectorError::Io {
                    path: scope_dir.join("cgroup.procs").display().to_string(),
                    source: e,
                });
            }
        };

        let pid_set: HashSet<u32> = pids.iter().copied().collect();
        all_active_pids.extend(&pid_set);
        let processes: Vec<ProcessInfo> = pids
            .iter()
            .filter_map(|&pid| read_process_info(&paths.proc_root, pid, &pid_set, root_pid))
            .collect();

        let root_alive = root_pid.is_some_and(|rp| pid_set.contains(&rp));
        let tasks_current =
            read_u64_opt(&scope_dir.join("pids.current")).unwrap_or(processes.len() as u64);
        let tasks = TasksMetrics {
            current: tasks_current,
            max: read_u64_opt(&scope_dir.join("pids.max")),
        };

        let status = evaluate_health(&memory, warn_ratio);

        sessions.push(SessionSnapshot {
            id: meta.as_ref().map(|m| m.id.clone()).unwrap_or(id),
            unit,
            cwd: meta.as_ref().map(|m| m.cwd.clone()).unwrap_or_default(),
            cmd: meta.as_ref().map(|m| m.cmd.clone()).unwrap_or_default(),
            root_pid,
            root_alive,
            created_at: meta.map(|m| m.created_at),
            status,
            memory,
            tasks,
            ports: Vec::new(),
            workspace_dirty_files: None,
            processes,
        });
    }

    // Attach listening ports (from cache or fresh scan)
    let owned_ports;
    let ports_by_pid = if let Some(cached) = options.cached_ports {
        Some(cached)
    } else if options.include_ports {
        owned_ports = collect_ports_for_pids(&paths.proc_root, &all_active_pids);
        Some(&owned_ports)
    } else {
        None
    };

    if let Some(port_map) = ports_by_pid {
        for s in &mut sessions {
            let mut session_ports = Vec::new();
            for p in &s.processes {
                if let Some(pb) = port_map.get(&p.pid) {
                    session_ports.extend(pb.iter().cloned());
                }
            }
            session_ports.sort_by(|a, b| {
                a.port
                    .cmp(&b.port)
                    .then_with(|| a.proto.cmp(&b.proto))
                    .then_with(|| a.addr.cmp(&b.addr))
                    .then_with(|| a.pid.cmp(&b.pid))
            });
            session_ports.dedup();
            s.ports = session_ports;
        }
    }

    // Attach workspace Git dirty file counts (from cache or deduplicated query)
    let owned_git;
    let git_by_cwd = if let Some(cached) = options.cached_git {
        Some(cached)
    } else if options.include_git {
        let cwds: Vec<String> = sessions.iter().map(|s| s.cwd.clone()).collect();
        owned_git = collect_git_dirty_counts(&cwds, options.git_timeout);
        Some(&owned_git)
    } else {
        None
    };

    if let Some(git_map) = git_by_cwd {
        for s in &mut sessions {
            if let Some(&dirty) = git_map.get(&s.cwd) {
                s.workspace_dirty_files = dirty;
            }
        }
    }

    sessions.sort_by(|a, b| match (&a.created_at, &b.created_at) {
        (Some(ca), Some(cb)) => ca.cmp(cb).then_with(|| a.id.cmp(&b.id)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.id.cmp(&b.id),
    });

    Ok(StatusSnapshot {
        schema_version: 2,
        timestamp: now_rfc3339(),
        sessions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    struct SyntheticHost {
        _tmp: TempDir,
        paths: CollectorPaths,
    }

    struct ScopeFixture<'a> {
        id: &'a str,
        max: &'a str,
        anon: u64,
        file: u64,
        some_avg10: &'a str,
        full_avg10: &'a str,
        oom_kill: u64,
        procs: &'a [u32],
    }

    impl SyntheticHost {
        fn new() -> Self {
            let tmp = TempDir::new().unwrap();
            let app_slice_dir = tmp.path().join("cgroup/app.slice");
            let proc_root = tmp.path().join("proc");
            let runtime_dir = tmp.path().join("runtime");
            fs::create_dir_all(&app_slice_dir).unwrap();
            fs::create_dir_all(&proc_root).unwrap();
            fs::create_dir_all(&runtime_dir).unwrap();
            Self {
                _tmp: tmp,
                paths: CollectorPaths {
                    app_slice_dir,
                    proc_root,
                    runtime_dir,
                },
            }
        }

        fn add_scope(&self, f: ScopeFixture<'_>) {
            let unit = linux_scope_unit_for_id(f.id);
            let dir = self.paths.app_slice_dir.join(unit);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("memory.current"), format!("{}\n", f.anon + f.file)).unwrap();
            fs::write(dir.join("memory.max"), format!("{}\n", f.max)).unwrap();
            fs::write(dir.join("memory.high"), "max\n").unwrap();
            fs::write(dir.join("memory.swap.current"), "0\n").unwrap();
            fs::write(dir.join("memory.swap.max"), "0\n").unwrap();
            fs::write(
                dir.join("memory.stat"),
                format!("anon {}\nfile {}\n", f.anon, f.file),
            )
            .unwrap();
            fs::write(
                dir.join("memory.pressure"),
                format!(
                    "some avg10={} avg60=0.00 avg300=0.00 total=0\nfull avg10={} avg60=0.00 avg300=0.00 total=0\n",
                    f.some_avg10, f.full_avg10
                ),
            )
            .unwrap();
            fs::write(
                dir.join("memory.events"),
                format!("oom_kill {}\n", f.oom_kill),
            )
            .unwrap();
            fs::write(dir.join("pids.current"), format!("{}\n", f.procs.len())).unwrap();
            fs::write(dir.join("pids.max"), "256\n").unwrap();
            let procs_body = f
                .procs
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join("\n");
            fs::write(dir.join("cgroup.procs"), format!("{procs_body}\n")).unwrap();
        }

        fn add_proc(&self, pid: u32, ppid: u32, comm: &str, cmdline: &str, rss_kb: u64) {
            let pdir = self.paths.proc_root.join(pid.to_string());
            fs::create_dir_all(&pdir).unwrap();
            fs::write(
                pdir.join("stat"),
                format!("{pid} ({comm}) S {ppid} 100 100 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 0 0 0\n"),
            )
            .unwrap();
            fs::write(
                pdir.join("status"),
                format!("Name:\t{comm}\nVmRSS:\t{rss_kb} kB\n"),
            )
            .unwrap();
            let raw_cmd = cmdline.replace(' ', "\0");
            fs::write(pdir.join("cmdline"), raw_cmd).unwrap();
        }

        fn add_meta(&self, id: &str, root_pid: u32, created_at: &str) {
            let meta = SessionMetadata {
                id: id.to_string(),
                unit: linux_scope_unit_for_id(id),
                cwd: "/tmp/proj".to_string(),
                cmd: "claude".to_string(),
                root_pid,
                created_at: created_at.to_string(),
                warn_ratio: 0.75,
                memory_max_bytes: None,
                tasks_max: None,
                oom_kills: 0,
            };
            fs::write(
                self.paths.runtime_dir.join(format!("{id}.json")),
                serde_json::to_vec(&meta).unwrap(),
            )
            .unwrap();
        }
    }

    /// Spec: T-COL-001
    #[test]
    fn t_col_001_memory_breakdown_psi_and_warning_status() {
        let host = SyntheticHost::new();
        host.add_scope(ScopeFixture {
            id: "s1",
            max: "1000",
            anon: 760,
            file: 240,
            some_avg10: "0.50",
            full_avg10: "0.00",
            oom_kill: 0,
            procs: &[100],
        });
        host.add_proc(100, 195, "claude", "claude", 512);
        host.add_meta("s1", 100, "2026-12-06T18:00:00+08:00");

        let snap = collect_status(&host.paths).unwrap();
        assert_eq!(snap.sessions.len(), 1);
        let s = &snap.sessions[0];
        assert_eq!(s.memory.anon_bytes, 760);
        assert_eq!(s.memory.file_bytes, 240);
        assert_eq!(s.status, SessionStatus::Warning);
    }

    /// Spec: T-COL-002
    #[test]
    fn t_col_002_page_cache_immunity_and_critical_status() {
        let host = SyntheticHost::new();
        // Case A: high file cache (650/1000) but low anon (300/1000) -> Normal
        host.add_scope(ScopeFixture {
            id: "case-a",
            max: "1000",
            anon: 300,
            file: 650,
            some_avg10: "0.10",
            full_avg10: "0.00",
            oom_kill: 0,
            procs: &[101],
        });
        host.add_proc(101, 195, "rg", "rg foo", 128);
        host.add_meta("case-a", 101, "2026-12-06T18:00:01+08:00");

        // Case B: oom_kill=1 -> Critical
        host.add_scope(ScopeFixture {
            id: "case-b",
            max: "1000",
            anon: 400,
            file: 100,
            some_avg10: "0.10",
            full_avg10: "0.00",
            oom_kill: 1,
            procs: &[102],
        });
        host.add_proc(102, 195, "claude", "claude", 128);
        host.add_meta("case-b", 102, "2026-12-06T18:00:02+08:00");

        // Case C: psi full_avg10 >= 5.0 -> Critical
        host.add_scope(ScopeFixture {
            id: "case-c",
            max: "1000",
            anon: 200,
            file: 100,
            some_avg10: "1.00",
            full_avg10: "6.00",
            oom_kill: 0,
            procs: &[103],
        });
        host.add_proc(103, 195, "cargo", "cargo build", 128);
        host.add_meta("case-c", 103, "2026-12-06T18:00:03+08:00");

        let snap = collect_status(&host.paths).unwrap();
        assert_eq!(snap.sessions[0].status, SessionStatus::Normal);
        assert_eq!(snap.sessions[1].status, SessionStatus::Critical);
        assert_eq!(snap.sessions[2].status, SessionStatus::Critical);
    }

    /// Spec: T-COL-003
    #[test]
    fn t_col_003_subreaper_orphan_detection_and_parenthesized_comm() {
        let host = SyntheticHost::new();
        host.add_scope(ScopeFixture {
            id: "tree",
            max: "10000",
            anon: 500,
            file: 100,
            some_avg10: "0.00",
            full_avg10: "0.00",
            oom_kill: 0,
            procs: &[100, 101, 102],
        });
        host.add_proc(100, 195, "claude", "claude", 100);
        host.add_proc(101, 100, "npm", "npm run dev", 200);
        host.add_proc(102, 195, "node (vite)", "node vite", 300);
        host.add_meta("tree", 100, "2026-12-06T18:00:00+08:00");

        let snap = collect_status(&host.paths).unwrap();
        let procs = &snap.sessions[0].processes;
        assert_eq!(procs.len(), 3);

        let p100 = procs.iter().find(|p| p.pid == 100).unwrap();
        let p101 = procs.iter().find(|p| p.pid == 101).unwrap();
        let p102 = procs.iter().find(|p| p.pid == 102).unwrap();

        assert!(!p100.is_orphan);
        assert!(!p101.is_orphan);
        assert_eq!(p102.ppid, 195);
        assert!(p102.is_orphan);
        assert!(snap.sessions[0].root_alive);
    }

    /// Spec: T-COL-004
    #[test]
    fn t_col_004_stale_metadata_gc_and_metadataless_scope_fallback() {
        let host = SyntheticHost::new();
        host.add_meta("dead", 9999, "2026-12-06T17:00:00+08:00");
        host.add_scope(ScopeFixture {
            id: "orphan-only",
            max: "2048",
            anon: 128,
            file: 64,
            some_avg10: "0.00",
            full_avg10: "0.00",
            oom_kill: 0,
            procs: &[200],
        });
        host.add_proc(200, 195, "sleep", "sleep 300", 16);

        let snap = collect_status(&host.paths).unwrap();
        assert!(!host.paths.runtime_dir.join("dead.json").exists());
        assert_eq!(snap.sessions.len(), 1);
        assert_eq!(snap.sessions[0].id, "orphan-only");
        assert_eq!(snap.sessions[0].root_pid, None);
        assert!(!snap.sessions[0].root_alive);
        assert!(snap.sessions[0].processes[0].is_orphan);
    }

    /// Spec: T-COL-005
    #[test]
    fn t_col_005_transient_proc_enoent_tolerance() {
        let host = SyntheticHost::new();
        host.add_scope(ScopeFixture {
            id: "race",
            max: "4096",
            anon: 100,
            file: 50,
            some_avg10: "0.00",
            full_avg10: "0.00",
            oom_kill: 0,
            procs: &[300, 301],
        });
        host.add_proc(300, 195, "claude", "claude", 64);
        // Intentionally omit /proc/301 to simulate an exited PID race
        host.add_meta("race", 300, "2026-12-06T18:00:00+08:00");

        let snap = collect_status(&host.paths).unwrap();
        assert_eq!(snap.sessions.len(), 1);
        assert_eq!(snap.sessions[0].processes.len(), 1);
        assert_eq!(snap.sessions[0].processes[0].pid, 300);
    }

    /// Spec: T-COL-006
    #[test]
    fn t_col_006_startup_race_preserves_metadata_while_root_pid_alive() {
        let host = SyntheticHost::new();
        host.add_meta("starting", 400, "2026-12-06T18:00:00+08:00");
        host.add_proc(400, 195, "systemd-run", "systemd-run ...", 32);

        let snap = collect_status(&host.paths).unwrap();
        assert!(snap.sessions.is_empty());
        assert!(host.paths.runtime_dir.join("starting.json").exists());
    }

    /// Spec: T-COL-007
    #[cfg(unix)]
    #[test]
    fn t_col_007_proc_net_tcp_listen_parsing_and_pid_fd_binding() {
        use std::os::unix::fs::symlink;

        let host = SyntheticHost::new();
        host.add_scope(ScopeFixture {
            id: "web",
            max: "8192",
            anon: 200,
            file: 50,
            some_avg10: "0.00",
            full_avg10: "0.00",
            oom_kill: 0,
            procs: &[500, 501],
        });
        host.add_proc(500, 195, "claude", "claude", 64);
        host.add_proc(501, 500, "node", "node vite", 128);
        host.add_meta("web", 500, "2026-12-06T18:00:00+08:00");

        let net_dir = host.paths.proc_root.join("net");
        fs::create_dir_all(&net_dir).unwrap();
        // 0100007F:1435 -> 127.0.0.1:5173 (0A = LISTEN), 0100007F:1F90 -> 127.0.0.1:8080 (01 = ESTABLISHED, ignored)
        fs::write(
            net_dir.join("tcp"),
            concat!(
                "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
                "   0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 90001 1 0 100 0 0 10 0\n",
                "   1: 0100007F:1F90 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 90002 1 0 100 0 0 10 0\n"
            ),
        )
        .unwrap();
        // 00000000000000000000000000000000:0BB8 -> :::3000 (0A = LISTEN)
        // 00000000000000000000000001000000:0BB9 -> ::1:3001 (0A = LISTEN)
        fs::write(
            net_dir.join("tcp6"),
            concat!(
                "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
                "   0: 00000000000000000000000000000000:0BB8 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 90003 1 0 100 0 0 10 0\n",
                "   1: 00000000000000000000000001000000:0BB9 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 90004 1 0 100 0 0 10 0\n"
            ),
        )
        .unwrap();

        let fd_dir = host.paths.proc_root.join("501/fd");
        fs::create_dir_all(&fd_dir).unwrap();
        symlink("socket:[90001]", fd_dir.join("3")).unwrap();
        symlink("socket:[90002]", fd_dir.join("4")).unwrap(); // ESTABLISHED -> ignored
        symlink("socket:[90003]", fd_dir.join("5")).unwrap();
        symlink("socket:[90004]", fd_dir.join("6")).unwrap();
        symlink("/dev/null", fd_dir.join("7")).unwrap();

        let snap = collect_status(&host.paths).unwrap();
        assert_eq!(snap.sessions.len(), 1);
        assert_eq!(
            snap.sessions[0].ports,
            vec![
                PortBinding {
                    port: 3000,
                    proto: "tcp6".to_string(),
                    addr: "::".to_string(),
                    pid: 501,
                },
                PortBinding {
                    port: 3001,
                    proto: "tcp6".to_string(),
                    addr: "::1".to_string(),
                    pid: 501,
                },
                PortBinding {
                    port: 5173,
                    proto: "tcp".to_string(),
                    addr: "127.0.0.1".to_string(),
                    pid: 501,
                },
            ]
        );
    }

    /// Spec: T-COL-008
    #[test]
    fn t_col_008_deduplicated_git_dirty_counts_and_non_repo_fallback() {
        let tmp = TempDir::new().unwrap();
        let clean_repo = tmp.path().join("clean");
        let dirty_repo = tmp.path().join("dirty");
        let plain_dir = tmp.path().join("plain");
        fs::create_dir_all(&clean_repo).unwrap();
        fs::create_dir_all(&dirty_repo).unwrap();
        fs::create_dir_all(&plain_dir).unwrap();

        let init_repo = |dir: &Path| {
            let status = Command::new("git")
                .args(["init", "-q"])
                .current_dir(dir)
                .status()
                .unwrap();
            assert!(status.success());
            Command::new("git")
                .args(["config", "user.name", "test"])
                .current_dir(dir)
                .status()
                .unwrap();
            Command::new("git")
                .args(["config", "user.email", "test@example.com"])
                .current_dir(dir)
                .status()
                .unwrap();
            fs::write(dir.join("a.txt"), "hello\n").unwrap();
            Command::new("git")
                .args(["add", "a.txt"])
                .current_dir(dir)
                .status()
                .unwrap();
            Command::new("git")
                .args(["commit", "-q", "-m", "init"])
                .current_dir(dir)
                .status()
                .unwrap();
        };

        init_repo(&clean_repo);
        init_repo(&dirty_repo);
        // Create 1 modified + 1 untracked file => 2 dirty entries
        fs::write(dirty_repo.join("a.txt"), "modified\n").unwrap();
        fs::write(dirty_repo.join("b.txt"), "untracked\n").unwrap();

        let clean_str = clean_repo.display().to_string();
        let dirty_str = dirty_repo.display().to_string();
        let plain_str = plain_dir.display().to_string();

        // Pass duplicate `dirty_str` to verify deduplication
        let map = collect_git_dirty_counts(
            &[
                clean_str.clone(),
                dirty_str.clone(),
                dirty_str.clone(),
                plain_str.clone(),
            ],
            DEFAULT_GIT_TIMEOUT,
        );

        assert_eq!(map.len(), 3);
        assert_eq!(map.get(&clean_str).copied(), Some(Some(0)));
        assert_eq!(map.get(&dirty_str).copied(), Some(Some(2)));
        assert_eq!(map.get(&plain_str).copied(), Some(None));
    }

    /// Spec: T-COL-009
    #[test]
    fn t_col_009_windows_tcp_listener_parsing_and_filtering() {
        let rows = vec![
            WindowsTcpListenerRow {
                port: 5173,
                proto: "tcp".to_string(),
                addr: "127.0.0.1".to_string(),
                pid: 200,
            },
            WindowsTcpListenerRow {
                port: 3000,
                proto: "tcp6".to_string(),
                addr: "::".to_string(),
                pid: 200,
            },
            // Duplicate row should be deduplicated
            WindowsTcpListenerRow {
                port: 3000,
                proto: "tcp6".to_string(),
                addr: "::".to_string(),
                pid: 200,
            },
            // Unrelated PID should be excluded
            WindowsTcpListenerRow {
                port: 8080,
                proto: "tcp".to_string(),
                addr: "0.0.0.0".to_string(),
                pid: 999,
            },
        ];
        let pids = HashSet::from([200]);
        let map = parse_windows_tcp_listeners(&rows, &pids);

        assert_eq!(map.len(), 1);
        assert_eq!(
            map.get(&200).unwrap(),
            &vec![
                PortBinding {
                    port: 3000,
                    proto: "tcp6".to_string(),
                    addr: "::".to_string(),
                    pid: 200,
                },
                PortBinding {
                    port: 5173,
                    proto: "tcp".to_string(),
                    addr: "127.0.0.1".to_string(),
                    pid: 200,
                },
            ]
        );
    }

    /// Spec: T-COL-010
    #[cfg(windows)]
    #[test]
    fn t_col_010_windows_live_job_collection_and_gc() {
        use crate::config::EffectivePolicy;
        use crate::paths::windows_job_name_for_id;
        use crate::platform::windows::{create_guarded_job, spawn_in_job};

        let tmp = TempDir::new().unwrap();
        let runtime_dir = tmp.path().join("runtime");
        fs::create_dir_all(&runtime_dir).unwrap();

        let id = format!("coltest-{}", std::process::id());
        let unit = windows_job_name_for_id(&id);
        let policy = EffectivePolicy {
            memory_max_bytes: 256 * 1024 * 1024,
            tasks_max: 32,
            ..EffectivePolicy::default()
        };
        let guarded = create_guarded_job(&unit, &policy).unwrap();
        let mut child = spawn_in_job(
            &guarded.job,
            &[
                "cmd".to_string(),
                "/C".to_string(),
                "ping -n 6 127.0.0.1 >NUL".to_string(),
            ],
            &[],
        )
        .unwrap();

        let live_meta = SessionMetadata {
            id: id.clone(),
            unit: unit.clone(),
            cwd: tmp.path().display().to_string(),
            cmd: "cmd ping".to_string(),
            root_pid: child.id(),
            created_at: now_rfc3339(),
            warn_ratio: 0.75,
            memory_max_bytes: Some(policy.memory_max_bytes),
            tasks_max: Some(policy.tasks_max),
            oom_kills: 0,
        };
        fs::write(
            runtime_dir.join(format!("{id}.json")),
            serde_json::to_vec(&live_meta).unwrap(),
        )
        .unwrap();

        // Stale metadata entry whose Job Object does not exist and root_pid is dead
        let stale_meta = SessionMetadata {
            id: "stale-dead".to_string(),
            unit: windows_job_name_for_id("stale-dead-nonexistent"),
            cwd: tmp.path().display().to_string(),
            cmd: "old".to_string(),
            root_pid: u32::MAX - 1,
            created_at: now_rfc3339(),
            warn_ratio: 0.75,
            memory_max_bytes: Some(policy.memory_max_bytes),
            tasks_max: Some(policy.tasks_max),
            oom_kills: 0,
        };
        let stale_path = runtime_dir.join("stale-dead.json");
        fs::write(&stale_path, serde_json::to_vec(&stale_meta).unwrap()).unwrap();

        let paths = CollectorPaths {
            app_slice_dir: tmp.path().join("unused"),
            proc_root: tmp.path().join("unused_proc"),
            runtime_dir: runtime_dir.clone(),
        };
        let opts = CollectOptions {
            include_ports: false,
            include_git: false,
            ..CollectOptions::default()
        };
        let snap = collect_host_status_with_options(&paths, &opts).unwrap();
        assert!(!stale_path.exists());
        assert_eq!(snap.sessions.len(), 1);
        assert_eq!(snap.sessions[0].id, id);
        assert_eq!(snap.sessions[0].root_pid, Some(child.id()));
        assert!(snap.sessions[0].root_alive);
        assert!(snap.sessions[0].memory.max_bytes == Some(policy.memory_max_bytes));
        assert!(!snap.sessions[0].processes.is_empty());

        let _ = child.kill();
        let _ = child.wait();
        drop(guarded);
    }
}
