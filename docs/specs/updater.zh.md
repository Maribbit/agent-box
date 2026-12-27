# 更新与版本管理规格说明（`UPD`）

[简体中文](./updater.zh.md) | [English](./updater.en.md) · 返回：[Spec 索引](./README.zh.md) | [README](../../README.md)

---

## 1. 范围与职责

`UPD` 模块实现**零额外网络/TLS 依赖**的 `agent-box update [--version <ver>] [--force]` 子命令，负责识别安装来源（`Cargo` vs `Standalone`）、规范化目标版本标签、跳过已最新版本的无意义下载、委派调用系统安装脚本（`install.sh` / `install.ps1`），并处理 Windows 下运行中 `.exe` 自覆盖所需的 `.old` 暂存、失败回滚与下次启动自动清理。

本模块**不负责**卸载（由独立的 `scripts/uninstall.sh` 与 `scripts/uninstall.ps1` 提供，避免杀软对自删除二进制的误报），也**不内置** HTTP/TLS 或解压库依赖。

## 2. 核心规则与行为定义

### 2.1 安装来源识别

给定当前可执行文件路径 `exe_path`：
1. 若父目录名为 `bin` 且祖父目录名为 `.cargo`（忽略大小写），或父目录与环境变量 `CARGO_HOME` 下的 `bin` 目录一致，判定为 `InstallSource::Cargo`。
2. 其余情况判定为 `InstallSource::Standalone`。
3. 当来源为 `Cargo` 时，`agent-box update` 不修改任何文件，仅输出提示建议使用 `cargo binstall agent-box` 或 `cargo install agent-box --force`。

### 2.2 版本标签规范化与已最新判定

1. 空字符串或 `"latest"`（忽略大小写）规范化为 `"latest"`；其余版本去掉首尾空白后确保带前缀 `"v"`（如 `"0.2.0"` → `"v0.2.0"`）。
2. 目标为 `"latest"` 时始终交由安装脚本向 GitHub Releases 查询最新标签；目标为显式版本时，去掉可选 `"v"` 前缀后与当前编译版本比较，相等且未传 `--force` 时直接返回 `AlreadyUpToDate`。

### 2.3 安装脚本委派计划

始终从 `https://github.com/<repo>/releases/latest/download/install.{sh,ps1}` 拉取安装脚本并注入环境变量：
* `AGENT_BOX_REPO`
* `AGENT_BOX_VERSION`（规范化后的目标标签）
* `AGENT_BOX_INSTALL_DIR`（当前二进制所在目录）
* `AGENT_BOX_CURRENT_VERSION`（当前运行版本）
* `AGENT_BOX_FORCE=1`（仅在 `--force` 时传入）

平台命令：
* **Windows**：`powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "irm '<url>' | iex"`。
* **Linux / Unix**：`sh -c` 优先使用 `curl -fsSL '<url>' | sh`，回退 `wget -qO- '<url>' | sh`。

### 2.4 Windows 运行中 `.exe` 暂存、回滚与清理

1. Windows 允许重命名（而非直接覆盖/删除）正在运行的 `.exe`：更新前由 `WindowsExeStagingGuard::stage` 移除旧备份并将 `agent-box.exe` 重命名为 `agent-box.exe.old`。
2. 子脚本退出后调用 `finish(succeeded)`：
   * 仅当 `succeeded == true` 且新 `agent-box.exe` 确实存在时视为提交成功（保留 `.old` 供下次启动静默删除）。
   * 若脚本失败、中途异常或守卫意外 `Drop`，自动将 `agent-box.exe.old` 回滚还原为 `agent-box.exe`。
3. 每次启动 `agent-box` 时静默尝试删除同目录下的 `.old` 遗留文件（忽略不存在与权限错误）。

## 3. 边界条件与错误处理

* 目标目录位于 `.cargo/bin` 下时安全返回指引，不越权覆盖包管理器托管二进制。
* 网络失败、脚本执行返回非零退出码或未生成新二进制时，返回清晰错误并确保 Windows 原 `.exe` 已回滚恢复。

## 4. 测试用例注册表（`T-UPD-*`）

| 测试编号 | 测试场景 | 前置条件 / 输入 | 预期结果 / 断言 | 对应测试函数前缀 |
| :--- | :--- | :--- | :--- | :--- |
| `T-UPD-001` | 安装来源识别（`Cargo` vs `Standalone`） | 测试 Linux `~/.cargo/bin/agent-box`、Windows `C:\Users\dev\.cargo\bin\agent-box.exe` 及独立目录路径 | `.cargo/bin` 路径识别为 `Cargo`，独立路径识别为 `Standalone` | `t_upd_001_` |
| `T-UPD-002` | 更新命令计划组装（Linux 与 Windows） | 分别生成 `is_windows=false` 与 `is_windows=true`、`force=true` 的更新计划 | 准确包含 `powershell.exe` 或 `sh`/`curl`/`wget`、脚本 URL 及全部 `AGENT_BOX_*` 环境变量 | `t_upd_002_` |
| `T-UPD-003` | Windows `.exe.old` 暂存、失败回滚、成功提交与旧备份清理 | 临时目录创建模拟二进制，分别测试失败回滚、未产出新文件回滚、成功提交与 `cleanup_stale_old_binary` | 失败与未产出时原文件完整恢复；成功提交保留新文件且下次清理可移除 `.old` | `t_upd_003_` |
| `T-UPD-004` | 版本标签规范化与已最新对比 | 测试 `""`、`"LATEST"`、`"0.2.0"`、`"v0.2.0"` 及与当前版本相等/不等对比 | 规范化输出 `"latest"` / `"v0.2.0"`；仅显式同版本返回 `true` | `t_upd_004_` |
