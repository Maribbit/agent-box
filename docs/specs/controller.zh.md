# 分级控制器规格说明（`CTL`）

[简体中文](./controller.zh.md) | [English](./controller.en.md) · 返回：[Spec 索引](./README.zh.md) | [README](../../README.md)

---

## 1. 范围与职责

`CTL` 模块负责执行对目标会话的跨平台清理控制动作，包含整组连根清场（Linux `systemctl --user stop <unit>` / Windows `TerminateJobObject` 并清理元数据）、仅清场子进程与孤儿进程（`--children-only`，保留 `root_pid`），以及单 PID 精准终止，内部统一抽象为 `SignalMode::Graceful | Force`。

## 2. 核心规则与行为定义

### 2.1 目标会话解析

给定 `<id>`（支持传裸会话名如 `backend-a3f1`、Linux unit 名 `agent-box-backend-a3f1.scope` 或 Windows 命名 Job 名 `Local\agent-box-backend-a3f1`）：
1. 规范化解析出 `<id>` 与当前平台对应的 `<unit>`。
2. 校验该会话在当前内核对象（cgroup scope / Job Object）或 runtime 元数据中至少一处存在；若均不存在，返回明确的“会话不存在”错误。

### 2.2 整组连根清场（默认模式）

1. Linux 执行 `systemctl --user stop <unit>`；Windows 调用 `OpenJobObjectW` + `TerminateJobObject`，由内核向会话内全部进程（含脱壳孤儿）下发终止信号。
2. 若命令成功退出，删除对应 `<id>.json` 元数据文件（忽略 `ENOENT`）。

### 2.3 仅清场子进程 / 保主会话（`--children-only`）

1. 读取目标会话当前活跃 PID 集合（Linux `cgroup.procs` / Windows `JobObjectBasicProcessIdList`）。
2. 查询会话对应的 `root_pid`（来自元数据）；若元数据缺失或 `root_pid` 已退出，无法区分根进程时返回明确错误（提示改用整组清场），避免误杀。
3. 过滤出所有 **`pid != root_pid`** 的目标 PID 集合：
   * 若集合为空，正常返回 `Ok`（报告清理 0 个子进程）。
   * 否则逐个发送抽象终止信号：默认 `SignalMode::Graceful`（Linux `SIGTERM`；Windows 尽力尝试 `GenerateConsoleCtrlEvent` 并退回 `TerminateProcess`），传入 `--force` 时为 `SignalMode::Force`（Linux `SIGKILL` / Windows `TerminateProcess`）。
4. 不删除元数据文件，确保主 Agent 会话继续保持纳管与可观测状态。

### 2.4 精准点杀单个进程（供 TUI `k` 调用）

1. 校验目标会话存在，读取其活跃 PID 列表并确认目标 `pid` 确实属于该会话（防止误杀无关宿主机进程）。
2. 默认发送 `SignalMode::Graceful`，`force = true` 时发送 `SignalMode::Force`；进程已提前退出视作成功。

## 3. 边界条件与错误处理

* 向子进程发信号时遇到 `ESRCH`（进程在筛选与发送信号之间刚自然退出），视为已清理，不报错。
* 遇到 `EPERM` 等权限错误时立即返回可读错误。

## 4. 测试用例注册表（`T-CTL-*`）

| 测试编号 | 测试场景 | 前置条件 / 输入 | 预期结果 / 断言 | 对应测试函数前缀 |
| :--- | :--- | :--- | :--- | :--- |
| `T-CTL-001` | 会话名与 unit 名规范化解析 | 输入 `"api-1234"` 与 `"agent-box-api-1234.scope"`；以及不存在会话 `"missing"` | 前者均解析为 `(id="api-1234", unit="agent-box-api-1234.scope")`；后者返回未找到错误 | `t_ctl_001_` |
| `T-CTL-002` | `--children-only` 目标 PID 过滤与信号选择 | 活跃 PIDs `[100, 101, 102]`，`root_pid=100`，分别测试默认与 `--force` | 目标集合严格为 `[101, 102]`（绝不包含 `100`）；默认发 `SIGTERM`，`--force` 发 `SIGKILL` | `t_ctl_002_` |
| `T-CTL-003` | 整组清场执行器调用与元数据清理 | 注入 mock 执行器及临时元数据 `<id>.json` | 调用 `systemctl --user stop <unit>` 并移除 `<id>.json` | `t_ctl_003_` |
| `T-CTL-004` | 单 PID 点杀的归属校验与信号升级 | 会话含 PIDs `[100, 101]`，分别点杀 `101`（默认/`force`）与外部 `999` | `101` 按标志发送 `SignalMode::Graceful`/`Force`；不属于该会话的 `999` 被拒绝返回 `Err` | `t_ctl_004_` |
| `T-CTL-005` | 跨平台目标名规范化与 `SignalMode` 分发 | 分别输入 `"api-1"`、`"agent-box-api-1.scope"`、`"Local\\agent-box-api-1"` 及无效名称 | 合法输入均提取 ID `"api-1"` 与当前平台 unit 名；`Graceful`/`Force` 显示名正确 | `t_ctl_005_` |
