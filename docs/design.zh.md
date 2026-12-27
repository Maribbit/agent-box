# `agent-box` 系统架构与总体设计

[简体中文](./design.zh.md) | [English](./design.en.md) · 返回入口：[README](../README.md)

---

## 1. 项目定位、生态差异与设计原则

**项目定位**：面向 **Linux / WSL2 与原生 Windows** 环境的 **CLI / TUI 前台进程树资源护栏与任务管理器**（`agent-box`，首要服务于 CLI Coding Agent，同时适用于任意前台进程树，如构建测试、本地 dev server 或终端工作区）。

核心解决两个痛点：

1. **防内存溢出与宿主机雪崩（资源护栏）**：在内存受限的 WSL2、Linux 或 Windows 开发机中，为每个会话施加内核级内存、Swap/Commit、进程数与 CPU 护栏，防止单个失控任务（如失控的测试、构建或内存泄漏）拖死整台宿主机或连带干掉编辑器后端。
2. **影响面透明化与分级清场（会话运维）**：实时看清每个会话派生了哪些子进程/孤儿进程、占用了哪些端口、所在工作区有哪些 Git 改动，支持按需点杀、仅清理子进程（保住主对话），并在**主进程退出时两端统一自动整组连带清理**。

### 1.1 与周边生态的差异化定位

| 周边工具类别 | 典型代表 | 侧重点 | `agent-box` 的差异与互补关系 |
| :--- | :--- | :--- | :--- |
| **Agent 安全沙箱** | `sandbox-runtime` (`srt`)、Claude `/sandbox`、Codex 沙箱 | 文件写隔离（`bwrap`/Seatbelt）与网络域名白名单 | **正交互补**：沙箱管“能不能动文件/联网”，不管资源上限与进程清理；`agent-box` 不重复造安全沙箱轮子，支持直接包裹运行。 |
| **多 Agent 面板** | `agtop`、`agent-manager`、`agents-dashboard` | 基于 `tmux` 或日志看对话状态、token、终端预览 | 偏应用层观测，缺少内核级硬资源护栏与防逃逸的整组清场能力。 |
| **容器 / Devcontainer** | Docker、Podman、Devcontainer | 全量文件系统与运行时隔离 | `agent-box` 零镜像、零卷挂载、直接复用宿主机工具链，启动与维护开销低一个数量级。 |

### 1.2 核心设计原则

* **内核即真相**：不依赖 Agent 内部日志或应用层封装，所有进程、内存（Linux 区分匿名工作集与页缓存，Windows 读取 `PrivateUsage` 私有提交内存）、压力指标（Linux PSI）和端口数据直接从操作系统内核（Linux `cgroups v2`/`/proc` 或 Windows Job Object/Win32 API）实时采集，不可被子进程篡改或绕过。
* **完全进程无关**：只关心“进程树与工作目录”，无论里面跑的是 Claude Code、Codex、OpenCode、Gemini CLI、构建/测试命令还是普通 Shell，只要符合前台生命周期与进程树模型即可统一纳管。
* **无状态底座 + 标准化 JSON 契约**：底层为单文件原生二进制（Rust），对外输出带版本号的稳定 JSON；内置 TUI 满足日常运维，未来可无缝对接 VS Code 插件或外部终端面板。
* **跨平台原生内核优先 + 统一语义**：通过 `src/platform/` 抽象层直接对接 Linux/WSL2（`systemd-run --user` + `cgroups v2` + `/proc`）与原生 Windows（命名 Job Object + `KILL_ON_JOB_CLOSE` + Win32 API），并为未来 macOS 降级后端预留扩展点；内置 `doctor` 命令抹平各平台环境配置门槛。
* **统一退出清场与防嵌套逃逸**：主进程运行期间孤儿进程可见且可单独清场；主进程退出时两端统一自动清理整个会话树；通过环境变量 + 内核级嵌套检测默认执行 `passthrough` 透传，杜绝递归套娃与 Linux 平级 scope 逃逸。
* **零摩擦日常接入**：通过全局配置文件提供默认护栏与自动会话命名，配合 Shell alias / PowerShell 函数做到无感接管。

---

## 2. 整体分层架构

系统按职责划分为三层，严格隔离“内核执行”、“核心引擎”与“交互展示”：

| 架构层级 | 核心组件 | 职责说明 |
| :--- | :--- | :--- |
| **1. OS 内核层**<br>*(Enforcement)* | **Linux/WSL2**: `systemd-run --user` / `cgroups v2` / `/proc` / `PSI`<br>**Windows**: Named Job Object (`Local\agent-box-<id>`) / IOCP / Win32 API | 提供硬隔离边界（内存上限、Swap/Commit、OOM 策略、进程/任务上限、CPU 配额、退出自动清场 `KILL_ON_JOB_CLOSE`）与可信的进程树、内存、压力与监听端口数据源。 |
| **2. 核心引擎层**<br>*(Core Engine)* | **Platform**（`src/platform/` 平台适配层，预留 macOS 扩展位）<br>**Config**（配置、策略与命名）<br>**Doctor**（环境自检）<br>**Launcher**（启动器、防嵌套、TTY/Console 保护与退出清场）<br>**Collector**（采集器与元数据 GC）<br>**Controller**（分级控制器） | 屏蔽 OS 差异；加载默认策略与自动命名；校验平台前置条件；封装会话边界启动、防嵌套透传/拒绝、终端状态恢复与主进程退出连带清理；低开销读取内核态并组装快照；执行点杀、仅清子进程或整组清场。 |
| **3. 交互与接口层**<br>*(Presentation)* | **CLI** (`doctor`/`run`/`status`/`kill`)<br>**内置 TUI** (`top`)<br>**JSON API** (`status --json`) | 面向用户的命令行入口、实时交互式任务管理器，以及供外部编辑器/插件消费的标准化数据契约。 |

---

## 3. 核心模块详细设计

### 3.1 环境自检模块（Doctor）

针对不同 WSL2 版本或 Linux 发行版可能存在的配置差异，提供一等公民命令 `agent-box doctor`：

* **检查清单**：
  1. `/sys/fs/cgroup` 是否挂载为纯 `cgroup2`。
  2. PID 1 是否为 `systemd`，且当前用户的 `user@$UID.service` 处于 `active` 且 `Delegate=yes`。
  3. `/sys/fs/cgroup/user.slice/user-$UID.slice/user@$UID.service/cgroup.subtree_control` 是否包含 `memory`、`pids`、`cpu`。
  4. `/proc/pressure/memory`（PSI）是否可用；当前 WSL2/系统内存与 Swap 配置情况。
  5. `systemd` 版本探测（判断是否支持 `--expand-environment=no` 等特性）。
* **可操作输出**：每一项给出明确状态（Pass / Warn / Fail）；若失败，直接打印对应的精确修复片段（如 `.wslconfig` 或 `/etc/systemd/system/user@.service.d/delegate.conf`）。

### 3.2 启动与护栏模块（Launcher & Config）

负责将任意 CLI Agent 命令装入独立的 `systemd` 用户态瞬态 scope 中运行。

#### 3.2.1 命名与默认配置（Config）

* **配置文件路径**：Linux/WSL2 读取 `$XDG_CONFIG_HOME/agent-box/config.toml` 或 `~/.config/agent-box/config.toml`；Windows 读取 `%APPDATA%\agent-box\config.toml`（回退 `%USERPROFILE%\.config\agent-box\config.toml`）。命令行显式参数优先级高于配置文件。
* 未传 `--name` 时自动生成可读会话名：`<cwd_basename>-<4位短随机/递增序号>`；Linux 映射为 `agent-box-<id>.scope`，Windows 映射为命名 Job Object `Local\agent-box-<id>`。
* **嵌套与递归防护**：启动子进程时注入 `AGENT_BOX_SESSION=<id>` 与 `AGENT_BOX_DEPTH=<n>`，同时做不可伪造的内核级检测（Linux 检查 `/proc/self/cgroup` 是否位于 `agent-box-*.scope`，Windows 通过 `IsProcessInJob` 检查是否属于已有 `agent-box` Job）。默认 `nested_policy = "passthrough"`（直接透传执行命令，不再新建外层/平级 scope，兼容 alias 并在 Linux 杜绝平级护栏逃逸）；可选 `deny`（直接拒绝并返回错误）。
* 推荐日常无感用法：
  ```bash
  alias claude='agent-box run -- claude'
  alias codex='agent-box run -- codex'
  ```

#### 3.2.2 护栏策略

| 参数 | 内核映射 | 默认策略 | 设计说明 |
| :--- | :--- | :--- | :--- |
| **硬内存上限** | `MemoryMax` | 默认开启（如 `4G`） | 绝对内存红线，保护宿主机与其他会话。 |
| **Swap 上限** | `MemorySwapMax` | 默认 `0`（可配） | WSL2 默认挂有 4GB Swap；若不限制 Swap，超限进程会先吃满 Swap 引发严重磁盘 I/O 假死。 |
| **OOM 策略** | `OOMPolicy` | 默认 `continue`，可选 `kill` | `continue` 在触顶时只杀 cgroup 内 OOM score 最高的失控子进程（如测试/构建进程），**保住 Agent 主进程与对话现场**；需要整组连坐时可通过 `--oom-policy=kill` 切换。 |
| **软内存告警 vs. `MemoryHigh`** | 监控侧阈值 / 可选 `MemoryHigh` | 默认**监控侧软告警**（如 `anon >= 75% max`）；`--high` 为可选参数 | `MemoryHigh` 搭配 `MemorySwapMax=0` 时，内核回收节流会导致进程在 `high` 与 `max` 之间僵持卡顿长达数分钟。因此默认不设内核 `MemoryHigh`，改为监控层结合 `anon` 占比与 PSI 触发黄灯告警；仅在显式需要限速缓冲时通过 `--high` 开启。 |
| **进程数上限** | `TasksMax` | 默认 `256` | 防止死循环 fork 炸弹耗尽系统 PID。 |
| **CPU 配额** | `CPUQuota` | 可选（配置文件可设，如 `200%`） | 防止单个 Agent 死循环打满全部宿主机核心导致系统整体卡顿。 |

#### 3.2.3 启动调用、TTY/Console 保护与统一退出清场

* **Linux / WSL2**：
  * 调用形态：`systemd-run --user --scope --unit=agent-box-<id>.scope --quiet [--expand-environment=no] -p ... -- <cmd...>`（systemd >= 256 显式附加 `--expand-environment=no`）。
  * **终端状态恢复**：启动前若 stdin 为 TTY，保存 `termios` 快照并通过 Rust `Drop` 守卫自动恢复。
  * **统一退出自动清场**：`child.wait()` 结束后（或守卫析构时）检查 scope 的 `cgroup.procs`；若仍存在残留孤儿进程，自动调用 `systemctl --user stop <unit>` 连根清理（正常无残留退出时零额外开销）。
* **原生 Windows**：
  * 创建命名 Job Object `Local\agent-box-<id>`，启用 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_ACTIVE_PROCESS`；可选配置 `JOBOBJECT_CPU_RATE_CONTROL_HARD_CAP`（将单核百分比按逻辑核数换算为 `1..=10000`）。
  * 以 `CREATE_SUSPENDED` 创建目标进程 → `AssignProcessToJobObject` → 恢复主线程，确保任何首帧子进程都无法逃逸。
  * 绑定 IOCP 监听 `JOB_OBJECT_MSG_JOB_MEMORY_LIMIT` / `JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT`，记录 `oom_kills` 并在 `oom_policy = "kill"` 时调用 `TerminateJobObject`。
  * 通过 `ConsoleModeGuard`（`GetConsoleMode`/`SetConsoleMode`）与 `CtrlHandlerGuard`（`SetConsoleCtrlHandler`）保护交互式终端状态；主进程退出且句柄关闭时，内核原子级终止所有残余子进程/孤儿。

#### 3.2.4 轻量元数据与防僵尸清理

* 启动时在运行态目录写入静态元数据（Linux：`/run/user/$UID/agent-box/<id>.json`；Windows：`%LOCALAPPDATA%\agent-box\run\<id>.json`）：`id`、`unit`、`cmd`、`cwd`、`root_pid`、`created_at`、`warn_ratio`，以及 Windows 指标所需的 `memory_max_bytes`、`tasks_max`、`oom_kills`（向后兼容默认值）。
* **双保险回收**：
  1. Launcher 等待子进程退出后先执行残留清理再主动删除对应元数据文件。
  2. 若 Launcher 本身被强杀导致文件残留，Collector 扫描时以内核对象（Linux scope 目录 / Windows 可打开的命名 Job Object）是否真实存在为唯一真相，自动清理（GC）失效的元数据文件。

### 3.3 监控与采集模块（Collector）

采用**按需拉取 / 低频轮询**模式，直接读取 `/sys/fs/cgroup` 与 `/proc`，不频繁派生外部命令（`ps`/`ss`/`lsof`）。

#### 3.3.1 内存细分与压力指标

读取 `/sys/fs/cgroup/user.slice/user-$UID.slice/user@$UID.service/app.slice/<unit>/`：

* **总量与上限**：`memory.current`、`memory.max`、`memory.high`、`memory.swap.current`、`memory.swap.max`。
* **工作集与缓存拆分**：解析 `memory.stat` 中的 `anon`（匿名常驻内存）与 `file`（可随时回收的文件页缓存），避免 Agent 跑 `rg`/编译导致缓存飙升时频繁误报黄灯。
* **压力与事件**：
  * 读取 `memory.pressure`（PSI）提取 `some.avg10` 与 `full.avg10`，精准识别真实的内存回收卡顿。
  * 读取 `memory.events` 提取 `high`、`max`、`oom`、`oom_kill`。
* **会话健康状态判定**：
  * `critical`：`oom_kills > 0` 或 `anon / max >= 0.90` 或 `psi.full_avg10 >= 5.0`。
  * `warning`：`anon / max >= warn_ratio`（默认 `0.75`）或 `psi.some_avg10 >= 10.0`。
  * `normal`：其余情况。

#### 3.3.2 会话进程树与孤儿识别

* 读取 `cgroup.procs` 获取当前活跃 PID 集合 $S$。
* 遍历每个 PID 读取：
  * `/proc/<pid>/stat`：以**最后一个 `)` 的位置**切分 `comm` 字段后提取 `PPID`（避免进程名包含空格或括号导致解析错位）。
  * `/proc/<pid>/status`：提取 `VmRSS`。
  * `/proc/<pid>/cmdline`：提取完整命令行（`\0` 转空格）。
* **顶层与孤儿节点判定**：
  * 脱壳孤儿进程的 `PPID` 会被 `user@$UID.service`（subreaper）收养，表现为非 `1` 的系统 PID。
  * 凡 **`ppid ∉ S`** 的进程均视为会话进程树的顶层节点；其中若 `pid != root_pid`（或原 `root_pid` 已退出而 scope 仍残留子进程），标记 `is_orphan: true`。
* 所有 `/proc/<pid>/*` 读取对瞬时退出产生的 `ENOENT` 做静默容错。

#### 3.3.3 监听端口映射

* 解析 `/proc/net/tcp` 与 `/proc/net/tcp6`（覆盖 Node / Vite / Next.js 等默认双栈监听 `::` 的服务），筛选状态为 `0A` (`LISTEN`) 的记录，提取本地地址、端口与 `socket inode`。
* 扫描会话内各 PID 的 `/proc/<pid>/fd/*` 符号链接匹配 `socket:[<inode>]`，精准建立 `port <-> pid` 归属关系。
* 针对打开大量文件描述符的进程（如 file watcher），端口扫描采用独立低频节流（如每 2~3 秒刷新一次），避免高频拖慢 TUI 渲染。

#### 3.3.4 工作区 Git 影响面

* 对所有活跃会话的 `cwd` 去重后，在后台异步执行轻量 `git status --porcelain`（带超时保护，避免超大 monorepo 阻塞主循环）。
* 字段明确命名为 `workspace_dirty_files`（工作区当前脏文件数），清晰表达其为仓库工作区全局状态而非单会话独占改动。

### 3.4 控制与清理模块（Controller）

提供三级由轻到重的处置能力：

1. **精准点杀（单个 PID）**：向指定子进程发送 `SIGTERM`，用户可再次触发升级为 `SIGKILL`。
2. **仅清场子进程 / 保主会话（`--children-only`）**：向该会话内除 `root_pid` 以外的所有子进程与孤儿进程发送 `SIGTERM`（超时或强制模式升级 `SIGKILL`），一键清理遗留测试或僵尸 dev server，**不中断当前 Agent 对话**。
3. **会话一键连根清场**：调用 `systemctl --user stop <unit>`，由内核向整个 cgroup 下发终止信号，彻底消灭包括 `nohup`、`setsid`、`double-fork` 在内的所有进程，并回收元数据文件。

### 3.5 数据契约（JSON Schema v2）

`agent-box status --json` 作为核心协议，内置 TUI 与未来所有外部扩展仅消费此结构：

```json
{
  "schema_version": 2,
  "timestamp": "2026-12-06T15:45:00+08:00",
  "sessions": [
    {
      "id": "backend-a3f1",
      "unit": "agent-box-backend-a3f1.scope",
      "cwd": "/home/admin/projects/backend",
      "cmd": "claude",
      "root_pid": 1240,
      "root_alive": true,
      "created_at": "2026-12-06T15:10:00+08:00",
      "status": "warning",
      "memory": {
        "current_bytes": 1932735283,
        "anon_bytes": 1610612736,
        "file_bytes": 322122547,
        "high_bytes": null,
        "max_bytes": 2147483648,
        "swap_current_bytes": 0,
        "swap_max_bytes": 0,
        "psi_some_avg10": 4.2,
        "psi_full_avg10": 0.0,
        "oom_kills": 0
      },
      "tasks": {
        "current": 14,
        "max": 256
      },
      "ports": [
        { "port": 3000, "proto": "tcp6", "addr": "::", "pid": 1305 },
        { "port": 5173, "proto": "tcp", "addr": "127.0.0.1", "pid": 1420 }
      ],
      "workspace_dirty_files": 4,
      "processes": [
        { "pid": 1240, "ppid": 195, "cmd": "claude", "rss_bytes": 209715200, "is_orphan": false },
        { "pid": 1305, "ppid": 1240, "cmd": "node vite", "rss_bytes": 1400897536, "is_orphan": false },
        { "pid": 1420, "ppid": 195, "cmd": "node dev-worker", "rss_bytes": 62914560, "is_orphan": true }
      ]
    }
  ]
}
```

### 3.6 交互形态（CLI + 配置文件 + 内置 TUI）

#### 3.6.1 配置文件示例（`~/.config/agent-box/config.toml`）

```toml
[defaults]
memory_max = "4G"
memory_swap_max = "0"
# memory_high = "3G"       # 默认留空，避免无 swap 时内核节流卡顿
oom_policy = "continue"    # "continue" | "kill"
tasks_max = 256
# cpu_quota = "200%"       # 可选
warn_ratio = 0.75          # anon / memory_max 预警比例
```

#### 3.6.2 CLI 子命令

* `agent-box doctor`：检查 cgroup v2、systemd 委托、PSI 与 Swap 环境，给出修复指引。
* `agent-box run [OPTIONS] -- <cmd...>`：带护栏启动会话（支持 `--name`、`--mem`、`--swap`、`--high`、`--tasks`、`--cpu`、`--oom-policy`）。
* `agent-box status [--json]`：输出所有活跃会话快照（表格或标准 JSON）。
* `agent-box kill <name> [--children-only] [--force]`：清场整个会话，或仅清理子进程/孤儿进程。
* `agent-box top`：内置交互式 TUI 任务管理器。
* `agent-box update [--version <ver>] [--force]`：零依赖升级独立二进制（Cargo 安装渠道输出对应升级命令指引）。

#### 3.6.3 内置 TUI（`agent-box top`）

* **上半区（会话总览）**：会话名、内存双色进度条（高亮 `anon` 工作集、暗色 `file` 缓存）、PSI/状态灯、进程数（标出孤儿数）、监听端口、`Workspace Dirty` 文件数。
* **下半区（选中会话进程树）**：树形展示 PID、状态标记（`[root]` / `[orphan]`）、单进程 RSS、绑定端口、完整命令。
* **快捷键**：`k` 终止选中子进程、`c` 仅清理选中会话子进程与孤儿进程、`K` 一键清场整个会话、`r` 手动刷新 Git 状态、`q` 退出。

---

## 4. 技术选型与演进路线

### 4.1 技术选型（Rust）

* **CLI 解析**：`clap`
* **配置与序列化**：`serde` + `serde_json` + `toml`
* **TUI 渲染**：`ratatui` + `crossterm`
* **系统交互**：直接用 `std::fs` 读取 `/sys/fs/cgroup` 与 `/proc`；轻量引入 `nix`（或 `libc`）仅用于 `termios` 快照恢复与信号发送；仅在创建/停止 scope 时调用 `systemd-run` / `systemctl`。

### 4.2 分阶段落地路线

1. **Phase 1：可用 MVP（CLI 闭环）**
   * 实现 `doctor` 环境自检与诊断提示。
   * 实现 `config.toml` 加载与 `run`（护栏生效、`--expand-environment=no` 兼容、`termios` 退出恢复、自动命名与元数据写入/清理）。
   * 实现 `status` 与 `status --json`（内存 `anon`/`file`/PSI + subreaper 兼容进程树 + 过期元数据自动 GC）。
   * 实现 `kill`（整组清场 + `--children-only` 仅清子进程）。
2. **Phase 2：内置 TUI 与完整观测**
   * 补齐 `/proc/net/tcp` + `/proc/net/tcp6` 端口映射与限频采样。
   * 补齐按 CWD 去重的异步 `git status` 采集。
   * 实现 `agent-box top` 交互界面（双色内存条、孤儿徽章、`k`/`c`/`K` 操作与状态告警）。
3. **Phase 3：生态协作与按需扩展**
   * **正交沙箱协作**：无缝组合外部安全沙箱（如 `agent-box run -- srt -- claude`），不重复造 `bwrap` 轮子。
   * **多工作树感知**：支持识别 `git worktree` 并在总览中展示分支名。
   * **宿主集成**：基于稳定的 `schema_version: 2` JSON 契约，按需接入编辑器侧边栏或外部终端面板。

### 4.3 构建与发布策略

依赖栈全程保持纯 Rust 与平台最小系统 API（Linux `libc`、Windows `windows-sys`，无重型 C 动态库依赖），面向 Linux / WSL2 与原生 Windows 用户以**零依赖静态/独立单二进制**为核心交付形态：

1. **主分发渠道（GitHub Releases 单二进制包）**：
   * 目标产物：`x86_64-unknown-linux-musl`、`aarch64-unknown-linux-musl`（`.tar.gz` + `install.sh` / `uninstall.sh`）以及 `x86_64-pc-windows-msvc`（`.zip` + `install.ps1` / `uninstall.ps1`），附带 `SHA256SUMS`。
2. **Rust 生态渠道（`crates.io` + `cargo-binstall`）**：
   * 支持 `cargo install agent-box` 源码安装，并配置 `[package.metadata.binstall]` 元数据，支持 `cargo binstall agent-box` 直接拉取预编译包。
3. **自动化 CI / Release（GitHub Actions）**：
   * PR / Push 门禁：并行在 `ubuntu-latest` 与 `windows-latest` 执行 `cargo fmt -- --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`；Linux 作业额外执行 `./scripts/verify-docs.sh`（双语 Spec 与测试编号 1-to-1 校验）。
   * Tag 发布：推送语义化版本标签（如 `v0.1.0`）自动交叉编译 Linux 双架构 musl 包与 Windows MSVC 包并发布 GitHub Release。
4. **后续扩展与明确非目标**：
   * 后期按需补充 macOS 降级后端、Homebrew Tap、`.deb` / `winget` 或 AUR 包；
   * **不作为发布目标**：Docker 镜像（与免容器轻量管控宿主机进程的定位冲突）。

---

## 附录 A：WSL2 + Debian 13 实测验证基线

以下能力已于基线环境（Windows + WSL `3.0.5.0` + Kernel `6.18.58.1-microsoft-standard-WSL2` + `Debian 13 trixie` / `systemd 257`）验证通过：

* **开箱纯 cgroup v2**：默认挂载 `cgroup2 (nsdelegate)`，`user@1000.service` 默认 `Delegate=yes`，已委托 `cpu`、`memory`、`pids` 控制器。
* **护栏精确生效**：`MemoryMax`、`MemorySwapMax=0`、`TasksMax`、`CPUQuota` 均精确写入 cgroup 控制文件；`memory.pressure` (PSI) 原生可用。
* **OOM 与隔离验证**：`MemoryMax` + `MemorySwapMax=0` + `OOMPolicy=continue` 下，子进程超限被 OOM 杀死（`exit 137`，`oom_kill=1`），父进程完好存活；同时实测确认 `MemoryHigh` + `MemorySwapMax=0` 会引发分钟级内核节流卡顿，已据此将默认预警移至监控侧。
* **孤儿清场验证**：`setsid nohup` 脱壳进程被 `user@1000.service` 收养（`PPID != 1`），仍锁在 scope 内，经 `systemctl --user stop` 后 100% 清除且无残留。
* **交互式 PTY 验证**：`systemd-run --user --scope --quiet` 在 PTY 中正常透传 `stdin`/`stdout` TTY 属性。
