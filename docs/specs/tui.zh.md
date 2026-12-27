# 交互式终端界面规格说明（`TUI`）

[简体中文](./tui.zh.md) | [English](./tui.en.md) · 返回：[Spec 索引](./README.zh.md) | [README](../../README.md)

---

## 1. 范围与职责

`TUI` 模块基于 `ratatui` + `crossterm` 实现 `agent-box top` 实时交互式任务管理器，以“上半区会话总览 + 下半区进程树详情”的双面板布局展示全部纳管会话，并通过状态机消费 `StatusSnapshot` 与分级控制指令。

本模块仅消费 `COL` 提供的数据快照并调用 `CTL` 执行控制动作，不直接解析 cgroup 或 `/proc` 原始文件。

## 2. 核心规则与行为定义

### 2.1 双面板布局与视觉元素

1. **顶部标题与通知栏**：展示应用标题、当前活跃会话数、以及最新操作反馈或高危操作二次确认提示。
2. **上半区（会话总览）**：展示会话 ID、状态灯（`normal` 绿 / `warning` 黄 / `critical` 红）、**双色内存进度条**（高亮 `anon` 工作集 + 暗色 `file` 缓存占 `max` 比例）、PSI（`some`/`full`）、进程数与孤儿计数、监听端口列表、以及 `Workspace Dirty` 改动数。
3. **下半区（当前选中会话进程树）**：按父子关系递归构建缩进树（根进程置顶，含 `[root]` / `[orphan]` 徽章），展示 PID、单进程 RSS、该 PID 绑定的监听端口及完整命令行。
4. **底部快捷键提示栏**：清晰标明导航与操作按键。

### 2.2 焦点导航与边界收敛

1. `Tab` 在上半区（会话列表）与下半区（进程树）间切换焦点；`Up` / `Down` 在当前焦点列表内上下移动选中项。
2. 每次刷新快照后，若会话数或进程数缩减导致原索引越界，自动收敛（clamp）至合法范围（列表为空时重置为 `0`），绝不越界 panic。
3. 切换选中会话时，自动重置进程树选中索引为 `0` 并清除上一次待升级点杀状态。

### 2.3 交互快捷键与确认流

* `k`（单进程点杀）：
  * 首次对某 `pid` 按下 `k`：向该进程发送温和终止信号（`SignalMode::Graceful`：Linux `SIGTERM` / Windows 尽力尝试控制台中断并退回 `TerminateProcess`），并在状态栏提示“再次按 `k` 升级为强制终止”，同时记录待升级目标 `(session_id, pid)`。
  * 在未切换目标前再次按下 `k`：对该 `pid` 发送强制终止信号（`SignalMode::Force`：Linux `SIGKILL` / Windows `TerminateProcess`）并清空待升级状态。
* `c`（仅清子进程）：调用 `CTL` 的 `--children-only` 清理当前选中会话的全部子进程与孤儿进程，保留主进程。
* `K`（整组连根清场，带二次确认）：
  * 按下 `K` 进入确认态（`ConfirmFullKill`），状态栏高亮提示 `Press y/Enter to stop <id>, any other key to cancel`。
  * 仅在收到 `y` / `Y` / `Enter` 时执行整组清场；收到 `Esc` / `n` 或其他任意键则取消并退出确认态。
* `r`（手动刷新 Git）：
  * 若当前无活跃会话（`sessions` 为空），提示 `No active sessions to refresh` 且不触发后台刷新；
  * 否则设置刷新中提示并触发后台异步工作区 Git 刷新；后台结果返回后自动将状态栏从“刷新中”更新为完成提示（不滞留）。
* `q` / `Ctrl+C`：设置退出标记，经由 RAII 终端守卫恢复常规屏幕与原始终端模式后干净退出。

### 2.4 双色内存条分段比例计算

给定 `anon_bytes`、`file_bytes`、`max_bytes` 及进度条总字符宽度 `width`：
1. 若 `max_bytes` 为 `None` 或 `0`，返回 `(0, 0)`（不除以零）。
2. `anon_cells = round(min(anon / max, 1.0) * width)`；
3. `file_cells = min(round(file / max * width), width - anon_cells)`，确保 `anon_cells + file_cells <= width` 永不溢出。

## 3. 边界条件与错误处理

* 端口 FD 扫描在 TUI 主循环中按独立低频节流（默认每 2 秒更新一次）；Git 脏文件数在后台线程异步刷新（默认每 10 秒及按 `r` 时触发），绝不阻塞按键响应与 UI 渲染。
* 当任何控制动作返回错误（如会话已消失或 `root_pid` 不可用），将可读错误显示在顶部状态栏，不崩溃退出 TUI。
* 即使会话列表为空或终端尺寸极小，渲染器均须安全绘制不 panic。

## 4. 测试用例注册表（`T-TUI-*`）

| 测试编号 | 测试场景 | 前置条件 / 输入 | 预期结果 / 断言 | 对应测试函数前缀 |
| :--- | :--- | :--- | :--- | :--- |
| `T-TUI-001` | 焦点导航、列表缩容越界收敛与进程树缩进徽章 | 含 2 个会话及 3 层进程（含 `[root]` 与 `[orphan]`）的快照，执行 `Down`/`Tab` 后缩容为空 | 导航索引正确变化且缩容后安全归零；进程树行包含 `[root]`、`[orphan]` 与树形前缀 | `t_tui_001_` |
| `T-TUI-002` | 双色内存进度条分段宽度与溢出保护 | 测试正常比例、`anon+file > max` 溢出、以及 `max=None` 场景 | 返回精确 `(anon_cells, file_cells)` 且始终满足 `anon_cells + file_cells <= width` | `t_tui_002_` |
| `T-TUI-003` | `k` 键首次 `SIGTERM` 与二次升级 `SIGKILL` | 选中某子进程后连续两次输入 `k`（及切换选中后输入 `k`） | 首次产出 `KillPid { force: false }`，第二次同 PID 产出 `KillPid { force: true }`，切换目标后重置 | `t_tui_003_` |
| `T-TUI-004` | `c` 键清子进程与 `K` 键二次确认/取消流 | 分别输入 `c`、`K -> Esc`、`K -> y` | `c` 产出 `SweepChildren`；`K -> Esc` 取消且无控制动作；`K -> y` 产出 `FullTeardown` | `t_tui_004_` |
| `T-TUI-005` | `r`/`q` 按键响应与 `TestBackend` 全状态渲染 | 输入 `r`、`q`，并用 `ratatui::TestBackend` 渲染空态、正常/预警/严重态快照 | `r` 产出 `RefreshGit`、`q` 置位 `should_quit`；缓冲区无 panic 且包含会话名、端口与状态文本 | `t_tui_005_` |
| `T-TUI-006` | `r` 键空会话兜底与刷新完成状态回落 | 空会话时按 `r`；有会话按 `r` 后触发 `on_git_refreshed` 回调 | 空会话返回 `AppAction::None` 并提示无活跃会话；有会话回调后清除“刷新中”提示并更新为已完成 | `t_tui_006_` |
