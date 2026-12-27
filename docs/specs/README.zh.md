# 模块规格说明（Spec）索引与编写模板

[简体中文](./README.zh.md) | [English](./README.en.md) · 返回入口：[README](../../README.md)

---

本目录存放 `agent-box` 各功能模块的双语权威规格说明（`<module>.zh.md` 与 `<module>.en.md`）。

按照 [贡献指南](../contributing.zh.md) 的工程标准：
* **无 Spec 不写业务代码**：每个模块在启动开发时率先在此建立双语 Spec 文件，随工程进度持续维护。
* **文字规格与测试编号合一**：每份 Spec 同时定义行为规则与 `T-<MOD>-<NNN>` 测试编号，并与代码中的 `fn t_<mod>_<nnn>_*` 测试函数严格一一对应。

---

## 1. 模块代号与 Spec 注册表

| 模块代号 (`<MOD>`) | 模块名称 | Spec 文件路径 | 职责范围 | 当前状态 |
| :--- | :--- | :--- | :--- | :--- |
| `CFG` | 配置与会话命名 | [config.zh.md](./config.zh.md) / [config.en.md](./config.en.md) | 跨平台 `config.toml` 解析、容量单位换算、CPU 配额换算、`nested_policy`、CLI 覆盖优先级、默认会话名与平台 unit 映射 | 已实现 (跨平台) |
| `DOC` | 环境自检 | [doctor.zh.md](./doctor.zh.md) / [doctor.en.md](./doctor.en.md) | Linux/WSL2（`cgroup2`、systemd 委托、控制器、PSI、Swap）与 Windows（Job Object、版本、内存、VT、运行态目录）诊断及修复建议 | 已实现 (跨平台) |
| `RUN` | 启动器与护栏 | [launcher.zh.md](./launcher.zh.md) / [launcher.en.md](./launcher.en.md) | Linux `systemd-run` 与 Windows Job Object 启动、嵌套防护、TTY/Console 保护、统一退出自动清场、元数据生命周期 | 已实现 (跨平台) |
| `COL` | 采集器与状态判定 | [collector.zh.md](./collector.zh.md) / [collector.en.md](./collector.en.md) | Linux cgroup/`/proc` 与 Windows Job Object/Win32 纯内核态采集、进程树与孤儿判定、端口映射、元数据 GC | 已实现 (跨平台) |
| `CTL` | 分级控制器 | [controller.zh.md](./controller.zh.md) / [controller.en.md](./controller.en.md) | 跨平台目标解析、单 PID 点杀、仅清理子进程（`--children-only`）、整组 scope / Job 清场 | 已实现 (跨平台) |
| `CLI` | 命令行与 JSON 契约 | [cli.zh.md](./cli.zh.md) / [cli.en.md](./cli.en.md) | CLI 参数解析（含 `--nested`、`update`）、退出码约定、`status --json` Schema v3 序列化契约 | 已实现 (跨平台) |
| `TUI` | 交互式终端界面 | [tui.zh.md](./tui.zh.md) / [tui.en.md](./tui.en.md) | `top` 视图状态机、双色内存条渲染、跨平台快捷键交互与确认流 | 已实现 (跨平台) |
| `UPD` | 更新与版本管理 | [updater.zh.md](./updater.zh.md) / [updater.en.md](./updater.en.md) | 安装来源识别、零依赖 `update` 子命令委派、Windows `.exe.old` 暂存回滚与清理 | 已实现 (跨平台) |

> 新增模块时，须先在上表中注册唯一的 `<MOD>` 代号，再创建对应的 `.zh.md` 与 `.en.md` 文件。

---

## 2. 模块 Spec 标准模板

新建 `docs/specs/<module>.zh.md`（及对应 `.en.md`）时，统一采用以下四节结构：

```markdown
# <模块名称> 规格说明（`<MOD>`）

[简体中文](./<module>.zh.md) | [English](./<module>.en.md) · 返回：[Spec 索引](./README.zh.md) | [README](../../README.md)

---

## 1. 范围与职责

简要界定本模块的输入边界、核心职责及不包含的内容（Non-goals）。

## 2. 核心规则与行为定义

按子功能分小节（`2.1`、`2.2`...）明确描述正常路径、数据结构、状态转换及参数优先级。

## 3. 边界条件与错误处理

明确列出异常场景（如文件瞬时消失 `ENOENT`、权限不足、非法配置值、外部信号中断等）的预期处理方式与错误返回。

## 4. 测试用例注册表（`T-<MOD>-*`）

| 测试编号 | 测试场景 | 前置条件 / 输入 | 预期结果 / 断言 | 对应测试函数前缀 |
| :--- | :--- | :--- | :--- | :--- |
| `T-<MOD>-001` | <一句话场景描述> | <输入或环境准备> | <精确可断言的输出或状态> | `t_<mod>_001_` |
| `T-<MOD>-002` | <一句话场景描述> | <输入或环境准备> | <精确可断言的输出或状态> | `t_<mod>_002_` |
```
