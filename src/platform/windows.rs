//! Native Windows implementation backed by Named Job Objects, IOCP, and Win32 APIs.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;

use windows_sys::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessCommandLineInformation,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, UNICODE_STRING,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID,
    MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows_sys::Win32::System::Console::{
    CTRL_BREAK_EVENT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, GenerateConsoleCtrlEvent, GetConsoleMode,
    GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleCtrlHandler, SetConsoleMode,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::IO::{CreateIoCompletionPort, GetQueuedCompletionStatus};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
    JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_ASSOCIATE_COMPLETION_PORT, JOBOBJECT_BASIC_PROCESS_ID_LIST,
    JOBOBJECT_CPU_RATE_CONTROL_INFORMATION, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectAssociateCompletionPortInformation,
    JobObjectBasicProcessIdList, JobObjectCpuRateControlInformation,
    JobObjectExtendedLimitInformation, OpenJobObjectW, QueryInformationJobObject,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::SystemInformation::{
    GetNativeSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, OSVERSIONINFOW, SYSTEM_INFO,
};
use windows_sys::Win32::System::SystemServices::{
    JOB_OBJECT_MSG_JOB_MEMORY_LIMIT, JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT, JOB_OBJECT_QUERY,
    JOB_OBJECT_TERMINATE,
};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, GetCurrentProcess, GetExitCodeProcess, OpenProcess, OpenThread,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, ResumeThread, THREAD_SUSPEND_RESUME,
    TerminateProcess,
};

use crate::collector::{
    CollectOptions, CollectorError, CollectorPaths, MemoryMetrics, PortBinding, ProcessInfo,
    SessionSnapshot, StatusSnapshot, TasksMetrics, WindowsTcpListenerRow, collect_git_dirty_counts,
    evaluate_health, parse_windows_tcp_listeners,
};
use crate::config::{DEFAULT_WARN_RATIO, EffectivePolicy, OomPolicy, cpu_quota_to_windows_rate};
use crate::doctor::WindowsHostEnvironment;
use crate::launcher::SessionMetadata;
use crate::paths::{atomic_write_file, now_rfc3339, windows_job_name_for_id};
use crate::platform::SignalMode;

const STILL_ACTIVE: u32 = 259;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlGetVersion(lp_version_information: *mut OSVERSIONINFOW) -> i32;
}

/// RAII wrapper around a Win32 `HANDLE` that closes it on drop.
pub struct WinHandle(HANDLE);

// SAFETY: Win32 kernel object handles (Job, IOCP) are thread-safe to transfer across threads.
unsafe impl Send for WinHandle {}
// SAFETY: Shared references only pass the handle value into thread-safe kernel APIs.
unsafe impl Sync for WinHandle {}

impl WinHandle {
    pub fn from_raw(raw: HANDLE) -> Option<Self> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(raw))
        }
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for WinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is an owned valid Win32 handle.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn last_error_string() -> String {
    // SAFETY: Always safe to read thread-local Win32 last error code.
    let code = unsafe { GetLastError() };
    format!("Win32 error {code}")
}

/// Returns total logical CPU count on the Windows host (minimum 1).
pub fn logical_cpu_count() -> u32 {
    let mut info = SYSTEM_INFO::default();
    // SAFETY: `info` is a valid initialized output buffer.
    unsafe {
        GetNativeSystemInfo(&mut info);
    }
    info.dwNumberOfProcessors.max(1)
}

/// RAII guard that snapshots and restores Windows console modes for stdin and stdout.
/// Safe no-op when handles are redirected or not attached to a console.
pub struct ConsoleModeGuard {
    stdin: Option<(HANDLE, u32)>,
    stdout: Option<(HANDLE, u32)>,
}

impl ConsoleModeGuard {
    fn capture_handle(std_id: u32) -> Option<(HANDLE, u32)> {
        // SAFETY: Standard console API query on process standard handle.
        unsafe {
            let h = GetStdHandle(std_id);
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut mode = 0u32;
            if GetConsoleMode(h, &mut mode) != 0 {
                Some((h, mode))
            } else {
                None
            }
        }
    }

    pub fn capture_stdio() -> Self {
        Self {
            stdin: Self::capture_handle(STD_INPUT_HANDLE),
            stdout: Self::capture_handle(STD_OUTPUT_HANDLE),
        }
    }

    pub fn is_active(&self) -> bool {
        self.stdin.is_some() || self.stdout.is_some()
    }
}

impl Drop for ConsoleModeGuard {
    fn drop(&mut self) {
        // SAFETY: Restores modes previously captured from the same console handles.
        unsafe {
            if let Some((h, mode)) = self.stdin {
                let _ = SetConsoleMode(h, mode);
            }
            if let Some((h, mode)) = self.stdout {
                let _ = SetConsoleMode(h, mode);
            }
        }
    }
}

/// RAII guard that ignores `Ctrl+C` in the supervising launcher while waiting for a child.
/// IMPORTANT: Construct this **after** spawning the child so the child does NOT inherit `IGNORE`.
pub struct CtrlHandlerGuard {
    installed: bool,
}

impl CtrlHandlerGuard {
    pub fn ignore_ctrl_c() -> Self {
        // SAFETY: Passing `None` with `TRUE` toggles ignoring Ctrl+C for this process.
        let ok = unsafe { SetConsoleCtrlHandler(None, 1) } != 0;
        Self { installed: ok }
    }
}

impl Drop for CtrlHandlerGuard {
    fn drop(&mut self) {
        if self.installed {
            // SAFETY: Restores default Ctrl+C handling for this process.
            unsafe {
                let _ = SetConsoleCtrlHandler(None, 0);
            }
        }
    }
}

/// Active Windows Job Object paired with its IOCP completion port handle.
pub struct GuardedJob {
    pub job: WinHandle,
    pub iocp: WinHandle,
    pub name: String,
}

/// Creates a Named Job Object configured with hard memory, process count, kill-on-close,
/// optional CPU hard cap, and an associated IOCP for OOM notifications.
pub fn create_guarded_job(job_name: &str, policy: &EffectivePolicy) -> Result<GuardedJob, String> {
    let wide = to_wide_null(job_name);
    // SAFETY: `wide` is NUL-terminated UTF-16; default security attributes apply.
    let raw_job = unsafe { CreateJobObjectW(ptr::null(), wide.as_ptr()) };
    let job = WinHandle::from_raw(raw_job).ok_or_else(|| {
        format!(
            "CreateJobObjectW({job_name}) failed: {}",
            last_error_string()
        )
    })?;

    let mut ext = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    ext.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_JOB_MEMORY
        | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    ext.JobMemoryLimit = usize::try_from(policy.memory_max_bytes).unwrap_or(usize::MAX);
    ext.BasicLimitInformation.ActiveProcessLimit =
        policy.tasks_max.clamp(1, u32::MAX as u64) as u32;

    // SAFETY: `ext` matches `JobObjectExtendedLimitInformation` size and layout.
    let ok = unsafe {
        SetInformationJobObject(
            job.raw(),
            JobObjectExtendedLimitInformation,
            &ext as *const _ as *const c_void,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        return Err(format!(
            "SetInformationJobObject(ExtendedLimit) failed: {}",
            last_error_string()
        ));
    }

    if let Some(ref quota) = policy.cpu_quota {
        let rate = cpu_quota_to_windows_rate(quota, logical_cpu_count())
            .map_err(|e| format!("invalid cpu_quota `{quota}`: {e}"))?;
        let cpu_info = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
            ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
            Anonymous: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0 { CpuRate: rate },
        };
        // SAFETY: `cpu_info` matches `JobObjectCpuRateControlInformation`.
        let cpu_ok = unsafe {
            SetInformationJobObject(
                job.raw(),
                JobObjectCpuRateControlInformation,
                &cpu_info as *const _ as *const c_void,
                size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
            )
        };
        if cpu_ok == 0 {
            return Err(format!(
                "SetInformationJobObject(CpuRateControl) failed: {}",
                last_error_string()
            ));
        }
    }

    // SAFETY: Creates a standalone IOCP with 1 concurrent thread.
    let raw_iocp = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, ptr::null_mut(), 0, 1) };
    let iocp = WinHandle::from_raw(raw_iocp)
        .ok_or_else(|| format!("CreateIoCompletionPort failed: {}", last_error_string()))?;

    let assoc = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
        CompletionKey: job.raw(),
        CompletionPort: iocp.raw(),
    };
    // SAFETY: `assoc` matches `JobObjectAssociateCompletionPortInformation`.
    let assoc_ok = unsafe {
        SetInformationJobObject(
            job.raw(),
            JobObjectAssociateCompletionPortInformation,
            &assoc as *const _ as *const c_void,
            size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>() as u32,
        )
    };
    if assoc_ok == 0 {
        return Err(format!(
            "SetInformationJobObject(AssociateCompletionPort) failed: {}",
            last_error_string()
        ));
    }

    Ok(GuardedJob {
        job,
        iocp,
        name: job_name.to_string(),
    })
}

/// Resumes all threads owned by `pid` (used after spawning with `CREATE_SUSPENDED`).
fn resume_process_threads(pid: u32) -> Result<usize, String> {
    // SAFETY: Creates a thread snapshot handle owned by this function.
    let raw_snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    let snap = WinHandle::from_raw(raw_snap).ok_or_else(|| {
        format!(
            "CreateToolhelp32Snapshot(THREAD) failed: {}",
            last_error_string()
        )
    })?;

    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    let mut resumed = 0usize;

    // SAFETY: `entry.dwSize` is initialized as required by Toolhelp32.
    unsafe {
        if Thread32First(snap.raw(), &mut entry) != 0 {
            loop {
                if entry.th32OwnerProcessID == pid {
                    let raw_thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if let Some(th) = WinHandle::from_raw(raw_thread)
                        && ResumeThread(th.raw()) != u32::MAX
                    {
                        resumed += 1;
                    }
                }
                if Thread32Next(snap.raw(), &mut entry) == 0 {
                    break;
                }
            }
        }
    }

    if resumed == 0 {
        return Err(format!("failed to resume any thread for pid {pid}"));
    }
    Ok(resumed)
}

/// Spawns `cmd` suspended, assigns it to `job`, injects env vars, and resumes its thread(s).
/// On failure before resume, terminates the suspended child to avoid leaking processes.
pub fn spawn_in_job(
    job: &WinHandle,
    cmd: &[String],
    env_vars: &[(&str, String)],
) -> Result<Child, String> {
    let mut command = Command::new(&cmd[0]);
    command
        .args(&cmd[1..])
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .creation_flags(CREATE_SUSPENDED);
    for (k, v) in env_vars {
        command.env(k, v);
    }

    let mut child = command
        .spawn()
        .map_err(|e| format!("failed to spawn `{}`: {e}", cmd[0]))?;

    let raw_proc = child.as_raw_handle() as HANDLE;
    // SAFETY: `job.raw()` and `raw_proc` are valid owned handles for this scope.
    let assigned = unsafe { AssignProcessToJobObject(job.raw(), raw_proc) };
    if assigned == 0 {
        let err = last_error_string();
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("AssignProcessToJobObject failed: {err}"));
    }

    if let Err(err) = resume_process_threads(child.id()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(err);
    }

    Ok(child)
}

/// Background IOCP monitor handle for tracking Job Object OOM notifications and optional kill policy.
pub struct IocpMonitor {
    stop: Arc<AtomicBool>,
    pub oom_kills: Arc<AtomicU64>,
    join: Option<thread::JoinHandle<()>>,
}

impl IocpMonitor {
    pub fn start(
        job_raw: HANDLE,
        iocp_raw: HANDLE,
        oom_policy: OomPolicy,
        meta_path: std::path::PathBuf,
        initial_meta: SessionMetadata,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let oom_kills = Arc::new(AtomicU64::new(initial_meta.oom_kills));
        let stop_bg = Arc::clone(&stop);
        let oom_bg = Arc::clone(&oom_kills);
        let job_addr = job_raw as usize;
        let iocp_addr = iocp_raw as usize;

        let join = thread::spawn(move || {
            let job_handle = job_addr as HANDLE;
            let iocp_handle = iocp_addr as HANDLE;
            let mut meta = initial_meta;

            while !stop_bg.load(Ordering::Relaxed) {
                let mut msg_id: u32 = 0;
                let mut completion_key: usize = 0;
                let mut overlapped: *mut windows_sys::Win32::System::IO::OVERLAPPED =
                    ptr::null_mut();

                // SAFETY: Polls owned IOCP with 100ms timeout while caller keeps handles alive until join.
                let ok = unsafe {
                    GetQueuedCompletionStatus(
                        iocp_handle,
                        &mut msg_id,
                        &mut completion_key,
                        &mut overlapped,
                        100,
                    )
                };
                if ok == 0 {
                    continue;
                }
                if msg_id == JOB_OBJECT_MSG_JOB_MEMORY_LIMIT
                    || msg_id == JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT
                {
                    let count = oom_bg.fetch_add(1, Ordering::Relaxed) + 1;
                    meta.oom_kills = count;
                    if let Ok(bytes) = serde_json::to_vec_pretty(&meta) {
                        let _ = atomic_write_file(&meta_path, &bytes);
                    }
                    if oom_policy == OomPolicy::Kill {
                        // SAFETY: Terminates the Job Object upon hitting memory limit under `oom_policy = kill`.
                        unsafe {
                            let _ = TerminateJobObject(job_handle, 137);
                        }
                    }
                }
            }
        });

        Self {
            stop,
            oom_kills,
            join: Some(join),
        }
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for IocpMonitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Checks via `IsProcessInJob` whether the current process belongs to any active `agent-box` Job Object.
pub fn detect_windows_job_nesting(runtime_dir: &Path) -> Option<String> {
    let mut in_any = 0;
    // SAFETY: Queries whether current process is inside any Job Object.
    let ok = unsafe { IsProcessInJob(GetCurrentProcess(), ptr::null_mut(), &mut in_any) };
    if ok == 0 || in_any == 0 {
        return None;
    }

    let entries = fs::read_dir(runtime_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<SessionMetadata>(&text) else {
            continue;
        };
        let wide = to_wide_null(&meta.unit);
        // SAFETY: Opens existing Named Job Object read-only to test membership.
        let raw_job = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, wide.as_ptr()) };
        if let Some(job) = WinHandle::from_raw(raw_job) {
            let mut in_this = 0;
            let res = unsafe { IsProcessInJob(GetCurrentProcess(), job.raw(), &mut in_this) };
            if res != 0 && in_this != 0 {
                return Some(meta.id);
            }
        }
    }
    None
}

/// Returns `true` if a Named Job Object exists and can be opened for querying.
pub fn windows_job_exists(unit: &str) -> bool {
    let wide = to_wide_null(unit);
    // SAFETY: Read-only handle open check; immediately closed on drop.
    let raw = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, wide.as_ptr()) };
    WinHandle::from_raw(raw).is_some()
}

/// Queries active PIDs inside a Named Job Object.
pub fn list_windows_job_pids(unit: &str) -> Result<Vec<u32>, String> {
    let wide = to_wide_null(unit);
    // SAFETY: Opens Named Job Object with query permissions.
    let raw = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, wide.as_ptr()) };
    let job = WinHandle::from_raw(raw)
        .ok_or_else(|| format!("OpenJobObjectW({unit}) failed: {}", last_error_string()))?;
    query_job_pids(&job)
}

fn query_job_pids(job: &WinHandle) -> Result<Vec<u32>, String> {
    let mut cap_entries = 64usize;
    loop {
        let header_size = size_of::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
        let extra_entries = cap_entries.saturating_sub(1);
        let total_usize =
            (header_size + extra_entries * size_of::<usize>()).div_ceil(size_of::<usize>());
        let mut buf = vec![0usize; total_usize];
        let buf_bytes = (buf.len() * size_of::<usize>()) as u32;
        let mut ret_len = 0u32;

        // SAFETY: `buf` is aligned to `usize` and sized to hold header + `cap_entries` PIDs.
        let ok = unsafe {
            QueryInformationJobObject(
                job.raw(),
                JobObjectBasicProcessIdList,
                buf.as_mut_ptr() as *mut c_void,
                buf_bytes,
                &mut ret_len,
            )
        };
        let list_ptr = buf.as_ptr() as *const JOBOBJECT_BASIC_PROCESS_ID_LIST;
        let (assigned, listed) = unsafe {
            (
                (*list_ptr).NumberOfAssignedProcesses as usize,
                (*list_ptr).NumberOfProcessIdsInList as usize,
            )
        };

        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_MORE_DATA && assigned >= cap_entries {
                cap_entries = assigned + 16;
                continue;
            }
            if err == ERROR_MORE_DATA {
                cap_entries *= 2;
                continue;
            }
            return Err(format!(
                "QueryInformationJobObject(ProcessIdList) failed: Win32 error {err}"
            ));
        }

        let mut pids = Vec::with_capacity(listed);
        unsafe {
            let pid_base = ptr::addr_of!((*list_ptr).ProcessIdList) as *const usize;
            for i in 0..listed {
                let raw_pid = *pid_base.add(i);
                if raw_pid > 0 && raw_pid <= u32::MAX as usize {
                    pids.push(raw_pid as u32);
                }
            }
        }
        pids.sort_unstable();
        pids.dedup();
        return Ok(pids);
    }
}

fn query_job_limits(job: &WinHandle) -> (Option<u64>, Option<u64>) {
    let mut ext = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    let mut ret_len = 0u32;
    // SAFETY: `ext` matches `JobObjectExtendedLimitInformation`.
    let ok = unsafe {
        QueryInformationJobObject(
            job.raw(),
            JobObjectExtendedLimitInformation,
            &mut ext as *mut _ as *mut c_void,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            &mut ret_len,
        )
    };
    if ok == 0 {
        return (None, None);
    }
    let flags = ext.BasicLimitInformation.LimitFlags;
    let mem_max = if flags & JOB_OBJECT_LIMIT_JOB_MEMORY != 0 && ext.JobMemoryLimit > 0 {
        Some(ext.JobMemoryLimit as u64)
    } else {
        None
    };
    let tasks_max = if flags & JOB_OBJECT_LIMIT_ACTIVE_PROCESS != 0
        && ext.BasicLimitInformation.ActiveProcessLimit > 0
    {
        Some(ext.BasicLimitInformation.ActiveProcessLimit as u64)
    } else {
        None
    };
    (mem_max, tasks_max)
}

/// Terminates all processes in the named Windows Job Object atomically.
pub fn terminate_windows_job(unit: &str) -> Result<(), String> {
    let wide = to_wide_null(unit);
    // SAFETY: Opens Named Job Object with terminate permission.
    let raw = unsafe { OpenJobObjectW(JOB_OBJECT_TERMINATE | JOB_OBJECT_QUERY, 0, wide.as_ptr()) };
    let job = WinHandle::from_raw(raw)
        .ok_or_else(|| format!("OpenJobObjectW({unit}) failed: {}", last_error_string()))?;
    // SAFETY: Terminates all processes assigned to `job`.
    let ok = unsafe { TerminateJobObject(job.raw(), 1) };
    if ok == 0 {
        return Err(format!(
            "TerminateJobObject({unit}) failed: {}",
            last_error_string()
        ));
    }
    Ok(())
}

/// Terminates a single PID on Windows using `SignalMode`.
pub fn signal_windows_pid(pid: u32, mode: SignalMode) -> Result<(), io::Error> {
    if !is_process_alive(pid) {
        return Ok(());
    }

    if mode == SignalMode::Graceful {
        // Best-effort console break if `pid` is a console process group leader; fall back to TerminateProcess.
        // SAFETY: Passing a non-zero group PID targets only that group if valid.
        let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) };
        if sent != 0 {
            return Ok(());
        }
    }

    // SAFETY: Opens process with terminate right only.
    let raw = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    let Some(proc_handle) = WinHandle::from_raw(raw) else {
        if !is_process_alive(pid) {
            return Ok(());
        }
        return Err(io::Error::last_os_error());
    };

    // SAFETY: `proc_handle` owns `PROCESS_TERMINATE` access.
    let ok = unsafe { TerminateProcess(proc_handle.raw(), 1) };
    if ok == 0 {
        if !is_process_alive(pid) {
            return Ok(());
        }
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Returns `true` if `pid` currently exists and has not exited (`STILL_ACTIVE`).
pub fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: Opens process with minimal query permission.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    let Some(handle) = WinHandle::from_raw(raw) else {
        return false;
    };
    let mut exit_code = 0u32;
    // SAFETY: Queries exit code from valid owned handle.
    let ok = unsafe { GetExitCodeProcess(handle.raw(), &mut exit_code) };
    ok != 0 && exit_code == STILL_ACTIVE
}

fn snapshot_process_parents() -> HashMap<u32, (u32, String)> {
    let mut map = HashMap::new();
    // SAFETY: Captures system-wide process snapshot for parent PID + exe name.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    let Some(snap) = WinHandle::from_raw(raw) else {
        return map;
    };

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    unsafe {
        if Process32FirstW(snap.raw(), &mut entry) != 0 {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
                map.insert(entry.th32ProcessID, (entry.th32ParentProcessID, exe));
                if Process32NextW(snap.raw(), &mut entry) == 0 {
                    break;
                }
            }
        }
    }
    map
}

fn query_process_memory(handle: HANDLE) -> (u64, u64) {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: `PROCESS_MEMORY_COUNTERS_EX` begins with the exact fields of `PROCESS_MEMORY_COUNTERS`.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            handle,
            &mut counters as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
    };
    if ok == 0 {
        return (0, 0);
    }
    (counters.PrivateUsage as u64, counters.WorkingSetSize as u64)
}

fn query_process_cmdline(handle: HANDLE) -> Option<String> {
    let mut buf_u64 = vec![0u64; 128]; // 1024 bytes, 8-byte aligned
    loop {
        let mut needed: u32 = 0;
        let len_bytes = (buf_u64.len() * size_of::<u64>()) as u32;
        // SAFETY: Queries `ProcessCommandLineInformation` into aligned buffer.
        let status = unsafe {
            NtQueryInformationProcess(
                handle,
                ProcessCommandLineInformation,
                buf_u64.as_mut_ptr() as *mut c_void,
                len_bytes,
                &mut needed,
            )
        };
        const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
        const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023_u32 as i32;
        const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005_u32 as i32;

        if status == STATUS_INFO_LENGTH_MISMATCH
            || status == STATUS_BUFFER_TOO_SMALL
            || status == STATUS_BUFFER_OVERFLOW
        {
            let target_bytes = (needed as usize).max(len_bytes as usize * 2);
            if target_bytes > 1024 * 1024 {
                return None;
            }
            buf_u64.resize(target_bytes.div_ceil(size_of::<u64>()), 0);
            continue;
        }
        if status < 0 {
            return None;
        }
        let us = unsafe { &*(buf_u64.as_ptr() as *const UNICODE_STRING) };
        if us.Buffer.is_null() || us.Length == 0 {
            return None;
        }
        let char_count = (us.Length as usize) / 2;
        let slice = unsafe { std::slice::from_raw_parts(us.Buffer, char_count) };
        let s = String::from_utf16_lossy(slice).trim().to_string();
        return if s.is_empty() { None } else { Some(s) };
    }
}

/// Collects listening TCP/TCPv6 ports for `pids` via `GetExtendedTcpTable`.
pub fn collect_windows_ports(pids: &HashSet<u32>) -> HashMap<u32, Vec<PortBinding>> {
    if pids.is_empty() {
        return HashMap::new();
    }
    let mut rows = Vec::new();
    collect_tcp4_listeners(&mut rows);
    collect_tcp6_listeners(&mut rows);
    parse_windows_tcp_listeners(&rows, pids)
}

fn collect_tcp4_listeners(out: &mut Vec<WindowsTcpListenerRow>) {
    let mut size: u32 = 4096;
    loop {
        let mut buf = vec![0u32; (size as usize).div_ceil(size_of::<u32>())];
        // SAFETY: Queries IPv4 TCP listener table into 4-byte aligned buffer.
        let rc = unsafe {
            GetExtendedTcpTable(
                buf.as_mut_ptr() as *mut c_void,
                &mut size,
                0,
                AF_INET as u32,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if rc == ERROR_INSUFFICIENT_BUFFER {
            if size > 16 * 1024 * 1024 {
                return;
            }
            continue;
        }
        if rc != 0 {
            return;
        }
        let table = buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
        let count = unsafe { ptr::addr_of!((*table).dwNumEntries).read_unaligned() as usize };
        let base = unsafe { ptr::addr_of!((*table).table) as *const MIB_TCPROW_OWNER_PID };
        for i in 0..count {
            let row = unsafe { base.add(i).read_unaligned() };
            let addr = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes()).to_string();
            let port = u16::from_be((row.dwLocalPort & 0xffff) as u16);
            out.push(WindowsTcpListenerRow {
                port,
                proto: "tcp".to_string(),
                addr,
                pid: row.dwOwningPid,
            });
        }
        return;
    }
}

fn collect_tcp6_listeners(out: &mut Vec<WindowsTcpListenerRow>) {
    let mut size: u32 = 4096;
    loop {
        let mut buf = vec![0u32; (size as usize).div_ceil(size_of::<u32>())];
        // SAFETY: Queries IPv6 TCP listener table into 4-byte aligned buffer.
        let rc = unsafe {
            GetExtendedTcpTable(
                buf.as_mut_ptr() as *mut c_void,
                &mut size,
                0,
                AF_INET6 as u32,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if rc == ERROR_INSUFFICIENT_BUFFER {
            if size > 16 * 1024 * 1024 {
                return;
            }
            continue;
        }
        if rc != 0 {
            return;
        }
        let table = buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID;
        let count = unsafe { ptr::addr_of!((*table).dwNumEntries).read_unaligned() as usize };
        let base = unsafe { ptr::addr_of!((*table).table) as *const MIB_TCP6ROW_OWNER_PID };
        for i in 0..count {
            let row = unsafe { base.add(i).read_unaligned() };
            let addr = Ipv6Addr::from(row.ucLocalAddr).to_string();
            let port = u16::from_be((row.dwLocalPort & 0xffff) as u16);
            out.push(WindowsTcpListenerRow {
                port,
                proto: "tcp6".to_string(),
                addr,
                pid: row.dwOwningPid,
            });
        }
        return;
    }
}

/// Discovers active Windows Named Job Object sessions from `paths.runtime_dir`,
/// garbage-collects stale metadata, and assembles a `StatusSnapshot`.
pub fn collect_windows_sessions(
    paths: &CollectorPaths,
    options: &CollectOptions<'_>,
) -> Result<StatusSnapshot, CollectorError> {
    let mut sessions = Vec::new();
    let mut all_active_pids: HashSet<u32> = HashSet::new();
    let proc_snapshot = snapshot_process_parents();

    if let Ok(entries) = fs::read_dir(&paths.runtime_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(meta) = serde_json::from_str::<SessionMetadata>(&text) else {
                let _ = fs::remove_file(&path);
                continue;
            };

            let job_name = if meta.unit.starts_with("Local\\") {
                meta.unit.clone()
            } else {
                windows_job_name_for_id(&meta.id)
            };
            let wide = to_wide_null(&job_name);
            // SAFETY: Opens existing Named Job Object with query access only.
            let raw_job = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, wide.as_ptr()) };
            let Some(job) = WinHandle::from_raw(raw_job) else {
                if !is_process_alive(meta.root_pid) {
                    let _ = fs::remove_file(&path);
                }
                continue;
            };

            let pids = match query_job_pids(&job) {
                Ok(p) => p,
                Err(_) => continue,
            };
            let pid_set: HashSet<u32> = pids.iter().copied().collect();
            all_active_pids.extend(&pid_set);

            let (job_mem_max, job_tasks_max) = query_job_limits(&job);
            let max_bytes = job_mem_max.or(meta.memory_max_bytes);
            let tasks_max = job_tasks_max.or(meta.tasks_max);

            let mut total_private = 0u64;
            let mut processes = Vec::with_capacity(pids.len());
            for &pid in &pids {
                let (ppid, exe_name) = proc_snapshot
                    .get(&pid)
                    .cloned()
                    .unwrap_or((0, String::from("<unknown>")));

                let (priv_bytes, wss_bytes, cmd) = {
                    let raw_proc =
                        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
                    if let Some(ph) = WinHandle::from_raw(raw_proc) {
                        let (pr, ws) = query_process_memory(ph.raw());
                        let cmdline = query_process_cmdline(ph.raw()).unwrap_or(exe_name);
                        (pr, ws, cmdline)
                    } else {
                        (0, 0, exe_name)
                    }
                };
                total_private = total_private.saturating_add(priv_bytes);
                let is_orphan = !pid_set.contains(&ppid) && pid != meta.root_pid;
                processes.push(ProcessInfo {
                    pid,
                    ppid,
                    cmd,
                    rss_bytes: wss_bytes,
                    is_orphan,
                });
            }

            let root_alive = pid_set.contains(&meta.root_pid);
            let warn_ratio = if meta.warn_ratio.is_finite() && meta.warn_ratio > 0.0 {
                meta.warn_ratio
            } else {
                DEFAULT_WARN_RATIO
            };
            let memory = MemoryMetrics {
                current_bytes: total_private,
                anon_bytes: total_private,
                file_bytes: 0,
                high_bytes: None,
                max_bytes,
                swap_current_bytes: 0,
                swap_max_bytes: None,
                psi_some_avg10: 0.0,
                psi_full_avg10: 0.0,
                oom_kills: meta.oom_kills,
            };
            let tasks = TasksMetrics {
                current: processes.len() as u64,
                max: tasks_max,
            };
            let status = evaluate_health(&memory, warn_ratio);

            sessions.push(SessionSnapshot {
                id: meta.id,
                unit: job_name,
                cwd: meta.cwd,
                cmd: meta.cmd,
                root_pid: Some(meta.root_pid),
                root_alive,
                created_at: Some(meta.created_at),
                status,
                memory,
                tasks,
                ports: Vec::new(),
                workspace_dirty_files: None,
                processes,
            });
        }
    }

    // Attach listening ports (from cache or fresh Win32 query)
    let owned_ports;
    let ports_by_pid = if let Some(cached) = options.cached_ports {
        Some(cached)
    } else if options.include_ports {
        owned_ports = collect_windows_ports(&all_active_pids);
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

    // Attach workspace Git dirty counts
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

/// Probes the live Windows host environment for `agent-box doctor`.
pub fn probe_windows_host_environment() -> WindowsHostEnvironment {
    let os_version = {
        let mut info = OSVERSIONINFOW {
            dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
            ..Default::default()
        };
        // SAFETY: `RtlGetVersion` writes exact OS version without manifest spoofing.
        let status = unsafe { RtlGetVersion(&mut info) };
        if status == 0 {
            Some((info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber))
        } else {
            None
        }
    };

    let job_object_api = (|| -> Result<(), String> {
        let probe_name = format!("Local\\agent-box-doctor-{}", std::process::id());
        let policy = EffectivePolicy {
            memory_max_bytes: 256 * 1024 * 1024,
            tasks_max: 64,
            ..EffectivePolicy::default()
        };
        let guarded = create_guarded_job(&probe_name, &policy)?;
        let _ = query_job_limits(&guarded.job);
        Ok(())
    })();

    let (total_phys_bytes, avail_phys_bytes) = {
        let mut ms = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: `ms.dwLength` is initialized as required.
        let ok = unsafe { GlobalMemoryStatusEx(&mut ms) };
        if ok != 0 {
            (Some(ms.ullTotalPhys), Some(ms.ullAvailPhys))
        } else {
            (None, None)
        }
    };

    let console_vt_ok = unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            true
        } else {
            let mut mode = 0u32;
            if GetConsoleMode(h, &mut mode) == 0 {
                // Redirected / non-console output does not need VT mode.
                true
            } else if mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0 {
                true
            } else {
                // Probe whether enabling VT succeeds (without leaving it modified).
                let can_enable = SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0;
                if can_enable {
                    let _ = SetConsoleMode(h, mode);
                }
                can_enable
            }
        }
    };

    let runtime_dir = crate::paths::default_runtime_dir();
    let runtime_dir_writable = (|| -> Result<String, String> {
        fs::create_dir_all(&runtime_dir)
            .map_err(|e| format!("cannot create {}: {e}", runtime_dir.display()))?;
        let probe = runtime_dir.join(format!(".doctor-probe-{}.tmp", std::process::id()));
        fs::write(&probe, b"ok").map_err(|e| format!("cannot write {}: {e}", probe.display()))?;
        let _ = fs::remove_file(&probe);
        Ok(runtime_dir.display().to_string())
    })();

    WindowsHostEnvironment {
        os_version,
        job_object_api,
        total_phys_bytes,
        avail_phys_bytes,
        console_vt_ok,
        runtime_dir_writable,
        logical_cpus: logical_cpu_count(),
    }
}
