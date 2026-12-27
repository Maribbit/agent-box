# 贡献指南与工程规范

[简体中文](./contributing.zh.md) | [English](./contributing.en.md) · 返回入口：[README](../README.md)

---

本项目实行**文档驱动、双语 Spec 优先（Bilingual Spec-First）、规格与测试代码一一对应**的工程标准。任何功能新增、行为变更、接口调整或缺陷修复，均须遵循本指南定义的流程。

---

## 一、文档架构

仓库以根目录 [README.md](../README.md) 作为**唯一入口**，其余所有文档统一收纳于 `docs/` 目录下，不向根目录散落额外说明文件：

```text
agent-box/
├── README.md                    # 唯一入口：文档总导航与随工程同步演进的用户入口
├── CHANGELOG.md                 # 版本发布说明（Keep a Changelog 格式，Release 流水线强校验并自动提取）
└── docs/
    ├── contributing.zh.md       # 贡献指南与工程规范（中文）
    ├── contributing.en.md       # 贡献指南与工程规范（英文）
    ├── design.zh.md             # 系统架构与总体设计（中文，仅保留最新版）
    ├── design.en.md             # 系统架构与总体设计（英文，仅保留最新版）
    └── specs/
        ├── README.zh.md         # Spec 注册表、模块代号与编写模板（中文）
        ├── README.en.md         # Spec 注册表、模块代号与编写模板（英文）
        └── <module>.{zh,en}.md  # 各功能模块的双语规格说明与测试用例定义（随开发同步建立）
```

### 各层文档职责边界

| 文档类型 | 路径 | 核心职责 | 维护规则 |
| :--- | :--- | :--- | :--- |
| **唯一入口** | `README.md` | 仓库总导航、已落地能力的使用入口 | 仅记录**当前已实现**的能力，严禁提前堆砌未落地的功能宣传 |
| **变更日志** | `CHANGELOG.md` | 记录各版本变更与破坏性更新（Keep a Changelog） | 遵循开源社区惯例置于根目录；发版前必须补齐对应 `## [X.Y.Z]` 章节 |
| **总体设计** | `docs/design.{zh,en}.md` | 顶层架构、分层边界、关键技术选型与全局设计权衡 | **只保留最新版本**，不保留历史初稿或版本对比副本（历史演进交由 Git 追溯） |
| **模块规格（Spec）** | `docs/specs/<module>.{zh,en}.md` | 模块的权威行为定义、输入输出契约、边界条件及**唯一测试编号** | 先于或同步于代码修改；双语文件章节结构与测试编号必须 100% 对齐 |
| **贡献指南** | `docs/contributing.{zh,en}.md` | 文档架构、双语规范、Spec-Test 映射规则与提交流程 | 工程规范调整时同步更新双语版本 |

---

## 二、双语一致性标准（Bilingual Parity）

1. **成对维护**：`docs/` 下的所有核心文档与模块 Spec 均采用 `<name>.zh.md`（简体中文）与 `<name>.en.md`（英文）成对存放，文件顶部须包含双语切换链接与返回 `README.md` 的入口链接。
2. **结构与编号强一致**：成对的中英文文档必须保持：
   * 完全相同的章节层级与编号（例如 `## 1.` / `### 2.1`）；
   * 完全相同的测试编号集合与出现顺序（例如 `T-DOC-001`）；
   * 完全等价的前置条件、输入约束与预期断言语义。
3. **禁止单语偏航**：不允许只改中文不改英文，或只改英文不改中文。任何涉及文档变更的提交必须同时包含对应的 `.zh.md` 与 `.en.md` 更新。

---

## 三、Spec 与测试代码一一对应规范

每个模块 Spec 同时承担**文字规格说明**与**测试用例注册表**两项职责，彻底消除“文档说一套、测试测另一套”的脱节问题。

### 1. 测试编号格式

统一采用三段式固定编号：

```text
T-<MOD>-<NNN>
```

* `<MOD>`：2~4 位大写模块代号（在 [docs/specs/README.zh.md](./specs/README.zh.md) 中统一注册，如 `CFG`、`DOC`、`RUN`、`COL`、`CTL`、`CLI`、`TUI`）。
* `<NNN>`：三位递增数字（从 `001` 开始，如 `T-COL-001`、`T-COL-002`）。
* **编号不可复用原则**：编号一旦合入主干即永久绑定该语义。若某功能后续被移除，在 Spec 中将该编号标记为 `Deprecated`（保留一行墓碑说明），新用例继续顺延分配新编号，绝不复用旧号。

### 2. 测试代码命名与注释映射

在 Rust 单元测试（`src/**`）或集成测试（`tests/**`）中，每个活跃的 Spec 测试编号必须与**唯一一个测试函数**建立双向显式绑定：

1. **函数命名规则**：以小写编号 `t_<mod>_<nnn>_` 作为函数名前缀，后接描述性 `snake_case` 名称。
2. **文档注释标注**：在 `#[test]` 上方标注 `/// Spec: T-<MOD>-<NNN>`。

示例：

```rust
/// Spec: T-COL-003
#[test]
fn t_col_003_marks_reparented_process_as_orphan() {
    // Arrange -> Act -> Assert，严格验证 T-COL-003 定义的前置条件与预期结果
}
```

这样设计的工程收益：
* **按编号精准运行单条用例**：`cargo test t_col_003`
* **按模块运行整份 Spec 用例**：`cargo test t_col_`
* **双向零死角核查**：
  * 正向检查：`docs/specs/*.zh.md` 与 `*.en.md` 中列出的每一个活跃 `T-<MOD>-<NNN>`，代码库中必须存在对应的 `fn t_<mod>_<nnn>_*`；
  * 反向检查：代码库中任何以 `fn t_<mod>_<nnn>_*` 命名的规范测试，必须在对应模块的双语 Spec 中有明确定义（辅助性纯内部小测试不占用 `t_<mod>_<nnn>_` 前缀，但所有对外承诺的行为与边界条件均须纳入 Spec 编号）。

---

## 四、开发与测试环境标准

本项目以 **原生 Linux（`x86_64` / `aarch64`）、Windows + WSL2 与原生 Windows（MSVC）** 同等作为一等开发环境。

### 1. 环境与测试运行矩阵

| 环境类型 | 单元测试 (`cargo test`) | 真机 E2E (`systemd-run` / Job Object) | 说明 |
| :--- | :---: | :---: | :--- |
| **原生 Linux**（Debian / Ubuntu / Fedora / Arch 等） | 支持 | 支持 | 需 `systemd` + 统一 `cgroup2` + 用户委托（`agent-box doctor` 无 `Fail`） |
| **Windows + WSL2**（任意现代 Linux 发行版） | 支持 | 支持 | 需开启 `systemd=true` 且挂载 `cgroup2` |
| **原生 Windows**（PowerShell / Windows Terminal） | 支持 | 支持 | 基于 Win32 Named Job Object (`windows-sys`)，`agent-box doctor` 无 `Fail` |
| **无 systemd 容器 / GitHub Actions `ubuntu-latest` & `windows-latest`** | 支持 | 按平台支持 | 全部 `T-<MOD>-*` 单元测试通过 `tempfile` 与依赖注入隔离，Windows 额外覆盖真机 Job Object 测试 |

### 2. 基础工具链与 WSL2 协作约定

1. **必需工具链**：对应平台的 Rust `stable`（含 `rustfmt`、`clippy`）、C 链接器（Linux `build-essential` / Windows MSVC Build Tools）与 `git`。
2. **WSL2 跨文件系统编译加速**：若仓库源码放在 Windows 分区（`/mnt/c/...`），建议在 WSL 内 `~/.cargo/config.toml` 将 `build.target-dir` 指向 Linux 原生 `ext4` 目录（例如 `/home/<user>/.cache/cargo-target`），避免 9P 桥接拖慢增量编译。
3. **跨平台行尾约定**：仓库通过 [.gitattributes](../.gitattributes) 强制所有源码与文档使用 `LF` 行尾。

---

## 五、标准开发与提交流程（Doc-First Workflow）

所有开发工作严格遵循 **“先定文档 → 再写代码与测试 → 同步提交”** 的闭环：

1. **Step 1 — 更新文档（起点）**
   * 若涉及全局架构或跨模块契约变化，先更新 `docs/design.{zh,en}.md`。
   * 新建或修改对应模块的 `docs/specs/<module>.{zh,en}.md`：写清文字规则、边界条件，并分配或更新 `T-<MOD>-<NNN>` 测试条目。
2. **Step 2 — 实现代码与一一对应的测试**
   * 编写业务实现代码。
   * 编写或更新与 `T-<MOD>-<NNN>` 一一对应的测试函数 `fn t_<mod>_<nnn>_*`。
   * 若本次变更交付了用户可见的新命令、新参数或使用方式，同步更新根目录 `README.md`。
3. **Step 3 — 本地验证**
   * 在原生 Linux 或 WSL2 环境下全部通过：
     * `cargo fmt -- --check`
     * `cargo clippy --all-targets -- -D warnings`
     * `cargo test`
     * `./scripts/verify-docs.sh`（自动校验双语章节数、相对链接与 `T-<MOD>-<NNN>` ↔ Rust 测试函数 1-to-1 映射）
4. **Step 4 — 文档与代码原子提交**
   * **禁止“先提交裸代码、以后再补文档”或“只改代码不改对应 Spec”**。
   * 同一个逻辑变更的 `Spec 文档（中/英） + 实现代码 + 对应测试（+ 必要的 README 更新）` 应当在同一次提交（或同一个原子 PR）中一并合入，保证仓库在任意一个 Git commit 上都处于“文档、代码、测试三者自洽”的状态。

---

## 六、版本发布流程（Release Workflow）

仓库通过 [.github/workflows/release.yml](../.github/workflows/release.yml) 自动化完成静态二进制构建与发布：

1. 更新 `Cargo.toml` 中的 `version = "X.Y.Z"`（并确保 `Cargo.lock` 同步更新）。
2. 在根目录 [CHANGELOG.md](../CHANGELOG.md) 中将 `[Unreleased]` 下的变更归档至 `## [X.Y.Z] - YYYY-MM-DD`，并更新底部对比链接后提交到 `main`。
3. 创建并推送对应语义化版本标签：
   ```bash
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```
4. 流水线会自动校验标签与 `Cargo.toml` 版本一致、**强制校验 `CHANGELOG.md` 中存在非空的 `## [X.Y.Z]` 章节**、运行全部测试与 `./scripts/verify-docs.sh`、构建 Linux 双架构静态 `musl` 包与 Windows `MSVC` 包、生成 `SHA256SUMS`，并自动将该版本日志与安装指引写入 GitHub Release 说明（附带 `install.{sh,ps1}` 与 `uninstall.{sh,ps1}`）；若配置了 `CARGO_REGISTRY_TOKEN` Secret，将自动同步发布至 `crates.io`。
5. 也可在 GitHub Actions 页面手动触发 `workflow_dispatch` 进行不发布 Tag 的预构建验证。
