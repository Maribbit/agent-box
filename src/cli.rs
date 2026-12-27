use clap::{Args, Parser, Subcommand};

use crate::collector::{CollectorPaths, SessionStatus, StatusSnapshot, collect_host_status};
use crate::config::{CliOverrides, resolve_policy};
use crate::controller::{KillOutcome, kill_host_session};
use crate::doctor::{probe_and_evaluate_host, render_doctor_report};
use crate::launcher::run_session;
use crate::paths::{default_app_slice_dir, default_config_path, default_runtime_dir};
use crate::tui::run_tui;
use crate::updater::{UpdateOutcome, cleanup_stale_old_binary, run_update};

#[derive(Debug, Parser, PartialEq)]
#[command(
    name = "agent-box",
    version,
    about = "Session-level resource guardrail and task manager for Coding Agents"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand, PartialEq)]
pub enum Commands {
    /// Inspect Linux/WSL2 cgroups v2, systemd delegation, and PSI prerequisites
    Doctor {
        /// Output diagnostics as JSON
        #[arg(long)]
        json: bool,
    },
    /// Launch a command inside a resource-guarded systemd user scope
    Run(RunArgs),
    /// Show active sessions, memory/PSI health, and process trees
    Status {
        /// Output snapshot as Schema v2 JSON
        #[arg(long)]
        json: bool,
    },
    /// Terminate an entire session or sweep only child/orphan processes
    Kill {
        /// Session ID or unit name (e.g. `backend-a3f1` or `agent-box-backend-a3f1.scope`)
        name: String,
        /// Signal child and orphan processes only, keeping the main Agent process alive
        #[arg(long)]
        children_only: bool,
        /// Use SIGKILL directly when sweeping children (`--children-only`)
        #[arg(long)]
        force: bool,
    },
    /// Launch interactive TUI task manager (`ratatui`)
    Top {
        /// Polling refresh interval in milliseconds (minimum 100ms)
        #[arg(long = "interval-ms", default_value_t = 500)]
        interval_ms: u64,
    },
    /// Update standalone `agent-box` binary using the official install script
    Update {
        /// Target release version (e.g. `0.2.0` or `v0.2.0`; defaults to `latest`)
        #[arg(long)]
        version: Option<String>,
        /// Reinstall even if already on the target version
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Args, PartialEq)]
pub struct RunArgs {
    /// Custom session ID (defaults to <cwd_basename>-<4hex>)
    #[arg(long)]
    pub name: Option<String>,
    /// Hard RAM limit (`MemoryMax`, e.g. 4G, 512M)
    #[arg(long = "mem")]
    pub memory_max: Option<String>,
    /// Swap limit (`MemorySwapMax`, e.g. 0, 256M)
    #[arg(long = "swap")]
    pub memory_swap_max: Option<String>,
    /// Optional soft kernel throttle threshold (`MemoryHigh`)
    #[arg(long = "high")]
    pub memory_high: Option<String>,
    /// Maximum number of tasks/PIDs (`TasksMax`)
    #[arg(long = "tasks")]
    pub tasks_max: Option<u64>,
    /// Optional CPU quota (`CPUQuota`, e.g. 200%)
    #[arg(long = "cpu")]
    pub cpu_quota: Option<String>,
    /// OOM handling policy (`continue` or `kill`)
    #[arg(long = "oom-policy")]
    pub oom_policy: Option<String>,
    /// Nested invocation policy (`passthrough` or `deny`)
    #[arg(long = "nested")]
    pub nested_policy: Option<String>,
    /// Command and arguments to execute inside the guarded scope
    #[arg(required = true, num_args = 1.., allow_hyphen_values = true, last = true)]
    pub cmd: Vec<String>,
}

pub fn format_bytes_human(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * KIB;
    const GIB: f64 = 1024.0 * MIB;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2}G", b / GIB)
    } else if b >= MIB {
        format!("{:.1}M", b / MIB)
    } else if b >= KIB {
        format!("{:.0}K", b / KIB)
    } else {
        format!("{bytes}B")
    }
}

/// Renders a human-readable summary of a `StatusSnapshot`.
pub fn render_status_table(snapshot: &StatusSnapshot) -> String {
    if snapshot.sessions.is_empty() {
        return "No active agent-box sessions.\n".to_string();
    }

    let mut out = format!(
        "{:<22} {:<9} {:<20} {:<8} {:<16} {:<6} {}\n",
        "SESSION", "STATUS", "MEM (ANON / MAX)", "PROCS", "PORTS", "DIRTY", "CWD"
    );
    for s in &snapshot.sessions {
        let status = match s.status {
            SessionStatus::Normal => "normal",
            SessionStatus::Warning => "warning",
            SessionStatus::Critical => "critical",
        };
        let anon = format_bytes_human(s.memory.anon_bytes);
        let max = s
            .memory
            .max_bytes
            .map(format_bytes_human)
            .unwrap_or_else(|| "max".to_string());
        let mem_col = format!("{anon} / {max}");
        let orphans = s.processes.iter().filter(|p| p.is_orphan).count();
        let proc_col = if orphans > 0 {
            format!("{} ({orphans}o)", s.processes.len())
        } else {
            s.processes.len().to_string()
        };
        let mut unique_ports: Vec<u16> = s.ports.iter().map(|p| p.port).collect();
        unique_ports.sort_unstable();
        unique_ports.dedup();
        let ports_col = if unique_ports.is_empty() {
            "-".to_string()
        } else {
            unique_ports
                .iter()
                .map(|p| format!(":{p}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        let dirty_col = s
            .workspace_dirty_files
            .map(|n| n.to_string())
            .unwrap_or_else(|| "-".to_string());
        let cwd_col = if s.cwd.is_empty() { "-" } else { &s.cwd };

        out.push_str(&format!(
            "{:<22} {:<9} {:<20} {:<8} {:<16} {:<6} {}\n",
            s.id, status, mem_col, proc_col, ports_col, dirty_col, cwd_col
        ));
    }
    out
}

/// Executes the parsed CLI and returns the desired process exit code.
pub fn execute_cli() -> i32 {
    if let Ok(exe) = std::env::current_exe() {
        cleanup_stale_old_binary(&exe);
    }
    let cli = Cli::parse();
    match cli.command {
        Commands::Doctor { json } => {
            let report = probe_and_evaluate_host();
            if json {
                match serde_json::to_string_pretty(&report) {
                    Ok(s) => println!("{s}"),
                    Err(e) => {
                        eprintln!("error serializing doctor report: {e}");
                        return 1;
                    }
                }
            } else {
                print!("{}", render_doctor_report(&report));
            }
            if report.overall_ok { 0 } else { 1 }
        }
        Commands::Run(run_args) => {
            let overrides = CliOverrides {
                memory_max: run_args.memory_max,
                memory_swap_max: run_args.memory_swap_max,
                memory_high: run_args.memory_high,
                tasks_max: run_args.tasks_max,
                cpu_quota: run_args.cpu_quota,
                oom_policy: run_args.oom_policy,
                nested_policy: run_args.nested_policy,
            };
            let cfg_path = default_config_path();
            let policy = match resolve_policy(cfg_path.as_deref(), &overrides) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("configuration error: {e}");
                    return 2;
                }
            };
            let runtime_dir = default_runtime_dir();
            let app_slice_dir = default_app_slice_dir();
            match run_session(
                run_args.name.as_deref(),
                &policy,
                &run_args.cmd,
                &runtime_dir,
                &app_slice_dir,
            ) {
                Ok(code) => code,
                Err(e) => {
                    eprintln!("launch error: {e}");
                    1
                }
            }
        }
        Commands::Status { json } => {
            let paths = CollectorPaths::host_default();
            let snap = match collect_host_status(&paths) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("status error: {e}");
                    return 1;
                }
            };
            if json {
                match serde_json::to_string_pretty(&snap) {
                    Ok(s) => println!("{s}"),
                    Err(e) => {
                        eprintln!("serialization error: {e}");
                        return 1;
                    }
                }
            } else {
                print!("{}", render_status_table(&snap));
            }
            0
        }
        Commands::Kill {
            name,
            children_only,
            force,
        } => {
            let paths = CollectorPaths::host_default();
            match kill_host_session(&name, children_only, force, &paths) {
                Ok(KillOutcome::FullTeardown { unit }) => {
                    println!("Stopped session `{unit}`.");
                    0
                }
                Ok(KillOutcome::ChildrenSwept {
                    signaled_pids,
                    mode,
                }) => {
                    let sig_name = mode.display_name();
                    if signaled_pids.is_empty() {
                        println!("No child processes found; main process untouched.");
                    } else {
                        println!(
                            "Sent {sig_name} to {} child process(es): {:?}",
                            signaled_pids.len(),
                            signaled_pids
                        );
                    }
                    0
                }
                Ok(KillOutcome::PidSignaled { pid, mode }) => {
                    let sig_name = mode.display_name();
                    println!("Sent {sig_name} to pid {pid}.");
                    0
                }
                Err(e) => {
                    eprintln!("kill error: {e}");
                    1
                }
            }
        }
        Commands::Top { interval_ms } => {
            let paths = CollectorPaths::host_default();
            match run_tui(&paths, interval_ms.max(100)) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("tui error: {e}");
                    1
                }
            }
        }
        Commands::Update { version, force } => match run_update(version.as_deref(), force) {
            Ok(UpdateOutcome::ManagedByCargo { exe_path }) => {
                println!(
                    "`agent-box` appears to be installed via Cargo ({}).",
                    exe_path.display()
                );
                println!("Run one of the following to update:");
                println!("  cargo binstall agent-box");
                println!("  cargo install agent-box --force");
                0
            }
            Ok(UpdateOutcome::AlreadyUpToDate { version }) => {
                println!("agent-box is already up to date (v{version}).");
                0
            }
            Ok(UpdateOutcome::Updated { target_tag }) => {
                println!("agent-box updated successfully (target: {target_tag}).");
                0
            }
            Err(e) => {
                eprintln!("update error: {e}");
                1
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::{MemoryMetrics, ProcessInfo, SessionSnapshot, TasksMetrics};

    /// Spec: T-CLI-001
    #[test]
    fn t_cli_001_subcommand_parsing_and_trailing_passthrough() {
        let doc = Cli::try_parse_from(["agent-box", "doctor", "--json"]).unwrap();
        assert_eq!(doc.command, Commands::Doctor { json: true });

        let run = Cli::try_parse_from([
            "agent-box",
            "run",
            "--mem",
            "2G",
            "--",
            "claude",
            "--flag",
            "-v",
        ])
        .unwrap();
        match run.command {
            Commands::Run(r) => {
                assert_eq!(r.memory_max.as_deref(), Some("2G"));
                assert_eq!(r.cmd, vec!["claude", "--flag", "-v"]);
            }
            _ => panic!("expected Run command"),
        }

        let status = Cli::try_parse_from(["agent-box", "status", "--json"]).unwrap();
        assert_eq!(status.command, Commands::Status { json: true });

        let kill = Cli::try_parse_from(["agent-box", "kill", "api", "--children-only", "--force"])
            .unwrap();
        assert_eq!(
            kill.command,
            Commands::Kill {
                name: "api".to_string(),
                children_only: true,
                force: true,
            }
        );
    }

    /// Spec: T-CLI-002
    #[test]
    fn t_cli_002_status_json_schema_v2_contract() {
        let snap = StatusSnapshot {
            schema_version: 2,
            timestamp: "2026-12-06T18:00:00+08:00".to_string(),
            sessions: vec![SessionSnapshot {
                id: "backend-a3f1".to_string(),
                unit: "agent-box-backend-a3f1.scope".to_string(),
                cwd: "/home/admin/backend".to_string(),
                cmd: "claude".to_string(),
                root_pid: Some(1240),
                root_alive: true,
                created_at: Some("2026-12-06T17:50:00+08:00".to_string()),
                status: SessionStatus::Warning,
                memory: MemoryMetrics {
                    current_bytes: 1900,
                    anon_bytes: 1600,
                    file_bytes: 300,
                    high_bytes: None,
                    max_bytes: Some(2000),
                    swap_current_bytes: 0,
                    swap_max_bytes: Some(0),
                    psi_some_avg10: 4.2,
                    psi_full_avg10: 0.0,
                    oom_kills: 0,
                },
                tasks: TasksMetrics {
                    current: 2,
                    max: Some(256),
                },
                ports: Vec::new(),
                workspace_dirty_files: None,
                processes: vec![
                    ProcessInfo {
                        pid: 1240,
                        ppid: 195,
                        cmd: "claude".to_string(),
                        rss_bytes: 1024,
                        is_orphan: false,
                    },
                    ProcessInfo {
                        pid: 1420,
                        ppid: 195,
                        cmd: "node worker".to_string(),
                        rss_bytes: 512,
                        is_orphan: true,
                    },
                ],
            }],
        };

        let val: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&snap).unwrap()).unwrap();
        assert_eq!(val["schema_version"], 2);
        assert_eq!(val["sessions"][0]["id"], "backend-a3f1");
        assert_eq!(val["sessions"][0]["status"], "warning");
        assert_eq!(val["sessions"][0]["memory"]["anon_bytes"], 1600);
        assert_eq!(val["sessions"][0]["memory"]["file_bytes"], 300);
        assert_eq!(val["sessions"][0]["ports"], serde_json::json!([]));
        assert!(val["sessions"][0]["workspace_dirty_files"].is_null());
        assert_eq!(val["sessions"][0]["processes"][1]["is_orphan"], true);
    }

    /// Spec: T-CLI-003
    #[test]
    fn t_cli_003_empty_sessions_json_and_table_rendering() {
        let empty = StatusSnapshot {
            schema_version: 2,
            timestamp: "2026-12-06T18:00:00+08:00".to_string(),
            sessions: Vec::new(),
        };

        let val: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&empty).unwrap()).unwrap();
        assert_eq!(val["schema_version"], 2);
        assert_eq!(val["sessions"], serde_json::json!([]));

        let rendered = render_status_table(&empty);
        assert!(rendered.contains("No active agent-box sessions"));
    }

    /// Spec: T-CLI-004
    #[test]
    fn t_cli_004_top_subcommand_and_status_table_ports_git() {
        let top_default = Cli::try_parse_from(["agent-box", "top"]).unwrap();
        assert_eq!(top_default.command, Commands::Top { interval_ms: 500 });

        let top_custom =
            Cli::try_parse_from(["agent-box", "top", "--interval-ms", "1000"]).unwrap();
        assert_eq!(top_custom.command, Commands::Top { interval_ms: 1000 });

        let snap = StatusSnapshot {
            schema_version: 2,
            timestamp: "2026-12-06T18:50:00+08:00".to_string(),
            sessions: vec![SessionSnapshot {
                id: "web-1234".to_string(),
                unit: "agent-box-web-1234.scope".to_string(),
                cwd: "/home/admin/web".to_string(),
                cmd: "claude".to_string(),
                root_pid: Some(100),
                root_alive: true,
                created_at: Some("2026-12-06T18:45:00+08:00".to_string()),
                status: SessionStatus::Normal,
                memory: MemoryMetrics {
                    current_bytes: 2 * 1024 * 1024,
                    anon_bytes: 1024 * 1024,
                    file_bytes: 1024 * 1024,
                    high_bytes: None,
                    max_bytes: Some(1024 * 1024 * 1024),
                    swap_current_bytes: 0,
                    swap_max_bytes: Some(0),
                    psi_some_avg10: 0.0,
                    psi_full_avg10: 0.0,
                    oom_kills: 0,
                },
                tasks: TasksMetrics {
                    current: 2,
                    max: Some(256),
                },
                ports: vec![
                    crate::collector::PortBinding {
                        port: 3000,
                        proto: "tcp6".to_string(),
                        addr: "::".to_string(),
                        pid: 101,
                    },
                    crate::collector::PortBinding {
                        port: 5173,
                        proto: "tcp".to_string(),
                        addr: "127.0.0.1".to_string(),
                        pid: 101,
                    },
                ],
                workspace_dirty_files: Some(4),
                processes: vec![
                    ProcessInfo {
                        pid: 100,
                        ppid: 195,
                        cmd: "claude".to_string(),
                        rss_bytes: 1024,
                        is_orphan: false,
                    },
                    ProcessInfo {
                        pid: 101,
                        ppid: 100,
                        cmd: "node vite".to_string(),
                        rss_bytes: 2048,
                        is_orphan: false,
                    },
                ],
            }],
        };

        let table = render_status_table(&snap);
        assert!(table.contains("PORTS"));
        assert!(table.contains("DIRTY"));
        assert!(table.contains(":3000,:5173"));
        assert!(table.contains(" 4 "));
    }

    /// Spec: T-CLI-005
    #[test]
    fn t_cli_005_nested_flag_parsing() {
        let pass =
            Cli::try_parse_from(["agent-box", "run", "--nested", "passthrough", "--", "cmd"])
                .unwrap();
        match pass.command {
            Commands::Run(r) => assert_eq!(r.nested_policy.as_deref(), Some("passthrough")),
            _ => panic!("expected Run command"),
        }

        let deny =
            Cli::try_parse_from(["agent-box", "run", "--nested", "deny", "--", "cmd"]).unwrap();
        match deny.command {
            Commands::Run(r) => assert_eq!(r.nested_policy.as_deref(), Some("deny")),
            _ => panic!("expected Run command"),
        }

        let default = Cli::try_parse_from(["agent-box", "run", "--", "cmd"]).unwrap();
        match default.command {
            Commands::Run(r) => assert_eq!(r.nested_policy, None),
            _ => panic!("expected Run command"),
        }
    }

    /// Spec: T-CLI-006
    #[test]
    fn t_cli_006_update_subcommand_parsing() {
        let bare = Cli::try_parse_from(["agent-box", "update"]).unwrap();
        assert_eq!(
            bare.command,
            Commands::Update {
                version: None,
                force: false,
            }
        );

        let pinned =
            Cli::try_parse_from(["agent-box", "update", "--version", "0.2.0", "--force"]).unwrap();
        assert_eq!(
            pinned.command,
            Commands::Update {
                version: Some("0.2.0".to_string()),
                force: true,
            }
        );
    }
}
