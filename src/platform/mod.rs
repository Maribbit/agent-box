//! Platform abstraction boundary.
//!
//! Currently implements:
//! - `linux`: Linux / WSL2 (`systemd --user`, `cgroups v2`, `/proc`, `termios`)
//! - `windows`: Native Windows (Named Job Objects, IOCP, Win32 APIs, Console mode)
//!
//! Future extension point: `macos` (degraded process-group monitoring and cleanup).

#[cfg(unix)]
pub mod linux;
#[cfg(target_os = "windows")]
pub mod windows;

/// Platform-agnostic termination strength.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalMode {
    /// Graceful termination request (Linux `SIGTERM`; Windows best-effort console interrupt with `TerminateProcess` fallback).
    Graceful,
    /// Immediate forced termination (Linux `SIGKILL`; Windows `TerminateProcess`).
    Force,
}

impl SignalMode {
    pub fn display_name(self) -> &'static str {
        #[cfg(target_os = "windows")]
        {
            match self {
                SignalMode::Graceful => "TERMINATE",
                SignalMode::Force => "KILL",
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            match self {
                SignalMode::Graceful => "SIGTERM",
                SignalMode::Force => "SIGKILL",
            }
        }
    }

    #[cfg(unix)]
    pub fn to_libc_signal(self) -> i32 {
        match self {
            SignalMode::Graceful => libc::SIGTERM,
            SignalMode::Force => libc::SIGKILL,
        }
    }
}
