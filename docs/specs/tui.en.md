# Interactive TUI Specification (`TUI`)

[简体中文](./tui.zh.md) | [English](./tui.en.md) · Back to: [Spec Index](./README.en.md) | [README](../../README.md)

---

## 1. Scope & Responsibilities

The `TUI` module implements `agent-box top` using `ratatui` + `crossterm`, rendering a dual-pane real-time task manager (upper session overview + lower process tree) driven by a pure state machine consuming `StatusSnapshot` data and issuing tiered `CTL` actions.

This module consumes snapshots from `COL` and invokes `CTL` actions; it never parses raw cgroup or `/proc` files directly.

## 2. Normative Rules & Behavior

### 2.1 Dual-Pane Layout & Visual Elements

1. **Header & Status Bar**: Displays app title, active session count, and the latest action notice or confirmation prompt.
2. **Upper Pane (Session Overview)**: Shows session ID, health badge (`normal` green / `warning` yellow / `critical` red), **dual-segment memory bar** (highlighted `anon` working set + dimmed `file` cache relative to `max`), PSI (`some`/`full`), process & orphan counts, listening ports, and `Workspace Dirty` count.
3. **Lower Pane (Selected Session Process Tree)**: Renders a hierarchical indented tree (`root_pid` first, with `[root]` / `[orphan]` badges), PID, per-process RSS, PID-bound ports, and full command line.
4. **Footer Keybinding Bar**: Lists navigation and control shortcuts.

### 2.2 Focus Navigation & Selection Clamping

1. `Tab` toggles focus between the upper pane (sessions) and lower pane (process tree); `Up` / `Down` moves selection within the focused pane.
2. Whenever snapshots refresh with fewer sessions or processes, selection indices clamp safely within bounds (`0` when empty), never panicking out of bounds.
3. Switching the selected session resets the process selection index to `0` and clears any pending `SIGKILL` escalation state.

### 2.3 Keybindings & Confirmation Flow

* `k` (Targeted PID Kill):
  * First press on a PID sends a graceful termination signal (`SignalMode::Graceful`: Linux `SIGTERM` / Windows best-effort console interrupt with `TerminateProcess` fallback), records pending escalation target `(session_id, pid)`, and prompts to press `k` again to escalate to forced kill.
  * Second consecutive press on the same PID sends a forced termination signal (`SignalMode::Force`: Linux `SIGKILL` / Windows `TerminateProcess`) and clears the pending target.
* `c` (Children-Only Sweep): Invokes `CTL` `--children-only` on the selected session, preserving `root_pid`.
* `K` (Full Session Teardown with Confirmation):
  * Enters `ConfirmFullKill` state displaying `Press y/Enter to stop <id>, any other key to cancel`.
  * Executes full teardown only on `y` / `Y` / `Enter`; cancels cleanly on `Esc` / `n` or any other key.
* `r` (Manual Git Refresh):
  * When zero sessions are active (`sessions` is empty), display `No active sessions to refresh` and return `AppAction::None` without dispatching a background job.
  * Otherwise set the refreshing notice and trigger an asynchronous Git refresh; once the worker returns, automatically transition the notice from "Refreshing..." to completion so it never gets stuck.
* `q` / `Ctrl+C`: Sets `should_quit = true`, allowing the RAII terminal guard to leave alternate screen and restore raw mode cleanly.

### 2.4 Dual-Segment Memory Bar Math

Given `anon_bytes`, `file_bytes`, `max_bytes`, and total bar width `width`:
1. If `max_bytes` is `None` or `0`, return `(0, 0)` (no division by zero).
2. `anon_cells = round(min(anon / max, 1.0) * width)`.
3. `file_cells = min(round(file / max * width), width - anon_cells)`, guaranteeing `anon_cells + file_cells <= width`.

## 3. Edge Cases & Error Handling

* Port FD scans are rate-limited independently inside the TUI event loop (default every 2s); Git dirty counts refresh asynchronously on a background worker thread (default every 10s and on `r`) so UI rendering and key input never block.
* Control errors (e.g., vanished session or missing `root_pid`) display cleanly in the header status banner without crashing the TUI.
* Empty snapshots and very small terminal viewports render safely without panicking.

## 4. Test Case Registry (`T-TUI-*`)

| Test ID | Scenario | Preconditions / Input | Expected Outcome / Assertions | Test Function Prefix |
| :--- | :--- | :--- | :--- | :--- |
| `T-TUI-001` | Focus navigation, shrink clamping & process tree badges | Snapshot with 2 sessions and 3-level process tree (`[root]` + `[orphan]`); send `Down`/`Tab` then shrink to empty | Selection indices advance & clamp safely to `0`; tree rows contain `[root]`, `[orphan]`, and tree connectors | `t_tui_001_` |
| `T-TUI-002` | Dual-segment memory bar width & overflow clamping | Normal ratio, overflow `anon+file > max`, and `max=None` | Returns exact `(anon_cells, file_cells)` always satisfying `anon_cells + file_cells <= width` | `t_tui_002_` |
| `T-TUI-003` | `k` key `SIGTERM` then `SIGKILL` escalation | Press `k` twice on same PID, then move selection and press `k` | First yields `KillPid { force: false }`, second yields `KillPid { force: true }`, moving selection resets escalation | `t_tui_003_` |
| `T-TUI-004` | `c` children sweep & `K` confirmation/cancellation flow | Send `c`, `K -> Esc`, and `K -> y` | `c` yields `SweepChildren`; `K -> Esc` cancels with no action; `K -> y` yields `FullTeardown` | `t_tui_004_` |
| `T-TUI-005` | `r`/`q` keys & `TestBackend` multi-state rendering | Send `r`, `q`, and render empty, normal/warning/critical snapshots via `ratatui::TestBackend` | `r` yields `RefreshGit`, `q` sets `should_quit`; buffer renders without panic showing session IDs, ports, and status | `t_tui_005_` |
| `T-TUI-006` | `r` key empty-session fallback & completion notice reset | Press `r` with 0 sessions; press `r` with active session then invoke `on_git_refreshed` | Empty session returns `AppAction::None` with clear notice; active session transitions out of "Refreshing..." upon callback | `t_tui_006_` |
