# agent-box

面向 Linux / WSL2 的 Coding Agent 会话级资源护栏与任务管理器（当前状态：**Phase 2 CLI + 内置 TUI 已实现**）。  
Session-level resource guardrail and task manager for Coding Agents on Linux / WSL2 (Status: **Phase 2 CLI + Built-in TUI implemented**).

---

## 安装 / Installation

在 Linux / WSL2 中任选一种方式安装：

```bash
# 方式 1：从 GitHub Releases 下载静态单二进制（零动态库依赖，支持 x86_64 / aarch64）
curl -fsSL https://github.com/Maribbit/agent-box/releases/latest/download/install.sh | sh

# 方式 2：通过 cargo-binstall 直接拉取预编译包
cargo binstall agent-box

# 方式 3：从源码构建
cargo install --path .
```

## 快速开始 / Quick Start

```bash
# 1. 自检 cgroups v2、systemd 用户委托与 PSI 环境
agent-box doctor

# 2. 带内存/Swap/PID 护栏运行任意 Agent 或命令（默认 MemoryMax=4G, MemorySwapMax=0, OOMPolicy=continue）
agent-box run --mem 4G --swap 0 -- claude

# 3. 查看活跃会话、内存细分、监听端口与工作区 Git 改动（table / Schema v2 JSON）
agent-box status
agent-box status --json

# 4. 启动内置交互式 TUI 任务管理器（双色内存条、进程树、孤儿标记与分级清理）
agent-box top

# 5. 命令行仅清理子进程与孤儿进程（保留主 Agent 会话），或整组连根清场
agent-box kill <session-id> --children-only
agent-box kill <session-id>
```

* **`top` 快捷键**：`Tab` 切换上下焦点 · `↑/↓` 移动选中 · `k` 点杀子进程（连按两次升级 `SIGKILL`）· `c` 仅清子进程 · `K` 二次确认整组清场 · `r` 异步刷新 Git · `q` 退出。
* **可选配置文件**：`~/.config/agent-box/config.toml`（可在 `[defaults]` 下配置 `memory_max`、`memory_swap_max`、`memory_high`、`oom_policy`、`tasks_max`、`cpu_quota`、`warn_ratio`）。

---

## 文档导航 / Documentation

| 文档 / Document | 简体中文 | English |
| :--- | :--- | :--- |
| **贡献指南与工程规范** / Contributing & Engineering Standards | [docs/contributing.zh.md](./docs/contributing.zh.md) | [docs/contributing.en.md](./docs/contributing.en.md) |
| **系统架构与总体设计** / System Architecture & Design | [docs/design.zh.md](./docs/design.zh.md) | [docs/design.en.md](./docs/design.en.md) |
| **模块规格与测试索引** / Module Specs & Test Registry | [docs/specs/README.zh.md](./docs/specs/README.zh.md) | [docs/specs/README.en.md](./docs/specs/README.en.md) |
