# 命令行与 JSON 契约规格说明（`CLI`）

[简体中文](./cli.zh.md) | [English](./cli.en.md) · 返回：[Spec 索引](./README.zh.md) | [README](../../README.md)

---

## 1. 范围与职责

`CLI` 模块定义 `agent-box` 的命令行入口、子命令与选项解析、面向人类的摘要格式化输出，以及 `status --json` 的 Schema v2 序列化契约。

## 2. 核心规则与行为定义

### 2.1 子命令集合

* `agent-box doctor [--json]`
* `agent-box run [--name <id>] [--mem <size>] [--swap <size>] [--high <size>] [--tasks <n>] [--cpu <quota>] [--oom-policy <continue|kill>] [--nested <passthrough|deny>] -- <cmd...>`
* `agent-box status [--json]`
* `agent-box kill <name> [--children-only] [--force]`
* `agent-box top [--interval-ms <ms>]`
* `agent-box update [--version <ver>] [--force]`

### 2.2 `status --json` Schema v2 契约

1. 顶层对象字段：`schema_version`（固定 `2`）、`timestamp`（RFC 3339）、`sessions`（数组，无活跃会话时为 `[]`）。
2. 每个会话对象字段：
   * `id`、`unit`、`cwd`、`cmd`、`root_pid`、`root_alive`、`created_at`、`status`（`"normal"` | `"warning"` | `"critical"`）
   * `memory`：`current_bytes`、`anon_bytes`、`file_bytes`、`high_bytes`、`max_bytes`、`swap_current_bytes`、`swap_max_bytes`、`psi_some_avg10`、`psi_full_avg10`、`oom_kills`
   * `tasks`：`current`、`max`
   * `ports`：数组元素含 `port`、`proto`、`addr`、`pid`
   * `workspace_dirty_files`：Git 工作区脏文件数或 `null`
   * `processes`：数组元素含 `pid`、`ppid`、`cmd`、`rss_bytes`、`is_orphan`

### 2.3 退出码约定

* `doctor`：全部通过或仅存在 `Warn` 返回 `0`；存在任意 `Fail` 返回 `1`。
* `run`：透传被包裹子进程的退出码（信号退出返回 `128 + sig`）；启动前校验失败返回非零。
* `status` / `kill`：成功返回 `0`，参数或执行失败返回非零。

## 3. 边界条件与错误处理

* `run` 缺少 `-- <cmd...>` 或传入空命令时，由参数解析阶段直接报错退出。
* 当无任何活跃会话时，`status` 在人类可读模式输出清晰空状态提示；`status --json` 输出合法 JSON（`"sessions": []`）。

## 4. 测试用例注册表（`T-CLI-*`）

| 测试编号 | 测试场景 | 前置条件 / 输入 | 预期结果 / 断言 | 对应测试函数前缀 |
| :--- | :--- | :--- | :--- | :--- |
| `T-CLI-001` | 各子命令参数解析（含连字符命令透传） | 解析 `doctor`、`run --mem 2G -- claude --flag -v`、`status --json`、`kill api --children-only --force` | 参数精确映射，被包裹命令中的 `--flag -v` 不被 `agent-box` 拦截解析 | `t_cli_001_` |
| `T-CLI-002` | `status --json` Schema v2 序列化契约 | 构造包含内存/PSI/孤儿进程的快照模型并序列化 | JSON 含 `schema_version: 2` 及全体规范字段（含 `ports: []` 与 `workspace_dirty_files: null`） | `t_cli_002_` |
| `T-CLI-003` | 空会话场景的 JSON 与表格渲染 | `sessions: []` 的空快照 | JSON 反序列化 `sessions` 为空数组；表格输出非空且包含明确空状态提示 | `t_cli_003_` |
| `T-CLI-004` | `top` 子命令解析与 `status` 表格端口/Git 列渲染 | 解析 `top` 与 `top --interval-ms 1000`；渲染含监听端口与脏文件数的会话快照 | 刷新间隔精确解析；表格包含端口列表与脏文件数 | `t_cli_004_` |
| `T-CLI-005` | `run --nested` 参数解析 | 解析 `run --nested passthrough -- cmd`、`run --nested deny -- cmd` 及未指定 `--nested` | 精确映射为 `Some("passthrough")`、`Some("deny")` 与 `None` | `t_cli_005_` |
| `T-CLI-006` | `update` 子命令参数解析 | 解析 `update` 与 `update --version 0.2.0 --force` | 精确映射 `version` 与 `force` 标志 | `t_cli_006_` |
