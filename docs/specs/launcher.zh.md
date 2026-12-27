# 启动器与护栏规格说明（`RUN`）

[简体中文](./launcher.zh.md) | [English](./launcher.en.md) · 返回：[Spec 索引](./README.zh.md) | [README](../../README.md)

---

## 1. 范围与职责

`RUN` 模块负责将用户指定的任意命令封装进独立的会话边界（Linux `systemd --user` 瞬态 scope 或 Windows 命名 Job Object），写入资源护栏属性、执行嵌套递归防护、保护交互式 TTY / Console 状态、在主进程退出时统一自动清理残留子进程，并管理运行态元数据文件的创建与退出清理。

## 2. 核心规则与行为定义

### 2.1 `systemd-run` 参数组装

生成的 `systemd-run` 参数列表须严格满足以下顺序与规则：

1. 固定基础参数：`--user`、`--scope`、`--unit=agent-box-<id>.scope`、`--quiet`。
2. 当检测到 `systemd >= 256` 时附加 `--expand-environment=no`，避免命令行中 `$VAR` 触发警告或被提前展开；低版本省略该参数。
3. 资源护栏参数（`-p`）：
   * `-p MemoryMax=<bytes>`
   * `-p MemorySwapMax=<bytes>`（默认 `0`）
   * 若配置或传入 `memory_high`：`-p MemoryHigh=<bytes>`（否则**不传** `MemoryHigh`）
   * `-p TasksMax=<count>`
   * 若配置或传入 `cpu_quota`：`-p CPUQuota=<percent>`
   * `-p OOMPolicy=<continue|kill>`
4. 分隔符 `--` 后紧跟用户目标命令及全部原始参数。

### 2.2 交互式 TTY / Console 守卫

1. **Linux / Unix**：启动前检查标准输入（fd `0`）是否为 TTY：若是，通过 `tcgetattr` 保存 `termios` 快照并在 RAII `Drop` 守卫中调用 `tcsetattr(..., TCSAFLUSH, ...)` 还原终端状态；非 TTY 安全空操作。
2. **Windows**：通过 `ConsoleModeGuard` 快照并恢复标准输入/输出的 `GetConsoleMode` / `SetConsoleMode` 状态（重定向/非控制台场景安全空操作）；在等待子进程期间通过 `CtrlHandlerGuard`（`SetConsoleCtrlHandler`）忽略自身 `Ctrl+C` 终止，将中断信号转发给前景子进程。

### 2.3 运行态元数据生命周期

1. 元数据目录定位：Linux 使用 `$XDG_RUNTIME_DIR/agent-box` 或 `/run/user/$UID/agent-box`；Windows 使用 `%LOCALAPPDATA%\agent-box\run`（回退 `%TEMP%\agent-box`）。
2. 子进程成功 `spawn` 后立即获得 `root_pid`，通过“写临时文件再 `rename`”的方式原子写入 `<id>.json`（Windows 上对短暂共享冲突 `PermissionDenied` 进行最多 3 次短重试）：
   * 核心字段：`id`、`unit`、`cwd`、`cmd`、`root_pid`、`created_at`（RFC 3339）、`warn_ratio`。
   * 向后兼容的可选字段（主要供 Windows 采集与 IOCP OOM 计数使用）：`memory_max_bytes`、`tasks_max`、`oom_kills`（默认 `0`）。
3. 进程等待退出后（无论退出码是否为 0），主动删除对应的 `<id>.json`（忽略 `ENOENT`）。

### 2.4 退出码透传

`agent-box run` 须透传被包裹命令的真实退出码；Unix 下若子进程因信号终止返回 `128 + signal`（找不到信号值时返回 `1`）。

### 2.5 嵌套与递归防护（`passthrough` / `deny`）

1. 子进程启动时注入环境变量 `AGENT_BOX_SESSION=<id>` 与 `AGENT_BOX_DEPTH=<depth>`。
2. 启动前执行双重嵌套检测（防止 `env -u` 清空变量绕过）：
   * **环境变量信号**：读取 `AGENT_BOX_SESSION` 与 `AGENT_BOX_DEPTH`。
   * **内核态信号**：Linux 解析 `/proc/self/cgroup` 是否位于 `agent-box-*.scope`；Windows 通过 `IsProcessInJob` 检查当前进程是否位于活跃的 `Local\agent-box-<id>` Job Object 中。
3. 命中嵌套时的策略决策：
   * `passthrough`（默认）：打印轻量提示至 stderr，不新建平级 scope 或嵌套 Job，直接在当前边界内执行目标命令并透传退出码。
   * `deny`：返回 `NestedSessionDenied` 错误并拒绝启动。

### 2.6 Windows Job Object 启动与统一退出自动清场

1. **Windows 端**：创建命名 Job Object `Local\agent-box-<id>`，设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_ACTIVE_PROCESS`；若配置 `cpu_quota` 则设置 `JOBOBJECT_CPU_RATE_CONTROL_HARD_CAP`。绑定 IOCP 监听内存触顶事件（更新 `oom_kills`，在 `oom_policy = "kill"` 时调用 `TerminateJobObject`）。以 `CREATE_SUSPENDED` 启动子进程 → `AssignProcessToJobObject` → 恢复线程。当主进程退出且句柄关闭时，内核原子级终止所有残余子进程。
2. **Linux 端统一清场**：通过 `ScopeCleanupGuard` 在等待结束或守卫 `Drop` 时读取 scope 的 `cgroup.procs`；若仍有残留孤儿进程，自动调用 `systemctl --user stop <unit>` 连根清理（若已清空或目录不存在则安全空操作）。

## 3. 边界条件与错误处理

* 目标命令列表为空时，直接返回参数错误。
* `systemd-run` 本身无法执行（如未安装或环境变量缺失 `XDG_RUNTIME_DIR` / D-Bus 不可用）时，返回清晰错误提示并建议执行 `agent-box doctor`。
* 即使被包裹命令快速退出导致在元数据删除时已无对应 scope，清理动作不得报错中断退出码透传。

## 4. 测试用例注册表（`T-RUN-*`）

| 测试编号 | 测试场景 | 前置条件 / 输入 | 预期结果 / 断言 | 对应测试函数前缀 |
| :--- | :--- | :--- | :--- | :--- |
| `T-RUN-001` | 默认策略下的 `systemd-run` 参数组装 | `systemd 257`、默认策略（无 `MemoryHigh` / `CPUQuota`），命令 `["claude", "--help"]` | 包含 `--expand-environment=no`、`MemoryMax`、`MemorySwapMax=0`、`OOMPolicy=continue`、`TasksMax=256`，不含 `MemoryHigh`，末尾为 `-- claude --help` | `t_run_001_` |
| `T-RUN-002` | 老版本 `systemd` 兼容与全量可选护栏参数 | `systemd 252`，显式设 `memory_high=2G`、`cpu_quota=200%`、`oom_policy=kill` | 不包含 `--expand-environment=no`，包含 `-p MemoryHigh=...`、`-p CPUQuota=200%`、`-p OOMPolicy=kill` | `t_run_002_` |
| `T-RUN-003` | 元数据原子写入、内容校验与退出清理 | 创建临时 runtime 目录，写入会话元数据，触发清理守卫 | `<id>.json` 字段完整且格式合法；守卫 `Drop` 后文件被自动删除 | `t_run_003_` |
| `T-RUN-004` | 非 TTY 场景下 `termios` 守卫安全空操作 | 使用非 TTY 文件描述符或管道模拟非交互调用 | 守卫构造与 `Drop` 均安全返回，无 panic 或错误 | `t_run_004_` |
| `T-RUN-005` | 嵌套会话双重检测与策略决策 | 测试环境变量、Linux `/proc/self/cgroup` 片段解析，以及 `passthrough` / `deny` 决策 | 准确提取外层会话 ID（含清空 env 场景）；`passthrough` 透传执行，`deny` 返回拒绝错误 | `t_run_005_` |
| `T-RUN-006` | 统一退出清场守卫对残留与已清空 scope 的处理 | 构造含残留 PID 的合成 scope 与空 scope，触发 `ScopeCleanupGuard` 析构 | 残留 scope 触发 `stop_unit` 回调；空 scope 或缺失目录不触发 | `t_run_006_` |
| `T-RUN-007` | Windows Job Object 实测护栏、控制台守卫与退出连带清理 | 在 Windows 上创建 Job Object 启动父进程并派生后台睡眠孙进程，验证 `ConsoleModeGuard` 无副作用与主进程退出后清理 | 孙进程在父进程退出并关闭 Job 句柄后自动终止且元数据被清理 | `t_run_007_` |
