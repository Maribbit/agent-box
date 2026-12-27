# 配置与会话命名规格说明（`CFG`）

[简体中文](./config.zh.md) | [English](./config.en.md) · 返回：[Spec 索引](./README.zh.md) | [README](../../README.md)

---

## 1. 范围与职责

`CFG` 模块负责加载并校验跨平台配置文件、解析容量与配额字符串、换算 Windows CPU 配额比例、解析嵌套会话策略（`nested_policy`）、合并命令行参数覆盖、校验并生成唯一会话标识（Session ID）及对应的平台 unit 名称（Linux `systemd` scope 或 Windows 命名 Job Object）。

本模块**不负责**实际拉起进程或读写 cgroup 文件系统（分别由 `RUN` 与 `COL` 模块承担）。

## 2. 核心规则与行为定义

### 2.1 配置文件路径与默认值

1. 配置文件按以下优先级定位：
   * **Linux / Unix**：若环境变量 `XDG_CONFIG_HOME` 非空，读取 `$XDG_CONFIG_HOME/agent-box/config.toml`；否则读取 `$HOME/.config/agent-box/config.toml`。
   * **Windows**：若环境变量 `APPDATA` 非空，读取 `%APPDATA%\agent-box\config.toml`；否则回退 `%USERPROFILE%\.config\agent-box\config.toml`。
2. 若配置文件不存在，静默回退到内置默认值，不报错：
   * `memory_max`：`4G`（`4 * 1024^3` 字节）
   * `memory_swap_max`：`0`（0 字节）
   * `memory_high`：`None`（默认不启用内核节流上限）
   * `oom_policy`：`continue`
   * `tasks_max`：`256`
   * `cpu_quota`：`None`（默认不限制 CPU 配额）
   * `warn_ratio`：`0.75`
   * `nested_policy`：`passthrough`（默认透传执行，可选 `deny`）
3. 配置文件结构位于 `[defaults]` 表下，所有字段均为可选。

### 2.2 容量单位与参数解析

1. 内存容量字符串支持无单位纯整数（字节）及 IEC/常见后缀（大小写不敏感，允许前后空白）：
   * `B`：× `1`
   * `K` / `Ki` / `KB` / `KiB`：× `1024`
   * `M` / `Mi` / `MB` / `MiB`：× `1024^2`
   * `G` / `Gi` / `GB` / `GiB`：× `1024^3`
   * `T` / `Ti` / `TB` / `TiB`：× `1024^4`
   * 仅在参数为 `0` 时允许零值（用于 `memory_swap_max`）；`memory_max` 与 `memory_high` 必须大于 `0`。
2. `oom_policy` 仅接受 `"continue"` 与 `"kill"`（大小写不敏感）。
3. `cpu_quota` 须为 `<正整数>%` 格式（如 `"200%"`、`50%`），数值须大于 `0`。在 Windows 上换算为 `JOBOBJECT_CPU_RATE_CONTROL_INFORMATION.CpuRate`（整机总核数万分比）：`round(quota_pct * 100 / max(logical_cpus, 1))`，并钳制在 `[1, 10000]`。
4. `tasks_max` 须为大于 `0` 的整数。
5. `warn_ratio` 须为 `(0.0, 1.0]` 区间内的有限浮点数。
6. `nested_policy` 仅接受 `"passthrough"` 与 `"deny"`（大小写不敏感）。

### 2.3 参数合并优先级

所有运行策略遵循 **`CLI 显式参数 > config.toml > 内置默认值`** 优先级逐字段覆盖；当 `memory_high` 显式存在且 `memory_high > memory_max` 时返回配置校验错误。

### 2.4 会话命名与 Unit 映射

1. 用户显式指定 `--name <id>` 时：
   * 仅允许 `[A-Za-z0-9._-]` 字符，长度 `1..=64`，且不得包含 `/` 或 `..`。
   * 若目标 `<id>` 在当前运行态目录或活跃 scope 中已存在，拒绝启动并报错。
2. 未指定 `--name` 时自动生成 `<prefix>-<4位十六进制>`：
   * `<prefix>` 取当前工作目录基名（basename），将其中的非 `[A-Za-z0-9_-]` 字符替换为 `-`、合并连续 `-` 并裁剪首尾 `-`，截断至最多 24 个字符；若结果为空（如根目录 `/`），回退为 `session`。
   * 后缀为 4 位小写十六进制随机/伪随机字符，若发生重名则重新生成直至唯一。
3. 平台 unit 映射：Linux/WSL2 固定为 `agent-box-<id>.scope`；Windows 固定为命名 Job Object `Local\agent-box-<id>`。

## 3. 边界条件与错误处理

* 配置文件存在但 TOML 语法错误、包含非法容量/枚举/越界比例时，返回明确错误并指明出错字段，不静默忽略错误配置。
* `--name` 含非法字符（如空格、斜杠、空串）或超过 64 字符时，直接返回校验错误。

## 4. 测试用例注册表（`T-CFG-*`）

| 测试编号 | 测试场景 | 前置条件 / 输入 | 预期结果 / 断言 | 对应测试函数前缀 |
| :--- | :--- | :--- | :--- | :--- |
| `T-CFG-001` | 配置文件缺失回退默认值 | 指定不存在的 `config.toml` 路径 | 返回默认策略：`memory_max=4G`、`memory_swap_max=0`、`memory_high=None`、`oom_policy=Continue`、`tasks_max=256`、`warn_ratio=0.75` | `t_cfg_001_` |
| `T-CFG-002` | 容量字符串解析与非法值拒绝 | 输入 `"0"`、`"512m"`、`"2G"`、`"1TiB"` 及非法值 `"-1G"`、`""`、`"10X"` | 合法值换算为精确字节数；非法值返回 `Err` | `t_cfg_002_` |
| `T-CFG-003` | TOML 加载与 CLI 覆盖优先级 | TOML 配置 `memory_max="2G"`、`tasks_max=128`，CLI 传 `--mem 6G` | 最终生效 `memory_max=6G`、`tasks_max=128` | `t_cfg_003_` |
| `T-CFG-004` | 非法配置校验（`high > max` / 越界 `warn_ratio`） | `memory_high="5G"` 且 `memory_max="4G"`，或 `warn_ratio=1.5` | 校验返回 `Err` | `t_cfg_004_` |
| `T-CFG-005` | 显式与自动会话名生成与规范化 | 合法/非法 `--name`；以及 CWD 为 `"/tmp/my app.v1"` 和 `"/"` 自动命名 | 非法 `--name` 被拒绝；自动名匹配 `my-app-v1-[0-9a-f]{4}` 与 `session-[0-9a-f]{4}`，且 unit 与当前平台映射一致 | `t_cfg_005_` |
| `T-CFG-006` | `nested_policy` 解析、CLI 覆盖与跨平台 unit 映射 | 测试 `"passthrough"`/`"deny"`/非法值、TOML 与 `--nested` 覆盖，以及 Linux/Windows unit 辅助函数 | 非法值被拒绝；CLI 覆盖生效；`linux_scope_unit_for_id` 与 `windows_job_name_for_id` 及 `id_from_unit_name` 双向一致 | `t_cfg_006_` |
| `T-CFG-007` | Windows CPU 配额到 `CpuRate` 换算与钳制 | 测试 `200%`（8 核）、`1%`（64 核）、`1600%`（4 核）与非法配额 | 分别换算为 `2500`、`1`（下限钳制）、`10000`（上限钳制）；非法输入返回 `Err` | `t_cfg_007_` |
