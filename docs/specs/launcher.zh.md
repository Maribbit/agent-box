# 启动器与护栏规格说明（`RUN`）

[简体中文](./launcher.zh.md) | [English](./launcher.en.md) · 返回：[Spec 索引](./README.zh.md) | [README](../../README.md)

---

## 1. 范围与职责

`RUN` 模块负责将用户指定的任意命令封装进独立的 `systemd --user` 瞬态 scope，写入资源护栏属性、保护交互式 TTY 的 `termios` 状态，并管理运行态元数据文件（`/run/user/$UID/agent-box/<id>.json`）的创建与退出清理。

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

### 2.2 交互式 TTY 与 `termios` 守卫

1. 启动前检查标准输入（fd `0`）是否为 TTY：
   * 若是 TTY，通过 `tcgetattr` 保存当前 `termios` 快照。
   * 通过 RAII `Drop` 守卫以及信号捕获（恢复期间确保在正常退出、命令异常退出或收到外部终止信号后复位）调用 `tcsetattr(..., TCSAFLUSH, ...)` 还原终端状态。
2. 若标准输入非 TTY（管道、后台测试或非交互场景），跳过 `termios` 操作且不报错。

### 2.3 运行态元数据生命周期

1. 元数据目录定位：若 `XDG_RUNTIME_DIR` 非空则使用 `$XDG_RUNTIME_DIR/agent-box`，否则回退 `/run/user/$UID/agent-box`。
2. `systemd-run` 子进程成功 `spawn` 后立即获得 `root_pid`（即该 scope 的入口进程 PID），通过“写临时文件再 `rename`”的方式原子写入 `<id>.json`：
   * 字段：`id`、`unit`、`cwd`、`cmd`、`root_pid`、`created_at`（RFC 3339）、`warn_ratio`。
3. 进程等待退出后（无论退出码是否为 0），主动删除对应的 `<id>.json`（忽略 `ENOENT`）。

### 2.4 退出码透传

`agent-box run` 须透传被包裹命令的真实退出码；若子进程因信号终止，遵循 Unix 惯例返回 `128 + signal`（找不到信号值时返回 `1`）。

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
