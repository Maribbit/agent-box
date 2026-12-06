# 环境自检规格说明（`DOC`）

[简体中文](./doctor.zh.md) | [English](./doctor.en.md) · 返回：[Spec 索引](./README.zh.md) | [README](../../README.md)

---

## 1. 范围与职责

`DOC` 模块实现 `agent-box doctor` 环境自检能力，探测宿主机 Linux / WSL2 的 cgroup v2、systemd 用户委托、控制器、PSI 与 Swap 状态，并输出结构化诊断结果与可执行的修复指引。

本模块为**只读诊断**，不主动修改系统配置文件。

## 2. 核心规则与行为定义

### 2.1 检查项与状态判定

每项检查产出三态之一：`Pass`、`Warn`、`Fail`：

| 检查 ID | 检查内容 | `Pass` 条件 | `Warn` 条件 | `Fail` 条件 |
| :--- | :--- | :--- | :--- | :--- |
| `cgroup_v2` | `/sys/fs/cgroup` 挂载类型 | 挂载类型为统一 `cgroup2` | — | 未挂载或非 `cgroup2`（如 legacy v1/hybrid） |
| `systemd_user` | PID 1 与用户级 systemd 委托 | PID 1 为 `systemd`、`user@$UID.service` 为 `active` 且 `Delegate=yes` | `user@$UID.service` 处于 `active` 但未能读取 `Delegate` 属性 | PID 1 非 `systemd`，或 `user@$UID.service` 非 `active`，或明确 `Delegate=no` |
| `controllers` | 用户子树控制器委托 | `cgroup.subtree_control` 同时包含 `memory`、`pids`、`cpu` | 包含 `memory` 与 `pids`，仅缺少 `cpu`（此时 `CPUQuota` 不可用） | 缺少 `memory` 或 `pids` |
| `psi_and_swap` | PSI 与内存/Swap 观测 | `/proc/pressure/memory` 可读 | PSI 不可用（降级为仅基于 `anon` 比例告警） | — |
| `systemd_version` | `systemd` 版本特性探测 | 版本 ≥ 256（支持 `--expand-environment=no`） | 版本 < 256 或无法解析（自动省略该参数兼容运行） | — |

### 2.2 修复指引与总体结论

1. 当任意项为 `Fail` 时，诊断报告须附带对应的精确修复建议（如 `.wslconfig` 核参数、`/etc/wsl.conf` 开启 `systemd=true`、或 `/etc/systemd/system/user@.service.d/delegate.conf` 委托配置）。
2. `overall_ok` 当且仅当不存在任何 `Fail` 项时为 `true`（存在 `Warn` 仍视为 `overall_ok = true`）。
3. 当 `overall_ok = false` 时，CLI `doctor` 命令以非零退出码（`1`）退出。

## 3. 边界条件与错误处理

* 读取 `/proc/1/comm`、`/sys/fs/cgroup/...` 或执行 `systemctl` 失败时，将具体错误记录在对应检查项的详情与修复建议中，继续完成其余检查项，不因单项失败而提前崩溃。

## 4. 测试用例注册表（`T-DOC-*`）

| 测试编号 | 测试场景 | 前置条件 / 输入 | 预期结果 / 断言 | 对应测试函数前缀 |
| :--- | :--- | :--- | :--- | :--- |
| `T-DOC-001` | 健康 WSL2/Debian 257 环境全通过 | 注入 `cgroup2`、`systemd`、`Delegate=yes`、`memory pids cpu`、PSI 可用、`systemd 257` | 5 项均为 `Pass`，`overall_ok == true` | `t_doc_001_` |
| `T-DOC-002` | 缺少 `memory` 控制器委托触发 Fail 与修复指引 | `subtree_control` 仅含 `pids`、`Delegate=no` | `systemd_user` 与 `controllers` 为 `Fail`，输出包含 `Delegate=yes` 修复提示，`overall_ok == false` | `t_doc_002_` |
| `T-DOC-003` | 缺少 `cpu` 控制器与老版本 systemd 仅 Warn | `subtree_control` 含 `memory pids`（缺 `cpu`）、`systemd 252`、PSI 缺失 | 相关项为 `Warn` 且无 `Fail`，`overall_ok == true` | `t_doc_003_` |
| `T-DOC-004` | 非 cgroup2 或非 systemd PID 1 判定失败 | `/proc/mounts` 为 cgroup v1 且 PID 1 为 `init` | `cgroup_v2` 与 `systemd_user` 均为 `Fail`，含 `.wslconfig`/`wsl.conf` 修复提示 | `t_doc_004_` |
