# 采集器与状态判定规格说明（`COL`）

[简体中文](./collector.zh.md) | [English](./collector.en.md) · 返回：[Spec 索引](./README.zh.md) | [README](../../README.md)

---

## 1. 范围与职责

`COL` 模块负责无外部进程探测子命令地读取内核运行态（Linux `cgroups v2` + `/proc` + `/proc/net/tcp{,6}`，或 Windows Named Job Object + Win32 API），组装全量会话快照（含内存细分、PSI 压力、进程树与孤儿判定、端口归属、健康状态评级），并通过按 CWD 去重的异步/限时 `git status --porcelain` 补充工作区改动数，同时执行失效元数据自动回收（GC）。

## 2. 核心规则与行为定义

### 2.1 活跃会话发现与元数据 GC

1. 扫描用户 slice 下的 `agent-box-*.scope` 目录（默认路径 `/sys/fs/cgroup/user.slice/user-$UID.slice/user@$UID.service/app.slice/`）。
2. 遍历 runtime 目录中所有 `*.json` 元数据文件：
   * 若对应的 `<unit>` 目录在 cgroupfs 中不存在，且元数据记录的 `root_pid` 在 `/proc/<root_pid>` 中已不存在，视为已终止的残留僵尸文件并自动删除（GC）。
   * 若 `<unit>` 尚未出现在 cgroupfs 中但 `/proc/<root_pid>` 仍存活（例如 `systemd-run` 正在注册瞬态 scope 的启动窗口期），保留该元数据文件不误删。
3. 若某活跃 `agent-box-<id>.scope` 存在但缺少对应元数据文件（如竞态或手动启动的兼容 scope），仍须降级采集其 cgroup 与进程数据（`id` 从 unit 名提取，`root_pid = None`，`warn_ratio = 0.75`）。

### 2.2 内存细分、PSI 与健康评级

1. 从 scope cgroup 目录读取：
   * `memory.current`、`memory.max`（`"max"` 映射为 `null`）、`memory.high`（`"max"` 或缺失映射为 `null`）、`memory.swap.current`、`memory.swap.max`（`"max"` 映射为 `null`）。
   * `memory.stat`：提取 `anon` 与 `file` 字节数。
   * `memory.pressure`：解析 `some avg10=<v>` 与 `full avg10=<v>`。
   * `memory.events`：提取 `oom_kill` 累计次数。
   * `pids.current` 与 `pids.max`（`"max"` 映射为 `null`）。
2. 会话健康状态 `status` 严格按以下优先级判定：
   * `critical`：`oom_kills > 0`，或（`max_bytes` 存在且 `max_bytes > 0` 且 `anon_bytes / max_bytes >= 0.90`），或 `psi_full_avg10 >= 5.0`。
   * `warning`：（`max_bytes` 存在且 `max_bytes > 0` 且 `anon_bytes / max_bytes >= warn_ratio`），或 `psi_some_avg10 >= 10.0`。
   * `normal`：其余情况。

### 2.3 进程树解析与孤儿识别

1. 读取 `cgroup.procs` 获得当前活跃 PID 集合 $S$。
2. 对每个 `pid ∈ S`：
   * 读取 `/proc/<pid>/stat`：定位**最后一个 `)`** 之后的内容，按空白切分后第 2 个字段（状态字段之后）提取 `ppid`（兼容含空格或括号的进程名，如 `(node (vite))`）。
   * 读取 `/proc/<pid>/status`：解析 `VmRSS`（kB 换算为字节）。
   * 读取 `/proc/<pid>/cmdline`：将 `\0` 替换为空格并裁剪尾部空白；若为空，回退使用 `stat` 中的 `comm` 名称。
3. 存活与孤儿标记规则：
   * `root_alive`：当 `root_pid` 存在且 `root_pid ∈ S` 时为 `true`，否则为 `false`。
   * `is_orphan`：当 `!S.contains(&ppid)` 且 `Some(pid) != root_pid` 时为 `true`（准确捕获被 `user@$UID.service` subreaper 收养且 `PPID != 1` 的脱壳孤儿进程）。

### 2.4 监听端口映射

1. 读取 `<proc_root>/net/tcp` 与 `<proc_root>/net/tcp6`，筛选状态字段为 `0A`（`TCP_LISTEN`）的条目，解析本地 IP、端口与 `inode`（IPv4/IPv6 十六进制按 Linux 内核本机字节序解码，端口按大端十六进制解码）。
2. 遍历活跃 PID 的 `<proc_root>/<pid>/fd/*` 符号链接目标，匹配 `socket:[<inode>]` 后绑定 `(port, proto, addr, pid)`，按 `(port, proto, pid)` 升序排序并去重。
3. 支持通过采集选项按需跳过或独立低频节流（供 TUI 降低高频轮询 FD 开销）。

### 2.5 工作区 Git 影响面（按 CWD 去重 + 限时保护）

1. 对活跃会话的非空 `cwd` 去重后，针对每个唯一目录执行 `git -C <cwd> status --porcelain`（带超时保护，默认 2 秒）。
2. 若目标目录处于 Git 仓库中，返回非空输出行数作为 `Some(count)`；若非 Git 仓库、目录不存在或执行超时，降级返回 `None`，不阻断其余采集。
3. 在 TUI 等高频刷新场景下，支持外部传入异步缓存的 `cwd -> Option<u64>` 映射表，避免主渲染循环阻塞。

### 2.6 原生 Windows 采集规则

1. **会话发现与元数据 GC**：扫描 runtime 目录 `*.json`，尝试 `OpenJobObjectW(JOB_OBJECT_QUERY, ...)` 打开 `Local\agent-box-<id>`；若无法打开且记录的 `root_pid` 已不再存活，则自动删除过期 JSON。
2. **进程列表与指标**：
   * 通过 `JobObjectBasicProcessIdList` 获取活跃 PID 集合（遇到 `ERROR_MORE_DATA` 自动扩容重试），结合 `JobObjectExtendedLimitInformation` 读取 `JobMemoryLimit` 与 `ActiveProcessLimit`。
   * 通过单次 `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)` 映射 `pid -> (ppid, exe_name)`，孤儿判定复用 `!S.contains(&ppid) && Some(pid) != root_pid`。
   * 逐 PID 读取 `K32GetProcessMemoryInfo`（`PROCESS_MEMORY_COUNTERS_EX`）：累加 `PrivateUsage` 作为会话 `anon_bytes`（`file_bytes = 0`），`WorkingSetSize` 作为单进程 `rss_bytes`；通过 `NtQueryInformationProcess(ProcessCommandLineInformation)` 读取命令行（失败回退 `exe_name`）。
3. **监听端口映射**：调用 `GetExtendedTcpTable`（`AF_INET` / `AF_INET6`，`TCP_TABLE_OWNER_PID_LISTENER`），通过纯解析函数过滤活跃 PID 并按 `(port, proto, addr, pid)` 排序去重。

## 3. 边界条件与错误处理

* 遍历 `/proc/<pid>/*` 时若遇到进程瞬时退出造成的 `NotFound` (`ENOENT`) 或 `ESRCH`，静默跳过该 PID，不得导致整次快照采集失败。
* 单个损坏的元数据 JSON 文件不得阻断其余正常会话的采集（忽略或仅记录该异常条目）。
* 会话列表按 `created_at` 升序（无元数据按 `id` 字典序）稳定排序；同一会话内进程按 `pid` 升序排列。

## 4. 测试用例注册表（`T-COL-*`）

| 测试编号 | 测试场景 | 前置条件 / 输入 | 预期结果 / 断言 | 对应测试函数前缀 |
| :--- | :--- | :--- | :--- | :--- |
| `T-COL-001` | 内存细分（`anon`/`file`）、PSI 与 `warning` 评级 | 合成 cgroup 文件：`max=1000`、`anon=760`、`file=240`、`some avg10=0.5`、`oom_kill=0` | `anon_bytes=760`、`file_bytes=240`、`status=Warning`（由 `anon/max=0.76 >= 0.75` 触发，不被 `file` 缓存误拉高） | `t_col_001_` |
| `T-COL-002` | Page Cache 飙升不误报与 `critical` 判定 | Case A：`max=1000, anon=300, file=650, oom_kill=0`；Case B：`oom_kill=1` 或 `full avg10=6.0` | Case A 保持 `Normal`；Case B 判定为 `Critical` | `t_col_002_` |
| `T-COL-003` | subreaper 孤儿进程识别与含括号进程名解析 | `cgroup.procs={100,101,102}`，`root_pid=100`，`102` 的 `ppid=195`（不在集合中）且 `comm="node (vite)"` | `102` 解析出正确 `ppid=195` 且 `is_orphan=true`；`100` 与 `101` 的 `is_orphan=false` | `t_col_003_` |
| `T-COL-004` | 过期元数据自动 GC 与无元数据 scope 降级 | runtime 含死 scope 的 `dead.json`；cgroup 含无 JSON 的 `agent-box-orphan-only.scope` | `dead.json` 被自动删除；无 JSON 的活跃 scope 仍出现在快照中且 `root_pid=None` | `t_col_004_` |
| `T-COL-005` | `/proc/<pid>` 瞬时消失（`ENOENT`）容错 | `cgroup.procs` 包含一个无对应 `/proc/<pid>` 目录的刚退出 PID | 采集不报错返回 `Ok`，自动跳过已消失 PID 并完整返回其余进程 | `t_col_005_` |
| `T-COL-006` | `systemd-run` 启动竞态期保护元数据不被 GC 误删 | runtime 含 `starting.json`（`root_pid=400`），其 scope 尚未建立但 `/proc/400` 存活 | `starting.json` 不被 GC 删除 | `t_col_006_` |
| `T-COL-007` | `/proc/net/tcp{,6}` 监听端口解析与 PID FD 绑定 | 合成 `tcp`/`tcp6`（含 `0A` LISTEN 与 `01` ESTABLISHED）及进程 `fd` 指向 `socket:[inode]` | 精准解析 IPv4 (`127.0.0.1`) 与 IPv6 (`::`/`::1`) 监听端口并绑定到对应 PID，忽略非 LISTEN 条目 | `t_col_007_` |
| `T-COL-008` | 按 CWD 去重的 Git 脏文件统计与非仓库降级 | 临时干净仓库、含修改/未跟踪文件的脏仓库、及普通非 Git 目录 | 干净仓库返回 `Some(0)`、脏仓库返回精确改动数、非 Git 目录返回 `None` 且共享 CWD 去重复用 | `t_col_008_` |
| `T-COL-009` | Windows TCP/TCPv6 监听表解析与 PID 过滤 | 合成 IPv4/IPv6 原始监听行（含匹配与非目标 PID 及重复项） | 仅保留目标 PID 的监听端口并按 `(port, proto, addr, pid)` 排序去重 | `t_col_009_` |
| `T-COL-010` | Windows 实测 Job Object 会话采集与过期元数据 GC | 在 Windows 上创建真实命名 Job Object 写入元数据并放置一条已死会话 JSON | 采集返回活跃会话及内存/进程详情，过期 JSON 被自动 GC 删除 | `t_col_010_` |
