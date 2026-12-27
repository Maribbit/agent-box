use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState};

use crate::cli::format_bytes_human;
use crate::collector::{
    CollectOptions, CollectorPaths, DEFAULT_GIT_TIMEOUT, PortBinding, ProcessInfo, SessionSnapshot,
    SessionStatus, StatusSnapshot, collect_git_dirty_counts, collect_host_ports,
    collect_host_status_with_options,
};
use crate::controller::{KillOutcome, kill_host_session, kill_host_single_pid};
use crate::platform::SignalMode;

const PORT_REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const GIT_REFRESH_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusPane {
    Sessions,
    Processes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiMode {
    Normal,
    ConfirmFullKill { session_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppAction {
    None,
    KillPid {
        session_id: String,
        pid: u32,
        force: bool,
    },
    SweepChildren {
        session_id: String,
    },
    FullTeardown {
        session_id: String,
    },
    RefreshGit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessTreeRow {
    pub pid: u32,
    pub prefix: String,
    pub badge: &'static str,
    pub rss_bytes: u64,
    pub ports: Vec<u16>,
    pub cmd: String,
}

/// Computes `(anon_cells, file_cells)` for a dual-segment memory bar of width `width`.
pub fn dual_bar_cells(
    anon_bytes: u64,
    file_bytes: u64,
    max_bytes: Option<u64>,
    width: usize,
) -> (usize, usize) {
    let Some(max) = max_bytes else {
        return (0, 0);
    };
    if max == 0 || width == 0 {
        return (0, 0);
    }
    let max_f = max as f64;
    let anon_ratio = (anon_bytes as f64 / max_f).clamp(0.0, 1.0);
    let anon_cells = ((anon_ratio * width as f64).round() as usize).min(width);
    let remaining = width.saturating_sub(anon_cells);
    let file_ratio = (file_bytes as f64 / max_f).clamp(0.0, 1.0);
    let file_cells = ((file_ratio * width as f64).round() as usize).min(remaining);
    (anon_cells, file_cells)
}

/// Flattens a session's processes into a hierarchical tree with root-first ordering and badges.
pub fn build_process_tree(session: &SessionSnapshot) -> Vec<ProcessTreeRow> {
    let by_pid: HashMap<u32, &ProcessInfo> = session.processes.iter().map(|p| (p.pid, p)).collect();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut roots: Vec<u32> = Vec::new();

    for p in &session.processes {
        if by_pid.contains_key(&p.ppid) && p.ppid != p.pid {
            children.entry(p.ppid).or_default().push(p.pid);
        } else {
            roots.push(p.pid);
        }
    }

    for list in children.values_mut() {
        list.sort_unstable();
    }
    roots.sort_by_key(|&pid| {
        let is_root = Some(pid) == session.root_pid;
        (!is_root, pid)
    });

    let mut ports_by_pid: HashMap<u32, Vec<u16>> = HashMap::new();
    for pb in &session.ports {
        ports_by_pid.entry(pb.pid).or_default().push(pb.port);
    }
    for list in ports_by_pid.values_mut() {
        list.sort_unstable();
        list.dedup();
    }

    struct TreeCtx<'a> {
        by_pid: HashMap<u32, &'a ProcessInfo>,
        children: HashMap<u32, Vec<u32>>,
        ports_by_pid: HashMap<u32, Vec<u16>>,
        root_pid: Option<u32>,
    }

    fn dfs(
        ctx: &TreeCtx<'_>,
        pid: u32,
        depth: usize,
        is_last: bool,
        ancestor_continuations: &[bool],
        out: &mut Vec<ProcessTreeRow>,
    ) {
        let Some(&proc_info) = ctx.by_pid.get(&pid) else {
            return;
        };

        let prefix = if depth == 0 {
            String::new()
        } else {
            let mut s = String::new();
            for &cont in ancestor_continuations {
                s.push_str(if cont { "│  " } else { "   " });
            }
            s.push_str(if is_last { "└─ " } else { "├─ " });
            s
        };

        let badge = if Some(pid) == ctx.root_pid {
            "[root]"
        } else if proc_info.is_orphan {
            "[orphan]"
        } else {
            ""
        };

        out.push(ProcessTreeRow {
            pid,
            prefix,
            badge,
            rss_bytes: proc_info.rss_bytes,
            ports: ctx.ports_by_pid.get(&pid).cloned().unwrap_or_default(),
            cmd: proc_info.cmd.clone(),
        });

        if let Some(kids) = ctx.children.get(&pid) {
            let mut next_anc = ancestor_continuations.to_vec();
            if depth > 0 {
                next_anc.push(!is_last);
            }
            for (idx, &kid) in kids.iter().enumerate() {
                dfs(ctx, kid, depth + 1, idx + 1 == kids.len(), &next_anc, out);
            }
        }
    }

    let ctx = TreeCtx {
        by_pid,
        children,
        ports_by_pid,
        root_pid: session.root_pid,
    };

    let mut rows = Vec::with_capacity(session.processes.len());
    for (idx, &rpid) in roots.iter().enumerate() {
        dfs(&ctx, rpid, 0, idx + 1 == roots.len(), &[], &mut rows);
    }
    rows
}

/// Pure TUI state machine decoupled from crossterm I/O and host syscalls.
pub struct TuiApp {
    pub snapshot: StatusSnapshot,
    pub focus: FocusPane,
    pub selected_session: usize,
    pub selected_process: usize,
    pub mode: UiMode,
    pub pending_sigkill: Option<(String, u32)>,
    pub git_refreshing: bool,
    pub notice: String,
    pub should_quit: bool,
}

impl TuiApp {
    pub fn new(snapshot: StatusSnapshot) -> Self {
        Self {
            snapshot,
            focus: FocusPane::Sessions,
            selected_session: 0,
            selected_process: 0,
            mode: UiMode::Normal,
            pending_sigkill: None,
            git_refreshing: false,
            notice: "Ready".to_string(),
            should_quit: false,
        }
    }

    pub fn update_snapshot(&mut self, snapshot: StatusSnapshot) {
        self.snapshot = snapshot;
        self.clamp_selections();
    }

    pub fn clamp_selections(&mut self) {
        if self.snapshot.sessions.is_empty() {
            self.selected_session = 0;
            self.selected_process = 0;
            self.pending_sigkill = None;
            return;
        }
        if self.selected_session >= self.snapshot.sessions.len() {
            self.selected_session = self.snapshot.sessions.len() - 1;
            self.selected_process = 0;
            self.pending_sigkill = None;
        }
        let proc_count = self.selected_process_rows().len();
        if proc_count == 0 {
            self.selected_process = 0;
            self.pending_sigkill = None;
        } else if self.selected_process >= proc_count {
            self.selected_process = proc_count - 1;
            self.pending_sigkill = None;
        }
    }

    pub fn current_session(&self) -> Option<&SessionSnapshot> {
        self.snapshot.sessions.get(self.selected_session)
    }

    pub fn selected_process_rows(&self) -> Vec<ProcessTreeRow> {
        self.current_session()
            .map(build_process_tree)
            .unwrap_or_default()
    }

    pub fn set_notice(&mut self, msg: impl Into<String>) {
        self.notice = msg.into();
    }

    pub fn on_git_refreshed(&mut self, repo_count: usize) {
        if self.git_refreshing {
            self.git_refreshing = false;
            self.notice = format!("Workspace Git status refreshed ({repo_count} repo(s))");
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> AppAction {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return AppAction::None;
        }

        // Confirmation mode intercepts all keys
        if let UiMode::ConfirmFullKill { session_id } = self.mode.clone() {
            self.mode = UiMode::Normal;
            return match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.pending_sigkill = None;
                    AppAction::FullTeardown { session_id }
                }
                _ => {
                    self.notice = format!("Cancelled teardown for `{session_id}`");
                    AppAction::None
                }
            };
        }

        match key.code {
            KeyCode::Char('q') => {
                self.should_quit = true;
                AppAction::None
            }
            KeyCode::Tab => {
                self.focus = match self.focus {
                    FocusPane::Sessions => FocusPane::Processes,
                    FocusPane::Processes => FocusPane::Sessions,
                };
                AppAction::None
            }
            KeyCode::Up => {
                match self.focus {
                    FocusPane::Sessions => {
                        if self.selected_session > 0 {
                            self.selected_session -= 1;
                            self.selected_process = 0;
                            self.pending_sigkill = None;
                        }
                    }
                    FocusPane::Processes => {
                        if self.selected_process > 0 {
                            self.selected_process -= 1;
                            self.pending_sigkill = None;
                        }
                    }
                }
                AppAction::None
            }
            KeyCode::Down => {
                match self.focus {
                    FocusPane::Sessions => {
                        if self.selected_session + 1 < self.snapshot.sessions.len() {
                            self.selected_session += 1;
                            self.selected_process = 0;
                            self.pending_sigkill = None;
                        }
                    }
                    FocusPane::Processes => {
                        let count = self.selected_process_rows().len();
                        if self.selected_process + 1 < count {
                            self.selected_process += 1;
                            self.pending_sigkill = None;
                        }
                    }
                }
                AppAction::None
            }
            KeyCode::Char('k') => {
                let Some(session) = self.current_session() else {
                    self.notice = "No session selected".to_string();
                    return AppAction::None;
                };
                let rows = build_process_tree(session);
                let Some(row) = rows.get(self.selected_process) else {
                    self.notice = "No process selected".to_string();
                    return AppAction::None;
                };
                let target = (session.id.clone(), row.pid);
                if self.pending_sigkill.as_ref() == Some(&target) {
                    self.pending_sigkill = None;
                    AppAction::KillPid {
                        session_id: target.0,
                        pid: target.1,
                        force: true,
                    }
                } else {
                    self.pending_sigkill = Some(target.clone());
                    self.notice = format!(
                        "Sent {} to pid {} — press `k` again to escalate to {}",
                        SignalMode::Graceful.display_name(),
                        target.1,
                        SignalMode::Force.display_name()
                    );
                    AppAction::KillPid {
                        session_id: target.0,
                        pid: target.1,
                        force: false,
                    }
                }
            }
            KeyCode::Char('c') => {
                self.pending_sigkill = None;
                let Some(session) = self.current_session() else {
                    self.notice = "No session selected".to_string();
                    return AppAction::None;
                };
                AppAction::SweepChildren {
                    session_id: session.id.clone(),
                }
            }
            KeyCode::Char('K') => {
                self.pending_sigkill = None;
                let Some(session) = self.current_session() else {
                    self.notice = "No session selected".to_string();
                    return AppAction::None;
                };
                let id = session.id.clone();
                self.mode = UiMode::ConfirmFullKill {
                    session_id: id.clone(),
                };
                self.notice = format!("Press y/Enter to stop `{id}`, any other key to cancel");
                AppAction::None
            }
            KeyCode::Char('r') => {
                if self.snapshot.sessions.is_empty() {
                    self.git_refreshing = false;
                    self.notice = "No active sessions to refresh".to_string();
                    return AppAction::None;
                }
                self.git_refreshing = true;
                self.notice = "Refreshing workspace Git status...".to_string();
                AppAction::RefreshGit
            }
            _ => AppAction::None,
        }
    }
}

fn build_memory_bar_line(session: &SessionSnapshot, width: usize) -> Line<'static> {
    let (anon_cells, file_cells) = dual_bar_cells(
        session.memory.anon_bytes,
        session.memory.file_bytes,
        session.memory.max_bytes,
        width,
    );
    let empty_cells = width.saturating_sub(anon_cells + file_cells);

    let anon_color = match session.status {
        SessionStatus::Normal => Color::Cyan,
        SessionStatus::Warning => Color::Yellow,
        SessionStatus::Critical => Color::Red,
    };

    let anon_txt = format_bytes_human(session.memory.anon_bytes);
    let max_txt = session
        .memory
        .max_bytes
        .map(format_bytes_human)
        .unwrap_or_else(|| "max".to_string());

    Line::from(vec![
        Span::styled("█".repeat(anon_cells), Style::default().fg(anon_color)),
        Span::styled("▒".repeat(file_cells), Style::default().fg(Color::DarkGray)),
        Span::styled(
            "░".repeat(empty_cells),
            Style::default().fg(Color::Rgb(55, 55, 55)),
        ),
        Span::raw(format!(" {anon_txt}/{max_txt}")),
    ])
}

/// Renders the complete dual-pane `agent-box top` interface.
pub fn render_ui(frame: &mut Frame<'_>, app: &TuiApp) {
    let area = frame.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Percentage(45),
            Constraint::Min(5),
            Constraint::Length(1),
        ])
        .split(area);

    // 1. Header bar
    let (header_style, header_title) = match &app.mode {
        UiMode::ConfirmFullKill { .. } => (
            Style::default()
                .fg(Color::Black)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD),
            " CONFIRM TEARDOWN ",
        ),
        UiMode::Normal => (
            Style::default().fg(Color::Cyan),
            " agent-box top — Coding Agent Resource Guardrail ",
        ),
    };
    let header_text = format!("Sessions: {} | {}", app.snapshot.sessions.len(), app.notice);
    let header = Paragraph::new(header_text)
        .style(header_style)
        .block(Block::default().borders(Borders::ALL).title(header_title));
    frame.render_widget(header, chunks[0]);

    // 2. Upper Pane: Sessions Overview
    let sessions_border_style = if app.focus == FocusPane::Sessions {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let session_rows: Vec<Row<'_>> = if app.snapshot.sessions.is_empty() {
        vec![Row::new(vec![
            Cell::from("No active agent-box sessions"),
            Cell::from("-"),
            Cell::from("-"),
            Cell::from("-"),
            Cell::from("-"),
            Cell::from("-"),
            Cell::from("-"),
        ])]
    } else {
        app.snapshot
            .sessions
            .iter()
            .map(|s| {
                let (status_label, status_color) = match s.status {
                    SessionStatus::Normal => ("● normal", Color::Green),
                    SessionStatus::Warning => ("▲ warning", Color::Yellow),
                    SessionStatus::Critical => ("✖ critical", Color::Red),
                };
                let orphans = s.processes.iter().filter(|p| p.is_orphan).count();
                let proc_col = if orphans > 0 {
                    format!("{} ({orphans}o)", s.processes.len())
                } else {
                    s.processes.len().to_string()
                };
                let mut ports: Vec<u16> = s.ports.iter().map(|p| p.port).collect();
                ports.sort_unstable();
                ports.dedup();
                let ports_col = if ports.is_empty() {
                    "-".to_string()
                } else {
                    ports
                        .iter()
                        .map(|p| format!(":{p}"))
                        .collect::<Vec<_>>()
                        .join(",")
                };
                let dirty_col = s
                    .workspace_dirty_files
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "-".to_string());
                let psi_col = format!(
                    "{:.1}/{:.1}",
                    s.memory.psi_some_avg10, s.memory.psi_full_avg10
                );

                Row::new(vec![
                    Cell::from(s.id.clone()),
                    Cell::from(Span::styled(
                        status_label,
                        Style::default().fg(status_color),
                    )),
                    Cell::from(build_memory_bar_line(s, 12)),
                    Cell::from(psi_col),
                    Cell::from(proc_col),
                    Cell::from(ports_col),
                    Cell::from(dirty_col),
                ])
            })
            .collect()
    };

    let sessions_table = Table::new(
        session_rows,
        [
            Constraint::Length(20),
            Constraint::Length(11),
            Constraint::Length(28),
            Constraint::Length(10),
            Constraint::Length(8),
            Constraint::Min(12),
            Constraint::Length(6),
        ],
    )
    .header(
        Row::new([
            "SESSION",
            "STATUS",
            "MEMORY (ANON / MAX)",
            "PSI s/f",
            "PROCS",
            "PORTS",
            "DIRTY",
        ])
        .style(Style::default().add_modifier(Modifier::BOLD)),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(sessions_border_style)
            .title(" Sessions [Tab]  (█ anon  ▒ cache) "),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    );

    let mut session_state = TableState::default();
    if !app.snapshot.sessions.is_empty() {
        session_state.select(Some(app.selected_session));
    }
    frame.render_stateful_widget(sessions_table, chunks[1], &mut session_state);

    // 3. Lower Pane: Selected Session Process Tree
    let procs_border_style = if app.focus == FocusPane::Processes {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let proc_title = match app.current_session() {
        Some(s) => format!(
            " Process Tree: {} ({}) ",
            s.id,
            if s.cwd.is_empty() { "-" } else { &s.cwd }
        ),
        None => " Process Tree ".to_string(),
    };

    let tree_rows = app.selected_process_rows();
    let proc_rows: Vec<Row<'_>> = if tree_rows.is_empty() {
        vec![Row::new(vec![
            Cell::from("-"),
            Cell::from(""),
            Cell::from("-"),
            Cell::from("-"),
            Cell::from("No processes"),
        ])]
    } else {
        tree_rows
            .iter()
            .map(|r| {
                let badge_style = match r.badge {
                    "[root]" => Style::default().fg(Color::Green),
                    "[orphan]" => Style::default().fg(Color::Yellow),
                    _ => Style::default(),
                };
                let ports_col = if r.ports.is_empty() {
                    "-".to_string()
                } else {
                    r.ports
                        .iter()
                        .map(|p| format!(":{p}"))
                        .collect::<Vec<_>>()
                        .join(",")
                };
                let cmd_display = format!("{}{}", r.prefix, r.cmd);
                Row::new(vec![
                    Cell::from(r.pid.to_string()),
                    Cell::from(Span::styled(r.badge, badge_style)),
                    Cell::from(format_bytes_human(r.rss_bytes)),
                    Cell::from(ports_col),
                    Cell::from(cmd_display),
                ])
            })
            .collect()
    };

    let proc_table = Table::new(
        proc_rows,
        [
            Constraint::Length(8),
            Constraint::Length(9),
            Constraint::Length(10),
            Constraint::Length(14),
            Constraint::Min(20),
        ],
    )
    .header(
        Row::new(["PID", "ROLE", "RSS", "PORTS", "COMMAND"])
            .style(Style::default().add_modifier(Modifier::BOLD)),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(procs_border_style)
            .title(proc_title),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    );

    let mut proc_state = TableState::default();
    if !tree_rows.is_empty() {
        proc_state.select(Some(app.selected_process));
    }
    frame.render_stateful_widget(proc_table, chunks[2], &mut proc_state);

    // 4. Footer Keybinding Bar
    let footer = Paragraph::new(
        " Tab: Focus | ↑/↓: Select | k: Kill PID (2x Force) | c: Sweep Children | K: Teardown | r: Refresh Git | q: Quit",
    )
    .style(Style::default().fg(Color::Gray));
    frame.render_widget(footer, chunks[3]);
}

/// RAII terminal guard that guarantees alternate screen exit and raw-mode restoration on drop.
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<io::Stdout>>,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen)?;
        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;
        Ok(Self { terminal })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}

/// Runs the interactive `agent-box top` event loop with rate-limited ports and async Git worker.
pub fn run_tui(paths: &CollectorPaths, interval_ms: u64) -> io::Result<()> {
    let mut guard = TerminalGuard::enter()?;

    let tick_rate = Duration::from_millis(interval_ms.max(100));
    let mut cached_ports: HashMap<u32, Vec<PortBinding>> = HashMap::new();
    let mut cached_git: HashMap<String, Option<u64>> = HashMap::new();
    let mut last_port_scan = Instant::now() - PORT_REFRESH_INTERVAL;
    let mut last_git_trigger = Instant::now() - GIT_REFRESH_INTERVAL;

    // Background worker for non-blocking `git status --porcelain`
    let (git_req_tx, git_req_rx) = mpsc::channel::<Vec<String>>();
    let (git_res_tx, git_res_rx) = mpsc::channel::<HashMap<String, Option<u64>>>();
    thread::spawn(move || {
        while let Ok(cwds) = git_req_rx.recv() {
            let map = collect_git_dirty_counts(&cwds, DEFAULT_GIT_TIMEOUT);
            if git_res_tx.send(map).is_err() {
                break;
            }
        }
    });

    let initial_opts = CollectOptions {
        include_ports: true,
        include_git: false,
        git_timeout: DEFAULT_GIT_TIMEOUT,
        cached_ports: None,
        cached_git: Some(&cached_git),
    };
    let initial_snap =
        collect_host_status_with_options(paths, &initial_opts).unwrap_or(StatusSnapshot {
            schema_version: 2,
            timestamp: String::new(),
            sessions: Vec::new(),
        });
    let mut app = TuiApp::new(initial_snap);

    let mut last_tick = Instant::now() - tick_rate;

    loop {
        // Drain completed async Git results
        while let Ok(updated_git) = git_res_rx.try_recv() {
            let repo_count = updated_git.values().filter(|v| v.is_some()).count();
            cached_git = updated_git;
            app.on_git_refreshed(repo_count);
            last_tick = Instant::now() - tick_rate;
        }

        if last_tick.elapsed() >= tick_rate {
            // Fast cgroup/Job + proc refresh (ports rate-limited, git always from async cache)
            let need_ports = last_port_scan.elapsed() >= PORT_REFRESH_INTERVAL;
            let opts = CollectOptions {
                include_ports: false,
                include_git: false,
                git_timeout: DEFAULT_GIT_TIMEOUT,
                cached_ports: Some(&cached_ports),
                cached_git: Some(&cached_git),
            };
            if let Ok(mut snap) = collect_host_status_with_options(paths, &opts) {
                if need_ports {
                    let all_pids: HashSet<u32> = snap
                        .sessions
                        .iter()
                        .flat_map(|s| s.processes.iter().map(|p| p.pid))
                        .collect();
                    cached_ports = collect_host_ports(&paths.proc_root, &all_pids);
                    last_port_scan = Instant::now();
                    for s in &mut snap.sessions {
                        let mut session_ports = Vec::new();
                        for p in &s.processes {
                            if let Some(pb) = cached_ports.get(&p.pid) {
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
                if last_git_trigger.elapsed() >= GIT_REFRESH_INTERVAL {
                    if !snap.sessions.is_empty() {
                        let cwds: Vec<String> =
                            snap.sessions.iter().map(|s| s.cwd.clone()).collect();
                        let _ = git_req_tx.send(cwds);
                    }
                    last_git_trigger = Instant::now();
                }
                app.update_snapshot(snap);
            }
            last_tick = Instant::now();
        }

        guard.terminal.draw(|f| render_ui(f, &app))?;

        let timeout = tick_rate.saturating_sub(last_tick.elapsed());
        if event::poll(timeout)?
            && let Event::Key(key) = event::read()?
        {
            match app.handle_key(key) {
                AppAction::None => {}
                AppAction::KillPid {
                    session_id,
                    pid,
                    force,
                } => {
                    match kill_host_single_pid(&session_id, pid, force, paths) {
                        Ok(KillOutcome::PidSignaled { pid, mode }) => {
                            if mode == SignalMode::Force {
                                app.set_notice(format!(
                                    "Sent {} to pid {pid}",
                                    mode.display_name()
                                ));
                            }
                        }
                        Ok(_) => {}
                        Err(e) => app.set_notice(format!("Error: {e}")),
                    }
                    last_tick = Instant::now() - tick_rate;
                }
                AppAction::SweepChildren { session_id } => {
                    match kill_host_session(&session_id, true, false, paths) {
                        Ok(KillOutcome::ChildrenSwept { signaled_pids, .. }) => {
                            app.set_notice(format!(
                                "Swept {} child process(es) in `{session_id}`",
                                signaled_pids.len()
                            ));
                        }
                        Ok(_) => {}
                        Err(e) => app.set_notice(format!("Error: {e}")),
                    }
                    last_tick = Instant::now() - tick_rate;
                }
                AppAction::FullTeardown { session_id } => {
                    match kill_host_session(&session_id, false, false, paths) {
                        Ok(KillOutcome::FullTeardown { unit }) => {
                            app.set_notice(format!("Stopped `{unit}`"));
                        }
                        Ok(_) => {}
                        Err(e) => app.set_notice(format!("Error: {e}")),
                    }
                    last_tick = Instant::now() - tick_rate;
                }
                AppAction::RefreshGit => {
                    let cwds: Vec<String> = app
                        .snapshot
                        .sessions
                        .iter()
                        .map(|s| s.cwd.clone())
                        .collect();
                    let _ = git_req_tx.send(cwds);
                    last_git_trigger = Instant::now();
                }
            }
        }

        if app.should_quit {
            break;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::{MemoryMetrics, TasksMetrics};
    use ratatui::backend::TestBackend;

    fn sample_session(id: &str, status: SessionStatus) -> SessionSnapshot {
        SessionSnapshot {
            id: id.to_string(),
            unit: format!("agent-box-{id}.scope"),
            cwd: "/home/admin/repo".to_string(),
            cmd: "claude".to_string(),
            root_pid: Some(100),
            root_alive: true,
            created_at: Some("2026-12-06T18:45:00+08:00".to_string()),
            status,
            memory: MemoryMetrics {
                current_bytes: 1_500_000,
                anon_bytes: 1_000_000,
                file_bytes: 500_000,
                high_bytes: None,
                max_bytes: Some(2_000_000),
                swap_current_bytes: 0,
                swap_max_bytes: Some(0),
                psi_some_avg10: 1.5,
                psi_full_avg10: 0.0,
                oom_kills: 0,
            },
            tasks: TasksMetrics {
                current: 3,
                max: Some(256),
            },
            ports: vec![PortBinding {
                port: 3000,
                proto: "tcp6".to_string(),
                addr: "::".to_string(),
                pid: 101,
            }],
            workspace_dirty_files: Some(3),
            processes: vec![
                ProcessInfo {
                    pid: 100,
                    ppid: 195,
                    cmd: "claude".to_string(),
                    rss_bytes: 200_000,
                    is_orphan: false,
                },
                ProcessInfo {
                    pid: 101,
                    ppid: 100,
                    cmd: "node vite".to_string(),
                    rss_bytes: 800_000,
                    is_orphan: false,
                },
                ProcessInfo {
                    pid: 102,
                    ppid: 195,
                    cmd: "sleep 60".to_string(),
                    rss_bytes: 10_000,
                    is_orphan: true,
                },
            ],
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// Spec: T-TUI-001
    #[test]
    fn t_tui_001_navigation_clamping_and_process_tree_badges() {
        let snap = StatusSnapshot {
            schema_version: 2,
            timestamp: "2026-12-06T18:50:00+08:00".to_string(),
            sessions: vec![
                sample_session("alpha", SessionStatus::Normal),
                sample_session("beta", SessionStatus::Warning),
            ],
        };
        let mut app = TuiApp::new(snap);

        assert_eq!(app.focus, FocusPane::Sessions);
        assert_eq!(app.selected_session, 0);
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.selected_session, 1);

        let rows = app.selected_process_rows();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].pid, 100);
        assert_eq!(rows[0].badge, "[root]");
        assert_eq!(rows[1].pid, 101);
        assert!(rows[1].prefix.contains("└─ "));
        assert_eq!(rows[2].pid, 102);
        assert_eq!(rows[2].badge, "[orphan]");

        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.focus, FocusPane::Processes);
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.selected_process, 1);

        // Shrink snapshot to empty -> indices clamp safely to 0
        app.update_snapshot(StatusSnapshot {
            schema_version: 2,
            timestamp: String::new(),
            sessions: Vec::new(),
        });
        assert_eq!(app.selected_session, 0);
        assert_eq!(app.selected_process, 0);
    }

    /// Spec: T-TUI-002
    #[test]
    fn t_tui_002_dual_memory_bar_width_and_overflow_clamping() {
        assert_eq!(dual_bar_cells(500, 250, Some(1000), 10), (5, 3));
        assert_eq!(dual_bar_cells(800, 600, Some(1000), 10), (8, 2));
        assert_eq!(dual_bar_cells(1500, 500, Some(1000), 10), (10, 0));
        assert_eq!(dual_bar_cells(500, 200, None, 10), (0, 0));
        assert_eq!(dual_bar_cells(500, 200, Some(0), 10), (0, 0));
    }

    /// Spec: T-TUI-003
    #[test]
    fn t_tui_003_k_key_sigterm_then_sigkill_escalation() {
        let snap = StatusSnapshot {
            schema_version: 2,
            timestamp: String::new(),
            sessions: vec![sample_session("alpha", SessionStatus::Normal)],
        };
        let mut app = TuiApp::new(snap);
        app.handle_key(key(KeyCode::Tab));
        app.handle_key(key(KeyCode::Down)); // select pid 101

        let first = app.handle_key(key(KeyCode::Char('k')));
        assert_eq!(
            first,
            AppAction::KillPid {
                session_id: "alpha".to_string(),
                pid: 101,
                force: false,
            }
        );

        let second = app.handle_key(key(KeyCode::Char('k')));
        assert_eq!(
            second,
            AppAction::KillPid {
                session_id: "alpha".to_string(),
                pid: 101,
                force: true,
            }
        );

        // Moving selection resets escalation back to SIGTERM
        app.handle_key(key(KeyCode::Down)); // select pid 102
        let third = app.handle_key(key(KeyCode::Char('k')));
        assert_eq!(
            third,
            AppAction::KillPid {
                session_id: "alpha".to_string(),
                pid: 102,
                force: false,
            }
        );
    }

    /// Spec: T-TUI-004
    #[test]
    fn t_tui_004_c_children_sweep_and_k_confirmation_flow() {
        let snap = StatusSnapshot {
            schema_version: 2,
            timestamp: String::new(),
            sessions: vec![sample_session("alpha", SessionStatus::Normal)],
        };
        let mut app = TuiApp::new(snap);

        assert_eq!(
            app.handle_key(key(KeyCode::Char('c'))),
            AppAction::SweepChildren {
                session_id: "alpha".to_string()
            }
        );

        // K -> Esc cancels
        assert_eq!(app.handle_key(key(KeyCode::Char('K'))), AppAction::None);
        assert!(matches!(app.mode, UiMode::ConfirmFullKill { .. }));
        assert_eq!(app.handle_key(key(KeyCode::Esc)), AppAction::None);
        assert_eq!(app.mode, UiMode::Normal);

        // K -> y confirms teardown
        assert_eq!(app.handle_key(key(KeyCode::Char('K'))), AppAction::None);
        assert_eq!(
            app.handle_key(key(KeyCode::Char('y'))),
            AppAction::FullTeardown {
                session_id: "alpha".to_string()
            }
        );
        assert_eq!(app.mode, UiMode::Normal);
    }

    /// Spec: T-TUI-005
    #[test]
    fn t_tui_005_refresh_quit_and_test_backend_rendering() {
        let snap = StatusSnapshot {
            schema_version: 2,
            timestamp: String::new(),
            sessions: vec![
                sample_session("alpha", SessionStatus::Normal),
                sample_session("warn-box", SessionStatus::Warning),
                sample_session("crit-box", SessionStatus::Critical),
            ],
        };
        let mut app = TuiApp::new(snap);

        assert_eq!(
            app.handle_key(key(KeyCode::Char('r'))),
            AppAction::RefreshGit
        );

        let backend = TestBackend::new(110, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render_ui(f, &app)).unwrap();

        let buf = terminal.backend().buffer();
        let mut rendered = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                rendered.push_str(buf[(x, y)].symbol());
            }
            rendered.push('\n');
        }
        assert!(rendered.contains("alpha"));
        assert!(rendered.contains("warn-box"));
        assert!(rendered.contains("crit-box"));
        assert!(rendered.contains(":3000"));
        assert!(rendered.contains("[root]"));
        assert!(rendered.contains("[orphan]"));

        // Also render empty snapshot without panicking
        app.update_snapshot(StatusSnapshot {
            schema_version: 2,
            timestamp: String::new(),
            sessions: Vec::new(),
        });
        terminal.draw(|f| render_ui(f, &app)).unwrap();

        assert_eq!(app.handle_key(key(KeyCode::Char('q'))), AppAction::None);
        assert!(app.should_quit);
    }

    /// Spec: T-TUI-006
    #[test]
    fn t_tui_006_git_refresh_empty_fallback_and_completion_notice() {
        let mut empty_app = TuiApp::new(StatusSnapshot {
            schema_version: 2,
            timestamp: String::new(),
            sessions: Vec::new(),
        });
        assert_eq!(
            empty_app.handle_key(key(KeyCode::Char('r'))),
            AppAction::None
        );
        assert!(!empty_app.git_refreshing);
        assert!(empty_app.notice.contains("No active sessions"));

        let mut active_app = TuiApp::new(StatusSnapshot {
            schema_version: 2,
            timestamp: String::new(),
            sessions: vec![sample_session("alpha", SessionStatus::Normal)],
        });
        assert_eq!(
            active_app.handle_key(key(KeyCode::Char('r'))),
            AppAction::RefreshGit
        );
        assert!(active_app.git_refreshing);
        assert!(active_app.notice.contains("Refreshing"));

        active_app.on_git_refreshed(1);
        assert!(!active_app.git_refreshing);
        assert!(active_app.notice.contains("refreshed (1 repo(s))"));
    }
}
