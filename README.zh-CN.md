<div align="center">

<img alt="AGY Hyper — 装前（151K 开局盲读与缓存变冷）vs 装后（实时缓存仪表盘、行级 WAL Diff 与一键撤回）" src="./assets/hero-bobbycat.png" width="100%">

<br/><br/>

# AGY Hyper

**Google Antigravity（桌面版 & CLI）的本地烧额度体检仪、跨端实时任务雷达（含 macOS 原生顶栏）、行级 WAL Diff 撤回与 Rust 加速侧边栏**

[![CI](https://img.shields.io/github/actions/workflow/status/BobbyCats/agy-hyper/ci.yml?branch=main&style=flat-square&label=CI&logo=githubactions&logoColor=white)](https://github.com/BobbyCats/agy-hyper/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/BobbyCats/agy-hyper?style=flat-square&color=E25B2A&labelColor=1E2022)](https://github.com/BobbyCats/agy-hyper/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-0EA5E9.svg?style=flat-square)](./LICENSE)
[![桌面版 + CLI](https://img.shields.io/badge/支持端-桌面版_%2B_CLI_(agy)-16A34A.svg?style=flat-square)](#antigravity-cliagy完整支持)
[![Rust](https://img.shields.io/badge/单文件引擎-Rust_~4.5MB_压缩包-111827.svg?style=flat-square&logo=rust&logoColor=white)](#安全与透明说明)
[![Follow on X](https://img.shields.io/badge/X-@BobbyCat2025-000000.svg?style=flat-square&logo=x&logoColor=white)](https://x.com/BobbyCat2025)

[English](./README.md) · **简体中文** · [一行安装](#一行安装装完即用) · [实时雷达与自动命名](#跨端实时任务雷达macos-顶栏与智能会话命名v060) · [CLI 支持](#antigravity-cliagy完整支持) · [实测报告](./docs/ANALYSIS_REPORT.md) · [安全透明](#安全与透明说明) · [实测基准](#可复现实测数据) · [卸载说明](#卸载与保留说明)

</div>

---

**10 秒看清你的 Antigravity 额度到底烧在了哪里——而且不用牺牲原生行内 Diff 对比卡片。**

复盘本机 **80 个真实会话（4,184 轮）** 后揪出两个最大元凶：一半编码任务在**改第一行代码前就已经靠盲读把上下文干到 `151k+`**；而且不同模型族的 Prompt 缓存保鲜拐点根本不一样（Carbon **`~90s`**、Opus **`~120s`**、Neon/Argon **`~180s`**）。**AGY Hyper** 提供 10 秒离线烧额度体检卡（`agy-hyper audit --png audit.png` 纯 Rust 直出 2x 高清 PNG / `--svg`）、实时侧边栏/终端缓存保鲜表、BLAKE3 WAL 行级 Diff 一键撤回，以及四档分层 Rust 加速（`Observe` / `Safe` / `Balanced` / `Hyper`）。

| 首次改代码前上下文膨胀 | 分模型实测缓存掉崖拐点 | 原生 Diff 卡片保留 | 本地引擎与 CLI 验证 |
| :---: | :---: | :---: | :---: |
| **`151.4k` P50**<br><sub>`241.3k` P90 · 读文件占 `44.9%` · [实测报告](./docs/ANALYSIS_REPORT.md)</sub> | **`90s` / `120s` / `180s`**<br><sub>Carbon / Opus / Neon · `38%` 费用死在未命中</sub> | **`Observe` & `Safe`**<br><sub>完全不丢原生 Diff · `Hyper` 内置红绿行级 Diff</sub> | **`0.13ms` UDS RTT**<br><sub>桌面侧边栏 + `agy` CLI（`v1.5.14` 实测通过）</sub> |

<div align="center">
  <img src="./assets/ui-showcase.png" alt="AGY Hyper Deck 实时侧边栏、上下文 X-Ray、行级 WAL Unified Diff 与 10 秒本机烧额度体检卡" width="100%"/>
</div>

> **100% 官方插件协议**：全程基于 Antigravity 官方 MCP、Lifecycle Hooks、Rules 与 `SIDECAR_UI_ENTRYPOINT_AUX_PANE` 构建（`agy plugin validate --strict` **0 警告通过**）。不注入 Electron DOM，不开启 `--remote-debugging-port`，不修改 `~/.gemini/config/config.json`，100% 本地离线。

---

## 一行安装，装完即用

默认以 **`Safe` 安全稳健模式** 安装（开启 `hyper_pack` / `hyper_search` 打包加速与被动 WAL 快照，同时**完整保留 Antigravity 原生行内 Diff 卡片**），也可随时追加 `--observe` 启零侵入纯观测模式：

```bash
# 默认 Safe 模式（保留原生行内 Diff 卡片；macOS & Linux）
curl -fsSL https://raw.githubusercontent.com/BobbyCats/agy-hyper/main/install.sh | bash

# 零侵入 Observe 纯观测模式（只开驾驶舱、烧额度体检与被动 WAL）
curl -fsSL https://raw.githubusercontent.com/BobbyCats/agy-hyper/main/install.sh | bash -s -- --observe

# 跳过 macOS 菜单栏伴侣与 LaunchAgent 开机自启注册
curl -fsSL https://raw.githubusercontent.com/BobbyCats/agy-hyper/main/install.sh | bash -s -- --no-menubar
```

```powershell
# Windows (PowerShell；安装前设 `$env:AGY_HYPER_OBSERVE="1"` 可启零侵入纯观测模式)
irm https://raw.githubusercontent.com/BobbyCats/agy-hyper/main/install.ps1 | iex
```

```bash
# 不想下载预编译包？直接从开源源码本地构建
git clone https://github.com/BobbyCats/agy-hyper.git && cd agy-hyper && ./install.sh --observe
```

> **可独立全包，也可与其他 MCP 插件无缝共存**：不管你现在只用 Antigravity 原生工具，还是已经配了其他 MCP 插件，都可以用 `--observe` 模式零冲突并排运行，原生行内 Diff 卡片 100% 保留，同时原地补齐实时缓存保鲜侧边栏、10 秒本机烧额度体检卡、上下文 X-Ray 与被动 WAL 改文件一键撤回。

### Antigravity CLI（`agy`）完整支持

已在真机 **`agy v1.5.14`** 端到端实测跑通（`agy plugin validate --strict` 0 警告通过，自动扫描 `~/.gemini/{antigravity,antigravity-ide,antigravity-cli}/brain/`）：

- `install.sh` / `install.ps1` 会自动检测本机 `agy` CLI 并执行 `agy plugin enable agy-hyper`。
- 一行命令挂载 `<2ms` 终端原生实时状态栏（上下文水位 + 当前模型缓存保鲜倒计时）：
  ```bash
  agy-hyper cli-setup --apply   # 自动先备份再写入 ~/.gemini/antigravity-cli/settings.json
  ```
- CLI 用户随时可打开完整可视化驾驶舱（ECharts、上下文 X-Ray、行级 Diff 撤回与 SVG 导出）：
  ```bash
  agy-hyper ui                  # 浏览器访问 http://127.0.0.1:47821
  ```

### 安全与透明说明

在自己的开发机上装本地工具，谨慎一点完全应该：

- **可核验构建**：所有 Release 归档均由公开 GitHub Actions（`.github/workflows/release.yml`）编译产出，配套 `SHA256SUMS`（安装脚本原子替换前强制校验）与 GitHub Artifact Attestations；如果不放心任何预编译包，直接 `git clone` 后运行 `./install.sh` 即可从 MIT 开源 Rust 源码本地编出二进制。
- **零遥测、零云端上传**：所有会话日志、WAL 快照、用量账本和 SVG 体检图全部留在本地 `~/.gemini/antigravity/agy-hyper/`。
- **严格工作区牢笼、`PLUGIN_ROOT` 防呆 + Secret Shield**：MCP 工具无法越界读写工作区外文件；当宿主未传 `workspace` 且默认落到插件安装目录 / `$HOME` / `/` 时立即 Fail-Fast 拦截防误扫；`hyper_check` 禁用通用 Shell（仅放行白名单构建/测试工具），`.env` 与密钥文件默认屏蔽。

### AI 一键安装与体检

将下面这段提示词直接发给 **Antigravity（桌面版 / CLI）/ Claude Code / Codex / Cursor**，AI 会按 [SKILL.md](./SKILL.md) 自动装好并跑完诊断：

> 请读取 `https://raw.githubusercontent.com/BobbyCats/agy-hyper/main/SKILL.md`，用 `--observe` 模式执行对应系统的安装脚本（macOS/Linux 用 `install.sh`，Windows 用 `install.ps1`），装完后运行 `agy-hyper doctor` 和 `agy-hyper audit` 并汇报体检结果。

常用终端命令：

```bash
agy-hyper audit --hygiene         # 首轮规则 / Skill / MCP / Hook 固定上下文税体检
agy-hyper audit --share           # 10 秒本机烧额度诊断 + 脱敏 2x 健康体检卡 PNG（零路径 / 零 UUID）
agy-hyper audit --png audit.png   # 完整版 2x 高清 PNG 诊断卡（1920x1200，纯 Rust 直出）
agy-hyper radar                   # 跨 Antigravity、Codex、Claude Code 与 OpenCode 五态实时任务雷达
agy-hyper menubar status          # 查看或启停 macOS 原生顶部菜单栏雷达（start|stop|status）
agy-hyper namer sync              # 一键扫描并为默认标题窗口生成结构化命名（<Emoji> <短码>·<对象>｜<目标>）
agy-hyper sessions --query "鉴权" # <15ms 跨 Antigravity、Codex、Claude 与 OpenCode 中文全文检索
agy-hyper doctor --net            # 排查插件/Hook 冲突、Skill 基线负载、守护进程延迟与双栈流连通性
agy-hyper update                  # SHA-256 强校验一键升级（加 --check 仅检查不安装）
agy-hyper tx diff <tx_id>         # 撤回前先在终端审阅 WAL 快照的行级红绿 Diff
agy-hyper bench --cache-ttl       # 查看各模型族实测 Prompt 缓存衰减曲线与 TTL 拐点
agy-hyper usage --window 7d       # 查看近 24h / 7d / 30d / 90d Token 与多币种等价估值
agy-hyper ui                      # 在浏览器独立打开 AGY Hyper Deck (127.0.0.1:47821)
```

---

## 本机烧钱诊断、切模型/子代理缓存分析与脱敏分享卡（`agy-hyper audit`）

运行 `agy-hyper audit --days 14 --png audit-card.png`（或 `--svg audit-card.svg`），100% 本地离线扫描你自己的 Antigravity 历史日志（零云端上传、零外部浏览器/ImageMagick 依赖）。**v0.6.0** 支持精准定位各模型真实缓存掉崖时间、未命中输入成本、校准后的**首改前净探索膨胀（`pre_edit_delta_p50_tokens`）**（将真实地毯式盲读与首轮全局 Skill/MCP 固定底座剥离，拒绝误报）、**上游流中断 / `EOF` 重试空转损耗**，以及 **切模型 / 主控→子代理缓存分裂损耗**（统计跨模型切换与父子代理交接时的缓存命中骤降与未命中 Token 惩罚）。

如需对外分享体检结果又不暴露隐私，运行 `agy-hyper audit --share`（默认生成 `1920x1080` 2x `agy-hyper-share-card.png`，也可指定 `--share-svg badge.svg` / `--share-png badge.png`）：输出带明确健康评级（`BLEEDING` / `WATCH` / `HEALTHY`）与核心指标（`Cache Hit %`、`First-Edit Blind Read P50`、`Split/Switch Cache Drop`、`Top Quota Drain`）的脱敏卡片，并在代码层**强制零泄露脱敏**（剥离全部本机路径、用户名、仓库/工作区名、会话 UUID 与提示词片段）。

<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/audit-card-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="./assets/audit-card-light.svg">
    <img src="./assets/audit-card-dark.svg" alt="AGY Hyper 本机遥测诊断战报卡" width="100%"/>
  </picture>
</div>

---

## 跨端实时任务雷达、macOS 顶栏与智能会话命名（`v0.6.0`）

当你在 Antigravity 里把项目目录折叠起来，或者同时在 **Antigravity** 与 **Codex** 间多开任务时，后台正在跑、卡在审批或已经跑完的会话会被折叠目录彻底遮住，而默认英文/截断会话标题也会越堆越难找。**v0.6.0** 在 `Hyper Deck` 侧边栏与 **macOS 原生 SwiftUI 顶部菜单栏伴侣（`AGYHyperBar`）** 中同步补齐跨端调度闭环：

- **五态跨端实时任务雷达（`AGYHyperBar` + `Hyper Deck`）**：即使左侧项目目录全部折叠，也能实时浮出跨 Antigravity 与 Codex 的 `待确认`（工具授权 / `ask_question`）、`疑似卡住`（静默 `>=90s`）、`新完成未读`（耗时 `>=8s` 跑完待审阅）、`运行中` 与 `最近活跃窗口`。内置克制的完成/待批提示音（一键静音）、点击卡片直达对应窗口（按住 `⌥` 点击可在 Antigravity 右侧分屏打开；Codex 自动唤起 `codex://threads/<id>`）、三套开源物理动效（`声波` / `律动` / `涟漪`）、`中 / EN / 日` 三语实时同步、可选桌面 **烧钱宠物（Burn Pet）** 伴侣（内置小火苗支持 `暗黑 · 烟火` / `纯净 · 办公` 及自定义 `pet.json` + `spritesheet.webp` 皮肤包），以及 macOS `LaunchAgent` 开机自启（`install.sh --no-menubar` 可跳过注册；原生支持 `Apple Silicon M1–M4` 与 `Intel`，macOS 14+）。
- **按需启用的智能会话命名（`agy-hyper namer` & `🪄`）**：支持按需将默认标题窗口重命名为 `<Emoji> <短码>·<对象>｜<目标>`（采用隔离零 MCP 沙箱调用 + 纯 Rust 确定性兜底，命名耗时 `~2.6s`）。改写空闲历史窗口时自动快照并还原 SQLite `(last_modified_time, last_user_input_time)`，保证侧边栏原有排序纹丝不动；自动锁定你手动改过的标题（传 `--force` 可显式覆盖），并支持通过 `~/.gemini/antigravity/agy-hyper/session_registry.json` 自定义项目目录短码规则。
- **`<15ms` 跨端中文全文检索（`agy-hyper sessions`）**：摆脱 SQLite 默认分词器对中文子串的漏召回，毫秒级联查 Antigravity（`conversation_summaries.db` + `brain/`）与 Codex（`state_*.sqlite` + `sessions/`），支持按 `--client`、`--group`、`--days` 过滤。

<div align="center">
  <img src="./assets/menubar-radar-showcase.png" alt="AGYHyperBar 120Hz macOS 顶部菜单栏实时雷达与智能会话命名（中英双语实拍）" width="100%"/>
</div>

---

## AGY Hyper Deck（Antigravity 原生侧边栏驾驶舱）

通过官方 `SIDECAR_UI_ENTRYPOINT_AUX_PANE` 协议原生嵌入右侧边栏（并支持 `SEP-1865` **MCP Apps** 协议在对话流内联渲染 `hyper_cockpit` 与 `tx-diff` 交互卡片），100% 本地离线内置 **Apache ECharts 6** 与 **i18next**（`English / 简体中文 / 日本語`，零外网 CDN），自动同步宿主明暗主题。

- **零干扰 Hook 瘦身、上下文卫生体检、跨宿主雷达与 OS 物理看门狗（`v0.6.4`）**：`AGENTS.md` 精简至 10 行纯工具契约，默认静默 `PreInvocation` 日常水位提醒，仅在真实物理事故（写碰撞、`4x` 倍率、连续报错死循环、子代理失联、`>=3` 轮零缓存失血）时注入告警（可随时通过 `enable_context_nudges` 恢复）；新增 `agy-hyper audit --hygiene` 量化首轮规则/Skill/MCP/Hook 固定税与重复 Skill；`HarnessAdapter` 将实时雷达与中文检索从 Antigravity + Codex 扩展至 **Claude Code** 与 **OpenCode**；守护进程内置 **OS 物理看门狗**，持续监控磁盘暴写（`>=50 MB/min`）、巨型日志（`>=100 MB`）、高内存辅助进程与 PID-1 孤儿进程。
- **实时配额失血双红灯、Orchestrator 识别与三端界面收敛（`v0.6.1`）**：实时监测连续 `0-cache-read` 失血（`zero_cache_streak`）与 `agy v1.5.17+` 4x 自定义/插件 Agent 倍率风险（`four_x_agent_risk`），精准识别 Orchestrator（`Neon`/`Carbon`/`Argon` + `Hydrogen`）双模型协同以避免误报缓存分裂，补齐 `gemini-4-hydrogen-low`、`gemini-4-argon-medium`、`gemini-pro-orchestrator*` 模型表与 `<20%` 低额度提醒（`v0.6.3` 起全部告警正文与建议在侧边栏、MCP App 与 macOS 顶栏完整支持 EN/中文/日本語三语本地化）；全部状态由单一权威 `CockpitSnapshot` 同步驱动 Sidecar、`statusline`、`AGYHyperBar` 及瘦身后的 `SEP-1865` **会话动作条**（`cockpit.html`，常态折叠、异常自动浮出 + 一键 `/compact` 救援）。`tx-diff.html` 与 `agy-hyper tx rollback --preflight` 补齐只读 ETag 漂移预检、防双击在途锁与 Chat-Only Rewind 协同说明；全面清零原生 `title=`/`<select>` 并通过 CI 护栏脚本 `scripts/check_ui_guardrails.mjs` 门禁守护，叠加写时严格 `DELETE` 缓存失效、Windows Python `sqlite3` 兜底与 SQLite/子进程舱壁隔离。
- **分层 Safe 默认策略与无感更新雷达（`v0.6.x`）**：默认以 **安全稳健（Safe）** 模式启动（开启打包读与同步校验，同时完整保留 Antigravity 原生 `edit_file` 行内 Diff），也可以随时切至 **纯观测（Observe）**（零侵入驾驶舱 + 烧钱诊断 + 被动 WAL）或解锁 **均衡 / 狂暴** 全量 Rust MCP 加速，并在 **引擎** 页独立开关读写校验与更新雷达。新版本发布时通过 GitHub `Location` 重定向头低频检查，在顶部点亮 `↑ vX.Y.Z` 徽章支持一键 `SHA256SUMS` 校验升级。
- **四标签 Hyper Deck 驾驶舱（`Live 现场 / Burn 烧钱 / Rewind 撤回 / Engine 引擎`）**：
  - **Live（现场 · 实时驾驶舱 / 全部会话）**：跨端实时任务雷达、**子代理与 `run_workflow` 机群树**（拆分主控 vs 机群估值、高亮共享工作区写冲突与 `STALLED` / `连崩 ×N` 子代理并支持一键救援）、四合一实时指标（`记忆占用` / `单轮 P50` / `缓存命中` / `Hyper 调用`）、**分模型自适应缓存保鲜条**、三段式耗时瀑布（`模型推理` / `本地工具` / `流重试·EOF`）、**上下文 X-Ray 透视**，以及 `<15ms` 跨端中文全文检索。
  - **Burn（烧钱 · 额度续航与账本）**：直连 `agy` CLI 读取真实 **官方配额与续航估算**（`周额度` 与 `5 小时额度` 实时余量、速率估算续航与刷新券余量，并同步回传守护进程校准低额度告警）、`24H / 7D / 30D / 90D` 八币种本地账本、**本机烧钱诊断与 TTL 断崖**（含切模型/子代理缓存诊断），以及 **三语（中 / EN / 日本語）脱敏分享体检卡** PNG/SVG/剪贴板导出与内联预览。
  - **Rewind（撤回 · 安全策略与事务）**：四档安全策略切换（`Observe` / `Safe` / `Balanced` / `Hyper`）与完整的 **BLAKE3 WAL 事务账本**，内置只读 ETag 漂移预检、行级 Unified Diff 审阅与一键原子撤回。
  - **Engine（引擎 · 桌面宠物与底层开关）**：可选 macOS **烧钱宠物（Burn Pet）** 面板（内置小火苗支持 `暗黑 · 烟火` / `纯净 · 办公` 及自定义 `pet.json` + `spritesheet.webp` 皮肤包）、Rust 守护进程 RTT/RSS/AST 缓存指标、工具调用构成、细粒度开关与发布更新雷达。

<div align="center">
<table>
  <tr>
    <td align="center" width="50%">
      <strong>Live 现场 · 实测 TTL、四档策略与行级 WAL Diff（深色）</strong><br/>
      <sub>~180s 实测缓存保鲜 · Observe/Safe/Balanced/Hyper · 展开红绿 Diff 与一键撤回</sub><br/><br/>
      <img src="./assets/cockpit-simple-dark.png" alt="AGY Hyper Deck 现场模式深色" width="100%"/>
    </td>
    <td align="center" width="50%">
      <strong>Live 现场 · 浅色主题与改动行数标记（浅色）</strong><br/>
      <sub>自适应宿主浅色主题 · 实测 TTL 徽章 · 原生 i18next 三语切换</sub><br/><br/>
      <img src="./assets/cockpit-simple-light.png" alt="AGY Hyper Deck 现场模式浅色" width="100%"/>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <strong>Burn 烧钱 · 官方额度续航、用量账本与模型 TTL 断崖</strong><br/>
      <sub>真实 agy 额度续航 · 多币种本地账本 · 三语脱敏分享体检卡</sub><br/><br/>
      <img src="./assets/cockpit-usage-dark.png" alt="AGY Hyper Deck 用量账本与诊断" width="100%"/>
    </td>
    <td align="center" width="50%">
      <strong>Live 现场 · 双轴上下文曲线与上下文 X-Ray 透视</strong><br/>
      <sub>命中率双轴轨迹 · 压缩后窗口成分拆解 · 首改水位与地毯读计数</sub><br/><br/>
      <img src="./assets/cockpit-context-dark.png" alt="AGY Hyper Deck 上下文 X-Ray" width="100%"/>
    </td>
  </tr>
</table>
</div>

<details>
<summary><strong>更多视图：Live 现场 · 逐轮耗时火焰图</strong></summary>
<br/>
<div align="center">
  <img src="./assets/cockpit-pro-dark.png" alt="AGY Hyper Deck 耗时瀑布图" width="520"/>
</div>
</details>

---

## 工作原理与安全边界

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/mechanics-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="./assets/mechanics-light.svg">
  <img alt="AGY Hyper 核心工作原理图解" src="./assets/mechanics-dark.svg" width="100%">
</picture>
</div>

<br/>

1. **单回合语义与符号体切片打包（`hyper_pack`）**：一次并行扫描完成内置 `ripgrep`、7 种 Tree-sitter 语法解析（Rust / TypeScript / TSX / JavaScript / Python / Go / JSON）、1-hop 导入图与 `gix` 热点排序。传入 `symbols=[...]`（或聚焦 `<=2` 个文件）时自动内联完整 AST 符号函数体切片（单符号最高约 2.4KB，附精确 `L<start>-<end>` 行号标注），让 Agent 下一轮直接 `hyper_edit` 而无需追加 `read_file`。输出严格压在 `<= 8.5KB` 内，配合归一化查询缓存键与 `(mtime_ns, byte_len, HEAD)` 细粒度保鲜校验，守护进程热命中仅约 `14ms`。
2. **三阶段原子 WAL 与共享工作区并发写看门狗（`hyper_edit`）**：排他 `flock` 加 BLAKE3 ETag 乐观锁，先 `fsync` 写入修改前预像，再经同目录临时文件原子 `rename`。遇到磁盘满（`ENOSPC`）直接清理临时文件并中止，绝不破坏源文件。改完立刻做 `<1ms` 语法校验；同时在 `hyper_edit` 与精准收敛的 `PostToolUse`（仅匹配 `edit_file|write_file`）中记录会话 `writer_id`（只读 `run_command` 绝不空刷工作区版本号），一旦检测到多个并行 `/swarm` 或 `run_workflow` 子代理在共享工作区并发覆写同一文件，立即触发 `PreInvocation` `[AGY Hyper Write-Race Guard]` 护栏并点亮驾驶舱冲突徽章。
3. **编译期零信任沙箱、Singleflight 合并预热与防卡死看门狗**：只读 `gix` 在编译阶段去掉写引用与网络代码，全程零 `git` 子进程。`realpath` 牢笼拦截 `../`、软链接逃逸、`$HOME`/`/` 根目录误扫及悬空目录软链，密钥盾默认封禁 `.env` / `*.pem` / `*.key` / `id_rsa`（放行 `.env.example`）。`hyper_check` 固定 `shell: false`，Tier-2 `250ms` 后台预热引入无锁 `Condvar` Singleflight 合并（当前 revision 预热运行中收到 `hyper_check` 直接复用同一轮构建，彻底消除双份 `cargo check` 抢锁），并为测试与脚本提供静默/崩溃双看门狗及进程组整树清理。
4. **无锁遥测、机群/工作流归树、三段式 `EOF` 瀑布与零阻塞更新雷达**：驾驶舱轮询（内置 `brain/` 目录指纹 4 秒热缓存，自动将同步与异步 `run_workflow` 编排子节点挂载回父会话树并拆分主控/机群成本）、CLI `StatuslinePulse`、回滚及增量账本（`usage_ledger.json` v2，180 天滚动保留，8 种货币换算）均在全局锁外执行。日志扫描将上游流中断/`EOF` 重试退避（支持最长 `600s` 重试风暴归因）从模型推理与本地工具耗时中精准剥离，校准首改前净增膨胀，并驱动升级版 `agy-hyper doctor [--net]`（扫描其他插件 Hook/规则冲突、识别 `.git` 仓库边界下的真实活跃 `SKILL.md` 负载与同源软链别名、按需双栈探测 IPv4 vs 默认栈 TLS/TTFB 以揪出 IPv6 黑洞）。`SessionStart` 仅以 `<0.1ms` 本地读取 `update_state.json`，绝不在 Hook 内同步联网。

---

## 系统架构

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/architecture-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="./assets/architecture-light.svg">
  <img alt="AGY Hyper 系统架构" src="./assets/architecture-dark.svg" width="100%">
</picture>
</div>

### 5 个核心 MCP 工具（全员锁死 `<= 8.5KB` 内联）

压缩版参数 Schema 已预置在 `plugin/rules/AGENTS.md`，Agent 无需额外浪费回合去读工具定义即可直接调用。

| 工具 | 性质 | 能力 |
| :--- | :---: | :--- |
| `hyper_pack` | `只读` | 单遍 ripgrep + Tree-sitter 符号大纲与 `symbols=[...]` 完整函数体切片（带 `L<start>-<end>` 行号）+ 1-hop 导入图 + `gix` 热点 + BLAKE3 `etag`。 |
| `hyper_search` | `只读` | 多关键词并行纯 Rust 搜索，兼顾 `.gitignore` 文件列举与零子进程 `gix` 只读 Git 状态。 |
| `hyper_edit` | `原子 WAL` | 多文件精确替换或 Tree-sitter `symbol` 块级替换，含 ETag 乐观锁、BOM/CRLF 保护与 `<1ms` 语法校验。 |
| `hyper_check` | `沙箱验证` | 自动识别安全 Preset（`cargo:check` / `pkg:test` / `py:pytest` / `go:vet` 及 Monorepo 子包），内置 Singleflight 合并预热、智能静默/崩溃看门狗与 `h_xxxx` 钻取句柄。 |
| `hyper_tx` | `撤回 / 钻取` | 查看 WAL 修改账本，支持一键原子 `rollback` 任意 `tx_id`，或 `1ms` 切片过滤超长检查日志。 |

---

## 可复现实测数据

Apple Silicon 实机 Release（LTO 优化）通过 `./bench/run-bench.sh` 实测（含完整冷进程启动与 MCP 握手开销）；GitHub Actions CI 在 **Ubuntu / macOS / Windows** 上持续验证 Rust 单测、Sidecar 语法与多语言一致性以及 Release 构建：

| 测试项 | 实测耗时 | 说明 |
| :--- | ---: | :--- |
| 常驻守护进程 UDS 心跳（`agy-hyper daemon status`） | **0.12 ms** | 单例 Unix Domain Socket（Windows 自动切带 Token 回环 TCP） |
| `hyper_pack`（守护进程 AST + 打包热命中） | **14 ms** | 含完整 MCP stdio 冷启与握手返回 |
| `hyper_search` + `gix` 只读 Git（单次调用） | **20 ms** | 对比基线 `git status && git log && grep -rn` 耗时 **43 ms**（**2.2x 提速**） |
| `hyper_pack`（冷启单遍 ripgrep + AST + 切片 + `gix` + 1-hop） | **58 ms** | 零外部 `rg` 与 `git` 二进制依赖 |
| `agy-hyper statusline`（守护进程热脉冲 + CLI stdin） | **4.2 ms** | 含进程冷启、无锁 UDS 通信与渲染（任何异常保证 `exit 0`） |
| Rust 单元与安全混沌测试全集（`102/102`） | **2.3 s** | 覆盖磁盘满 staging、悬空软链、4 语言 1-hop、AST 符号体切片、WAL 回滚与共享工作区并发写冲突检测、Singleflight 合并预热、静默/崩溃看门狗、多生态语义诊断分类、流 `EOF` 瀑布与首改净增校准、`run_workflow` 机群树挂载、子代理连崩看门狗与 1-shot 桌面告警、跨端五态实时雷达、中文会话索引、零 MCP Connect-RPC 自动命名、MCP Apps（`SEP-1865`）内联卡片、实测 TTL 迁移、上下文 X-Ray、循环熔断、CLI 状态栏、纯 Rust 2x PNG/脱敏战报直出、无感更新雷达与 MCP `PLUGIN_ROOT`/`$HOME`/SSH 防呆 |

### 端到端受控配对 A/B 实测（`agy` CLI）

在同一提交的隔离 `git worktree` 上、同模型（`gemini-4-neon-medium`、`agy v1.5.14`）与共享预热 `CARGO_TARGET_DIR` 下顺序执行 3 项真实工程任务（**两组均为 3/3 全通过、0 工具报错**）：

| 任务 | 原生 Antigravity | AGY Hyper（`Balanced`） | 实测变化 |
| :--- | :--- | :--- | :--- |
| **T1 · 跨模块安全边界追踪**（只读） | 9 轮 · 24 次工具 · 460.8K 总上下文 · 136.4s 净耗时* | **5 轮 · 13 次工具 · 187.8K 总上下文 · 87.0s** | **轮次 -44.4% · 工具 -45.8% · 上下文 -59.2% · 净耗时 -36.2%** |
| **T2 · 跨文件新增 `--scale` 参数与单测** | 7 轮 · 16 次工具 · 218.4K 总上下文 · 142.0s | **6 轮 · 10 次工具 · 180.0K 总上下文 · 101.3s** | **轮次 -14.3% · 工具 -37.5% · 上下文 -17.6% · 耗时 -28.7%** |
| **T3 · 双生产 Bug 定位修复与回归** | 6 轮 · 7 次工具 · 191.9K 总上下文 · 68.6s 净耗时* | **6 轮 · 8 次工具 · 168.6K 总上下文 · 90.5s** | **轮次持平 · 上下文 -12.1% · 未缓存输入 -8.2%**（短路径定向改） |
| **三项合计（3/3 通过 vs 3/3 通过）** | **22 轮 · 47 次工具 · 871.0K 上下文（未缓存 `147.9K`）· 347.0s 净耗时*** | **17 轮 · 31 次工具 · 536.4K 上下文（未缓存 `132.6K`）· 278.8s** | **轮次 -22.7% · 工具 -34.0% · 总上下文 -38.4% · 未缓存 -10.3% · 净耗时 -19.7%** |

> \* *净耗时已主动剔除原生对照组遭遇的 3 次上游 API 瞬态重试等待（T1 约 `53s`、T3 约 `107s`；AGY Hyper 组 `0` 次重试；含重试原始墙钟为 `507.0s` vs `278.8s`，`-45.0%`）。收益最大落在跨文件检索与多文件读改测闭环；单测已直接指明行号的极小范围双文件修复原本链路就短，二者耗时接近但仍节省上下文并附带 WAL 原子留档。*

在任意本地仓库一键复现：

```bash
./bench/run-bench.sh /path/to/your/repo
```

<details>
<summary><strong>展开查看：CLI 常用命令、工程口径与供应链校验</strong></summary>

```bash
agy-hyper doctor [--net] [--json]               # Tree-sitter、gix、插件/Hook 冲突审计、Skill 基线与双栈流连通性体检
agy-hyper update [--check] [--dismiss <ver>] [--version <ver>] [--json]  # SHA-256 校验检查更新 / 一键原子升级
agy-hyper daemon start|stop|status              # 管理本地共享 Rust 守护进程
agy-hyper menubar start|stop|status             # 管理 macOS 原生顶部菜单栏雷达伴侣（AGYHyperBar）
agy-hyper radar [--recent 8] [--ack <id>] [--json]  # 查看跨端五态实时会话雷达快照
agy-hyper namer sync [--limit 16] [--json]      # 批量扫描并命名仍为默认标题的近期会话
agy-hyper namer run <conversation_id> [--force] [--json]  # 立即生成或强制刷新指定会话标题
agy-hyper sessions [--query <q>] [--client all|agy|codex|claude|opencode] [--group <g>] [--days N] [--json]  # <15ms 跨端中文会话检索
agy-hyper ui [--port 47821]                     # 在浏览器独立打开 AGY Hyper Deck
agy-hyper audit [--hygiene] [--workspace <dir>] [--days 14] [--sessions 80] [--share [card.png]] [--share-png card.png] [--share-svg card.svg] [--png card.png] [--svg card.svg] [--theme dark|light] [--json]
agy-hyper usage [--window 24h|7d|30d|90d] [--currency CNY] [--json]
agy-hyper bench [--sessions 10] [--svg waterfall.svg] [--cache-ttl] [--json]
agy-hyper statusline [--format compact|rich|json] [--title] [--no-color]
agy-hyper cli-setup [--apply] [--format compact|rich]  # 打印或显式写入 Antigravity CLI 状态栏与标题配置
agy-hyper tx list                               # 查看 BLAKE3 WAL 修改账本
agy-hyper tx diff <tx_id> [--json]              # 查看任意 WAL 事务的行级 Unified Diff
agy-hyper tx rollback <tx_id> [--force]         # 原子恢复文件到修改前字节状态
agy-hyper config show                           # 查看当前生效配置
agy-hyper config profile observe|safe|balanced|hyper    # 切换分层观测 / 加速模式
agy-hyper config toggle enable_context_nudges|enable_mcp_read|enable_mcp_edit|enable_mcp_check|enable_update_check true|false
agy-hyper config currency USD|CNY|JPY|EUR|GBP|HKD|SGD|KRW
agy-hyper config fx <货币代码> <对美元汇率>       # 自定义本地离线汇率
```

- **真实 Token 与压缩边界**：直读 Antigravity 最新 `PLANNER_RESPONSE` 的 `input_tokens + cache_read_tokens`，自动识别 `/compact` 重置步数、解释跨模型缓存重算、过滤用户主动取消，并单独标注瞬态网络抖动（`proxy_reset` / `stream_timeout`）。
- **诚实用量与多币种估值**：字节偏移增量扫描本地日志写入 `usage_ledger.json`，零云端遥测上传。历史未标注模型的旧日志计入总 Token 但不虚估费用（面板透明展示归因占比）；汇率默认采用离线基准，仅在手动点击 **同步汇率** 时发起一次按需同步。
- **三段式无水分瀑布归因**：`retry_backoff_ms` 将上游流中断/`EOF` 重试退避（最高支持 `600s` 重试风暴）从 `llm_inference_ms`（净推理耗时）与 `tool_exec_ms`（工具执行耗时）中剥离。剔除无网络报错的超 `180s` 人类停顿回合时，同步从分子剔除对应 `output_tokens`。
- **供应链纪律**：绝不在后台静默替换二进制。`Release Update Radar` 仅通过 GitHub `Location` 重定向头低频检查版本号（随时可通过 `enable_update_check: false` 或 `AGY_HYPER_NO_UPDATE_CHECK=1` 关闭），仅在你显式执行 `agy-hyper update` 或点击 **立即升级** 时下载并强制校验 `SHA256SUMS` 后原子替换。

</details>

---

## 卸载与保留说明

随时可以干净卸载，无残留：

```bash
# macOS & Linux（默认保留你的配置、用量账本与 WAL 撤回快照）
curl -fsSL https://raw.githubusercontent.com/BobbyCats/agy-hyper/main/install.sh | bash -s -- --uninstall

# macOS & Linux（彻底清空，包括配置与 WAL 快照）
curl -fsSL https://raw.githubusercontent.com/BobbyCats/agy-hyper/main/install.sh | bash -s -- --uninstall --purge
```

```powershell
# Windows PowerShell（默认保留配置、账本与 WAL 快照）
$env:AGY_HYPER_UNINSTALL = "1"; irm https://raw.githubusercontent.com/BobbyCats/agy-hyper/main/install.ps1 | iex

# Windows PowerShell（彻底清空）
$env:AGY_HYPER_UNINSTALL = "1"; $env:AGY_HYPER_PURGE = "1"; irm https://raw.githubusercontent.com/BobbyCats/agy-hyper/main/install.ps1 | iex
```

- **移除范围**：停止本地 Rust 守护进程、macOS 顶栏 `AGYHyperBar`（及 `~/Library/LaunchAgents/com.agyhyper.menubar.plist` 开机自启项）与 Hyper Deck 侧边栏服务，删除 `~/.gemini/config/plugins/agy-hyper`，清理 `~/.local/bin/agy-hyper` / `~/.local/bin/agy-hyper-bar` 软链（Unix）或用户 `PATH` 中的插件目录（Windows）。安装时如不希望注册 macOS `LaunchAgent`，可传 `install.sh --no-menubar`。
- **默认保留**：保留 `~/.gemini/antigravity/agy-hyper/`（`config.json`、`usage_ledger.json` 与 `wal/` 撤回快照），防止误删自定义单价或文件备份；如需彻底清空，追加 `--purge`（Windows 为 `-Purge`）即可。安装与卸载全程均不触碰 `~/.gemini/config/config.json`。

---

## 关于作者、参与共建与开源致谢

作者 **BobbyCat**（X：[`@BobbyCat2025`](https://x.com/BobbyCat2025) · [GitHub](https://github.com/BobbyCats)）。如果 AGY Hyper 帮你揪出了莫名掉额度的真凶，或者在半夜改歪代码时靠一键 WAL Undo 救了场，欢迎来 X 找我交流——我平时会持续分享 Rust AI 工具、Antigravity 实战拆解以及背后的真实日志数据。

<details>
<summary>☕ <strong>如果 AGY Hyper 帮到你了，欢迎请我喝杯咖啡（Buy Me a Coffee · 微信赞赏）</strong></summary>
<br/>
<div align="center">
  <img src="./assets/wechat-coffee.png" alt="请 BobbyCat 喝杯咖啡（微信赞赏码）" width="300"/>
</div>
</details>

<br/>

- **欢迎提 PR**：本项目采用完全开放的 [MIT 协议](./LICENSE)（个人与企业工作电脑均可免费使用）。无论是新增 Tree-sitter 语言语法（C/C++/Java/Swift），补充构建 Preset 和多语言翻译，还是在 Windows / Linux 上提交实测反馈，都欢迎直接提 Issue 或 Pull Request，起步指引见 [CONTRIBUTING.md](./CONTRIBUTING.md)。
- **开源致谢**：本项目的探索缘起于 [INK-Q/agy-fast](https://github.com/INK-Q/agy-fast) 对 Antigravity 延迟与工具链路加速的先行尝试，感谢开源社区提供的启发。

---

MIT © [BobbyCats](https://github.com/BobbyCats) & AGY Hyper Contributors.
