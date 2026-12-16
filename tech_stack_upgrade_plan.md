# 抖音记忆助手技术栈升级评估与实施计划（Vue 3 + Rust / Tauri v2）

## Goal Description

本项目当前为纯 Python + Streamlit 架构（业务代码约 7,000 行，上游采集器约 4,800 行），面向 Windows 10/11 新手用户以离线安装包形式分发。随着功能完善，当前技术栈在 **UI 交互体验、分发体积轻量化、启动与运行速度** 三个核心维度已经逼近上限：

### 现状瓶颈量化（基于当前代码库与 `.venv` 实测）

| 维度 | 当前表现 | 根因定位 |
|---|---|---|
| **打包体积** | 解压后 **~500 MB**（安装包 ~220–260 MB） | `playwright` 165 MB（自带 Node 驱动）+ `python-build-standalone` ~110 MB + `bge-small-zh-v1.5` FP32 ~90 MB + `onnxruntime` 74 MB + `numpy` 56 MB + `streamlit` 39 MB + `jieba` 38 MB + `pillow` 21 MB + `openai/cryptography/tokenizers` ~65 MB |
| **启动速度** | 冷启动 **5–30 秒**（首次可更长，需 tkinter 启动闪屏 + 后台预热线程） | Python 解释器冷启动 + Streamlit 服务初始化 + jieba 词典加载 + ONNX 模型加载 + 浏览器拉起 |
| **内存占用** | 空闲常驻 **~200 MB**，建库峰值 **~700 MB** | Python 运行时 + Streamlit Server + 常驻 numpy 矩阵 + FP32 ONNX Session |
| **UI 流畅度与设计上限** | 依赖 CSS 覆盖（`dy-stale`）、`@st.fragment` 拆分、每秒轮询磁盘日志 | Streamlit 整页重跑模型；为了砍掉 270 MB 的 `pyarrow/pandas/altair` 禁用了原生流式输出和图表，被迫用 `st.markdown` 注入 SVG、且将 `chat_history.json` 拆出 SQLite 以免破坏 mtime 缓存 |
| **桌面端与分发维护** | 需 `launcher.pyw` + `ui.json` PID 追踪 + 强绑 Edge + 侧边栏「退出程序」+ 手动拷贝并校验 `msvcp140*.dll` | Web-in-Browser 模式缺乏原生桌面生命周期；Python 生态 C++ 扩展在 Windows 存在 DLL 依赖地狱 |

### 升级目标

1. **优化 UI 设计**：切换至 **Vue 3 + TypeScript** 现代前端，彻底摆脱 Streamlit 限制，实现无闪烁流式对话、可点击引用原文抽屉、可交互统计图表、暗黑/浅色主题与原生桌面窗口体验。
2. **极致轻量化**：通过 **Tauri v2（复用 Windows 10/11 内置 WebView2）+ Rust 核心引擎 + Embedding 模型 INT8 量化**，将核心程序体积从 **~500 MB** 压缩至 **~50–70 MB**（含模型，最终去 Python 化后安装包可降至 **~30–40 MB**），常驻内存降至 **~40–60 MB**。
3. **大幅提升运行速度**：冷启动压至 **< 0.5 秒**；ETL 导入、切块、统计、jieba 分词与向量检索提速 **10–30×**；本地向量化借 INT8 量化与可选 DirectML GPU 加速提速 **2–10×**。
4. **100% 兼容现有用户数据**：保持 `data/` 目录结构（`app.db`、`config.yaml`、`raw_jsonl/`、`my_profile.md`、`prompts/skills/*.md`）完全兼容，老用户升级零迁移成本。

---

## User Review Required

> [!IMPORTANT]
> **最核心的架构决策：采集层（`core/collector/upstream/`，4,807 行 Python + 165 MB Playwright）如何处理？**
> 本项目只有采集层强绑定 Python 生态，它复用上游 `douyin-chat-export` 处理抖音 IM 的 Protobuf、AES-GCM 合并转发解密和页面 `secsdk` 签名借用。
> - **短期（Phase 1–2）强烈建议保持采集层解耦**：依托项目已有的 **ChatLab v0.0.2 JSONL 契约**，将采集器保留为独立子进程 / 按需 Sidecar，既能继续零成本同步上游抖音反爬修复，又不阻塞主程序（UI + RAG + 统计 + 对话）的全面 Rust + Vue 化。
> - **长期（Phase 3）可选彻底去 Python 化**：将 Playwright 替换为轻量 CDP 直连系统 Edge（砍掉 165 MB Node 驱动），或探索 Tauri 内置 WebView2 直接注入采集脚本。


**路线 （推荐 · 一步到位核心重构，采集器先做 Sidecar）**：直接搭建 **Tauri v2 + Vue 3 + Rust Core**，把约 4,000 行核心后端逻辑迁入 Rust，Python 仅作为独立的 `collector` 子进程保留。**优点**：省去中间过渡层（FastAPI），一次性拿到 90% 的轻量化、启动速度和 UI 收益；**代价**：初期需同时开发 Vue 前端与 Rust 核心。

---

## Open Questions

> [!IMPORTANT]
> 请在审阅本计划后，就以下 4 个关键决策给出你的倾向，确认后我将按选定方案开始执行：
> 1. **演进路线选择**：偏向 **路线 A（直接 Tauri v2 + Vue 3 + Rust Core，采集器暂留 Python Sidecar）**，还是 **路线 B（先 FastAPI + Vue 3 换掉 Streamlit，再迁 Tauri/Rust）**？
> 2. **采集器的短期打包策略**：在 Phase 3 彻底重写采集器之前，离线安装包是否接受「**主程序 Tauri+Rust（~50 MB）+ 精简版 Python 采集 Sidecar（仅留采集依赖，剥离 streamlit/numpy/onnx/jieba/openai）**」，还是希望优先把「去除 Playwright 165 MB」提前做？
> 3. **Vue 3 UI 风格与组件策略**：更偏好 **Tailwind CSS + shadcn-vue / Radix Vue（极简轻量、高度定制、类似现代 AI 客户端）**，还是 **Naive UI / Element Plus（开箱即用后台组件多、开发更快）**？
> 4. **CLI 工具（`douyin-agent ...`）定位**：迁移至 Rust 后，是否希望由同一个 Rust 二进制直接提供 `douyin-agent` 命令行能力（替代当前的 Python Typer CLI），以便测试、自动化和开源极客用户继续使用？

---

## Architecture Assessment & Technology Matrix

### 1. 整体目标架构（Tauri v2 + Vue 3 + Rust Core）

```mermaid
flowchart TD
    subgraph Desktop["Tauri v2 原生桌面应用（复用 Windows WebView2，无浏览器壳）"]
        subgraph Frontend["前端层：Vue 3 + TypeScript + Vite"]
            VSetup["初始配置 SetupView"]
            VSync["导出与同步 SyncView"]
            VMem["我的记忆库 MemoryView (ECharts/SVG)"]
            VChat["智能对话 ChatView (流式 Markdown + 引用抽屉)"]
            Store["Pinia 状态管理 + Tauri IPC / Channel"]
        end

        subgraph RustCore["后端核心层：Rust (单一原生二进制)"]
            IPC["Tauri Commands + Async Task Scheduler (tokio)"]
            Storage["SQLite (rusqlite + FTS5) + 持久化脱敏/会话表"]
            NLP["中文分词 (jieba-rs) + SIMD 向量检索 + RRF 混合召回"]
            Embed["本地 Embedding (ort / fastembed-rs + INT8 量化 / DirectML)"]
            ETL["流式 JSONL 导入 + ETL 清洗 + 切块 + 实时统计引擎"]
            Agent["RAG Agent + Skills 路由 + 流式脱敏还原 + OpenAI SSE 客户端 (reqwest)"]
            Report["独立 HTML 年度报告生成器"]
        end
    end

    subgraph Collector["采集层（按 ChatLab v0.0.2 JSONL 契约解耦）"]
        Sidecar["Phase 1-2: 精简 Python Collector Sidecar"]
        CDP["Phase 3: Rust CDP / WebView2 采集器（零 Python）"]
    end

    subgraph DataDir["本地数据目录 data/（100% 兼容旧版）"]
        DB[("app.db")]
        YAML["config.yaml"]
        JSONL["raw_jsonl/*.jsonl"]
        Profile["my_profile.md"]
        Models["models/ (bge-small-zh INT8 ~24MB)"]
    end

    Frontend <-->|"Tauri invoke / Channel 流式推送"| IPC
    IPC --> Storage & NLP & Embed & ETL & Agent & Report
    IPC -->|"受控子进程 + 优雅取消"| Collector
    Collector -->|"ChatLab JSONL"| JSONL
    ETL --> JSONL
    Storage <--> DB
    Embed <--> Models
    Agent <--> Profile & YAML
```

---

### 2. 后端逐模块 Rust 化可行性评估矩阵

并非所有模块都应该盲目重写，按**性价比（体积收益 × 速度收益 ÷ 迁移与维护成本）**分为四个梯队：

| 模块（现代码位置） | 行数 | 当前痛点 | Rust 对应方案 | 收益评估 | 建议梯队 |
|---|---:|---|---|---|---|
| **启动器与桌面壳**<br>[launcher.pyw](launcher.pyw)、[launcher.py](core/launcher.py)、[build_installer.py](scripts/build_installer.py) | ~730 | tkinter 闪屏、Edge 强绑、PID 文件、Inno Setup 手工维护、DLL 检查 | **Tauri v2**（原生窗口 + 系统托盘 + NSIS/MSI 自动打包 + 自动更新） | 启动 20s→0.3s；省掉全部启动器与打包黑魔法 | **T1 必迁** |
| **分词 / 向量 / 混合检索**<br>[index.py](core/index.py)、[textutil.py](core/textutil.py)、[retriever.py](core/retriever.py) | ~334 | `numpy` 56 MB + `jieba` 38 MB，首次词典加载慢 | `rusqlite`（内嵌 SQLite FTS5）+ `jieba-rs`（~4 MB）+ 手写 SIMD f32 点积（0 额外依赖） | **省 90 MB**；分词快 **15×**；10 万向量检索 < 1 ms | **T1 必迁** |
| **ETL / 导入 / 切块 / 统计 / 脱敏**<br>[etl.py](core/etl.py)、[loader.py](core/loader.py)、[chunker.py](core/chunker.py)、[stats.py](core/stats.py)、[masking.py](core/masking.py) | ~1,124 | 纯 Python 循环逐条正则 + 全表重扫分词算高频词 | `serde_json` 流式解析 + `regex` + `rayon` 并行 + SQLite 统计预聚合 | 导入/切块/统计提速 **15–40×**；年份切换 < 5 ms | **T1 必迁** |
| **本地 Embedding 推理**<br>[embedder.py](core/embedder.py) | ~139 | `onnxruntime` 74 MB + `msvcp140.dll` 坑 + FP32 模型 90 MB + CPU 建库 ~90s | `ort`（Rust ONNX）或 `candle`（纯 Rust 无 C++ DLL）+ **bge-small-zh INT8 量化（24 MB）** + 可选 DirectML | 模型省 **66 MB**；CPU 提速 **2–3×**；DirectML 提速 **5–10×** | **T1 必迁** |
| **LLM / Agent / 画像 / 任务调度**<br>[llm.py](core/llm.py)、[agent.py](core/agent.py)、[skills.py](core/skills.py)、[profiler.py](core/profiler.py)、[tasks.py](core/tasks.py)、[providers.py](core/providers.py) | ~1,130 | 无重框架依赖，仅 OpenAI 兼容 HTTP/SSE + 并发 map；`.cancel` 文件轮询脆弱 | `reqwest`（流式 SSE）+ `tokio::sync::Semaphore` + `CancellationToken` + `serde_yaml` | 省掉 `openai`/`pydantic`/`httpx` ~35 MB；原生事件推送取代轮询 | **T2 推荐迁** |
| **年度报告与图表数据**<br>[charts.py](core/charts.py)、[report.py](core/report.py) | ~504 | 后端拼 HTML/SVG 字符串，样式固定 | UI 端由 Vue + ECharts/SVG 交互渲染；独立 HTML 报告由 Rust 模板（`askama`/`minijinja`）生成 | 界面交互质变，独立报告依然零外部依赖离线可开 | **T2 推荐迁** |
| **抖音网页采集器**<br>[worker.py](core/collector/worker.py) + `core/collector/upstream/` | ~5,270 | `playwright` 165 MB；但包含大量抖音 Protobuf、解密、风控补丁且可跟进上游更新 | **短期**：保留 Python Sidecar（裁剪非采集依赖）<br>**长期**：Rust CDP（`chromiumoxide`）直连系统 Edge 或 Tauri WebView2 注入 | 短期保稳定与上游同步；长期彻底去 Python + 省 **~270 MB** | **T3 分步迁** |

---

### 3. 体积与性能收益预测（量化对比）

| 指标 | 当前版本（Python + Streamlit） | Phase 1（Vue 3 + FastAPI） | Phase 2（Tauri + Rust Core + 精简采集 Sidecar） | Phase 3（纯 Tauri + Rust + CDP 采集，零 Python） |
|---|---:|---:|---:|---:|
| **解压后总体积（含本地向量模型）** | ~500 MB | ~460 MB | ~260 MB（主程序仅 ~55 MB） | **~45–65 MB**（砍掉 ~90%） |
| **Windows 安装包大小** | ~230 MB | ~210 MB | ~120 MB | **~25–35 MB** |
| **冷启动到首屏可用** | 5–30 s | 3–8 s | **< 0.5 s** | **< 0.3 s** |
| **空闲常驻内存** | ~200 MB | ~160 MB | **~45–60 MB** | **~35–50 MB** |
| **3.9k 聊天块本地向量化耗时** | ~90 s | ~90 s | **~25–35 s**（CPU INT8）/ **~8 s**（DirectML） | **~25–35 s** / **~8 s** |
| **统计页面切换年份延迟** | 300–1200 ms | 200–800 ms | **< 10 ms** | **< 10 ms** |

---

### 4. 发散考量：除了「Vue 前端 + Rust 后端」，还有哪些高杠杆升级点？

结合本项目「私人本地记忆助手」的定位，建议一并纳入技术规划的 6 个高价值扩展点：

1. **Embedding 模型轻量化与硬件加速（立竿见影的 2 个优化）**
   - **INT8 动态量化**：`BAAI/bge-small-zh-v1.5` 的 ONNX INT8 版本仅 **~24 MB**（原 FP32 为 90 MB），中文检索 Recall@8 损失 < 0.5%，CPU 推理快 2–3 倍。
   - **可选 `candle` 纯 Rust 推理 vs `ort` + DirectML**：
     - 若选 `ort`（ONNX Runtime Rust 绑定）：开箱支持 Windows **DirectML**（自动利用 Intel/AMD/NVIDIA 核显或独显加速建库），且与现有 ONNX 模型无缝衔接；代价是仍携带约 15–20 MB 的 `onnxruntime.dll`。
     - 若选 `candle`（HuggingFace 纯 Rust 推理框架）：彻底告别 `onnxruntime.dll` 与 `msvcp140.dll`，单一静态 exe；但 Windows 核显加速生态不如 DirectML 成熟。建议 **Phase 2 默认采用 `ort`（静态链接或内置新版 DLL + INT8 + DirectML 开关）**，并做 `candle` 基准对比。


     这个选用candle



2. **采集层去 Playwright 的两条黑科技路径（Phase 3 预研）**
   - **路径 1（稳妥）：轻量 CDP 客户端替代 Playwright（省 165 MB）**
     - 查阅 [web_scraper.py](core/collector/upstream/extractor/web_scraper.py) 发现，它实际只用 Playwright 做 4 件事：启动持久化 Edge Profile、读写 Cookie、导航/点击会话、执行 `page.evaluate(...)` 注入 JS 调接口。
     - 无论是 **Rust (`chromiumoxide` / `tokio-tungstenite` 讲 CDP)** 还是 **纯 Python 极简 CDP**，直接用 `--remote-debugging-port` 启动系统 Edge 并通过 WebSocket 发送 CDP 指令，**完全不需要 165 MB 的 Playwright Node 驱动**！
   - **路径 2（激进）：Tauri 内置 WebView2 采集窗口**
     - Windows 上 Tauri 本身就运行在 Edge WebView2 上，可开启一个独立 `DataDirectory` 的子 WebView 窗口加载 `www.douyin.com`：扫码登录变成软件内嵌弹窗、直接用 WebView2 原生接口读取 `httpOnly` Cookie（`sessionid`）并注入 JS 拉取消息。
     - *风险点*：需实测抖音风控对 WebView2 UA/指纹的接受度，故列为 Phase 3 Spike 验证项。

     这个验证2确实没有问题之后再做决定

3. **RAG 检索与对话记忆质量升级（借 Rust 算力红利）**
   - **会话历史回归 SQLite**：摆脱 Streamlit 的 mtime 缓存限制后，将 `chat_history.json` 迁入 `app.db`（新增 `chat_sessions` / `chat_messages` 表），支持 **多会话列表、历史问答搜索、单条重新生成、导出 Markdown**。
   - **更强中文召回（混合分词 + Trigram）**：在 `jieba-rs` FTS5 之外，对昵称、数字、英文/拼音缩写（如「vx」「emo」「kfc」）增加字符级 bigram/trigram 索引，解决未登录词漏召回。
   - **可选轻量 Reranker / 时间衰减加权**：当用户问「最近……」时在 RRF 合并后引入平滑时间衰减因子；高配机器可选开启轻量 Reranker 进一步提升 Top-8 准确率。

4. **Vue 3 解锁的产品级 UI 体验跃迁**
   - **引用原文侧边抽屉（Chat Context Viewer）**：点击 AI 回答中的 `[1]` 徽章，右侧滑出仿聊天界面气泡视图，直接高亮该片段并支持**向上/向下展开前后文消息**，而不是现在死板的折叠纯文本块。
   - **统计页深度交互**：使用按需引入的 **ECharts**（~150 KB gzip）替代静态 SVG，支持热力图点击钻取（点击「周六凌晨 2 点」直接弹出那个时段聊得最多的记录）、关系温度双轴趋势图、联系人对比卡片。
   - **内置年度报告预览**：直接在应用内渲染并支持一键导出长图（PNG）或独立离线 HTML，不再强迫弹窗拉起外部浏览器。
   - **系统托盘 + 后台任务实时流**：采集/建库进度通过 Tauri `Channel` 毫秒级推送（含当前步骤、速度、预计剩余时间、中文提示 `💡`），最小化到托盘后完成后发 Windows 原生系统通知。
   这里可以去three.js上面借助一些灵感
   参考来源	擅长方向	怎么借鉴最有效
Mobbin	Web / 移动端真实产品的完整页面流	别只看首页，重点看它的设置页、空状态、弹窗、列表项和导航结构
Refero	现代 SaaS、Dashboard、Landing Page	按组件类型（Pricing、Sidebar、Table）检索成熟布局，直接学信息密度分配
Godly / Siteinspire	极简个人站、排版驱动型官网、微动效	学留白比例、字号对比与页面节奏感
Linear / Vercel / Stripe / Raycast	现代开发者工具与高质感极简界面	拆解它们的灰阶层级、1px 极细边框、暗黑模式微光与快捷键提示或者这些方面

5. **隐私与安全升级**
   - **API Key 安全托管**：当前明文存放在 `data/config.yaml`，升级后可默认存入 **Windows Credential Manager（`keyring` crate）**，导出/分享配置时绝不意外泄漏 Key（同时保留便携模式兼容）。


6. **工程分发与多平台演进**
   - **Tauri 自动增量更新**：接入 `tauri-plugin-updater` + GitHub Releases，发布修复抖音采集或 Prompt 调优时用户一键应用内更新，不再每次重新下载 230 MB 安装包。
   - **天然跨平台**：同一套 Tauri v2 + Vue 3 + Rust 代码可同时产出 Windows (`.exe`/`.msi`)、macOS (`.dmg`)、Linux (`.AppImage`/`.deb`) 安装包，无需手工维护 `installer/douyin-agent.iss` 和 `scripts/build_installer.py`。
   - **多聊天软件扩展**：借助既有的 ChatLab JSONL 契约，在 UI 的「导入与同步」页做成可插拔数据源（抖音 / 微信导出 / QQ 导出 / 通用 ChatLab），平滑扩展产品边界。

---

## Proposed Changes

下文按 **推荐的路线 A（Tauri v2 + Vue 3 + Rust Core + 采集 Sidecar）** 给出清晰的目录规划、核心接口契约与分阶段实施步骤（若你选择路线 B，Phase 1 将先落地 `server/api.py` 过渡层，前端目录与代码完全复用）。

### 项目目标目录结构

```text
douyin_Agent/
├── src-tauri/                     # [NEW] Rust 桌面外壳 + 核心后端引擎（Cargo Workspace）
│   ├── Cargo.toml
│   ├── tauri.conf.json
│   ├── crates/
│   │   ├── douyin-core/           # [NEW] 纯 Rust 核心库（CLI 与 Tauri 共用，便于单元测试）
│   │   │   ├── src/
│   │   │   │   ├── db.rs          # SQLite 连接、WAL、Schema 与迁移（兼容现有 app.db）
│   │   │   │   ├── config.rs      # config.yaml 与 Paths 解析（兼容 DOUYIN_AGENT_DATA_DIR）
│   │   │   │   ├── etl.rs         # 消息清洗、ShareInfo 解析、时间戳规范化
│   │   │   │   ├── loader.rs      # ChatLab JSONL 流式导入与增量去重
│   │   │   │   ├── chunker.rs     # 对话切块、表情合并、内容哈希 ID
│   │   │   │   ├── textutil.rs    # jieba-rs 分词、停用词、FTS5 查询构建
│   │   │   │   ├── index.rs       # SIMD VectorStore + FTS5 KeywordStore
│   │   │   │   ├── embedder.rs    # ort (INT8 bge-small-zh / DirectML) + OpenAI Embedding API
│   │   │   │   ├── retriever.rs   # 混合检索 + RRF + 上下文追问 + 时间/联系人过滤
│   │   │   │   ├── masking.rs     # 持久化脱敏器 + 流式 StreamUnmasker
│   │   │   │   ├── skills.rs      # prompts/skills/*.md & data/skills/*.md 解析与触发路由
│   │   │   │   ├── llm.rs         # reqwest OpenAI 兼容客户端（流式 SSE + 参数自动降级）
│   │   │   │   ├── agent.rs       # RAG 问答流式编排 + 按我的语气回复
│   │   │   │   ├── stats.rs       # 精确统计指标 + 统计卡片生成
│   │   │   │   ├── profiler.rs    # Map-Reduce 画像生成与窗口摘要缓存
│   │   │   │   ├── video_topics.rs# 分享视频主题并发归类
│   │   │   │   ├── report.rs      # 离线单文件 HTML 年度报告生成
│   │   │   │   └── collector.rs   # 采集 Sidecar 进程管理、@@ 事件流解析、优雅取消
│   │   └── douyin-cli/            # [NEW] 可选 Rust CLI（替代 Python Typer，共用 douyin-core）
│   └── src/
│       ├── main.rs                # Tauri v2 入口、窗口与系统托盘
│       ├── commands/              # Tauri IPC Commands（按页面拆分：setup/sync/memory/chat/tasks）
│       └── state.rs               # 全局共享状态（VectorCache、Embedder、TaskManager）
├── frontend/                      # [NEW] Vue 3 + TypeScript + Vite 前端
│   ├── package.json
│   ├── vite.config.ts
│   ├── tsconfig.json
│   └── src/
│       ├── main.ts
│       ├── router/index.ts        # 4 大主路由：setup / sync / memory / chat
│       ├── api/bridge.ts          # 统一通信抽象层（支持 Tauri invoke/Channel 或 HTTP/SSE）
│       ├── stores/                # Pinia：app / config / tasks / chat / memory
│       ├── components/            # TaskBanner、CitationDrawer、MarkdownStream、ECharts 封装
│       └── views/
│           ├── SetupView.vue      # 初始配置（厂商预设、拉取模型、测试连接、隐私与本地模型）
│           ├── SyncView.vue       # 扫码/Cookie 登录、会话勾选、增量采集、文件拖拽导入、建库维护
│           ├── MemoryView.vue     # 概览仪表盘、交互式图表、画像编辑器、年度报告预览、数据管理
│           └── ChatView.vue       # 多会话流式对话、一键分析卡片、技能面板、语气回复、原文抽屉
├── core/collector/                # [KEEP -> SLIM] Phase 1-2 保留采集子进程（剥离非采集依赖）
├── prompts/                       # [KEEP] Prompt 模板与内置回答技能完全复用
└── data/                          # [KEEP] 用户本地数据目录，100% 原地兼容
```

---

### Component 1: Vue 3 + TypeScript 前端层（UI 体验重构）

#### [NEW] `frontend/src/api/bridge.ts`
封装前后端通信契约，使前端组件与底层传输（Tauri IPC / 本地 HTTP）解耦，方便前端独立开发和自动化测试：

```ts
export interface AskRequest {
  sessionId: string
  question: string
  contacts?: string[]
  sinceTs?: number | null
  untilTs?: number | null
}

export type StreamEvent =
  | { type: 'meta'; sources: ChunkHit[]; skills: string[]; note?: string }
  | { type: 'delta'; text: string }
  | { type: 'done'; messageId: string }
  | { type: 'error'; message: string }

export interface AppBridge {
  getOverview(): Promise<OverviewData>
  getConfig(): Promise<AppConfig>
  saveConfig(cfg: AppConfig): Promise<void>
  testLlmConnection(cfg: LlmConfig): Promise<ConnectionTestResult>
  getStats(year: number | null): Promise<StatsData>
  askStream(req: AskRequest, onEvent: (ev: StreamEvent) => void): Promise<() => void>
  getChunkContext(chunkId: string, before?: number, after?: number): Promise<ContextMessages>
  startTask(req: TaskStartRequest, onProgress: (ev: TaskProgressEvent) => void): Promise<string>
  cancelTask(taskId: string): Promise<void>
}
```

#### [NEW] `frontend/src/views/ChatView.vue` & `MemoryView.vue` 核心 UI 升级点
- **ChatView**：
  - 左侧可折叠历史对话列表 + 右侧主对话流 + 可滑出的「原文出处抽屉」。
  - 流式 Markdown 采用增量渲染（`markdown-it` + 防抖/RAF 批更新），把 `[1]`、`[2]` 渲染为可点击内联引用胶囊，悬停预览发送者与时间，点击在抽屉展示该聊天块前后 20 条真实上下文。
  - 顶部筛选栏（联系人多选搜索、时间范围、回答技能开关 Popover）实时生效，**零页面刷新**。
- **MemoryView**：
  - 顶部 KPI 瓷砖 + 6 个无刷新 Tab（聊天概览 / 关系温度 / 分享视频 / 表达方式 / AI 眼中的你 / 年度报告）。
  - 用 **ECharts** 实现堆叠月度柱图、7×24 交互式热力图（支持 hover 详细数值与点击下钻）、关系排行横向柱图；复用当前 [charts.py](core/charts.py) 已通过色弱校验的双色色板（`#2a78d6` / `#eb6834` 与单色蓝阶梯），原生支持浅色/暗黑一键切换。
  - 「AI 眼中的你」提供分屏 Markdown 预览/编辑、Token 费用预估与实时流式生成进度。

---

### Component 2: Rust 核心引擎（`douyin-core`）

#### [NEW] `src-tauri/crates/douyin-core/src/index.rs`
替代原 [index.py](core/index.py)，移除 56 MB 的 `numpy` 依赖，采用扁平连续内存 `Vec<f32>` + 显式向量化点积，按 `meta.vectors_version` 自动缓存失效：

```rust
pub struct VectorCache {
    version: String,
    dim: usize,
    ids: Vec<String>,
    /// 连续存储 N * dim 个已 L2 归一化的 f32，最大化 CPU L1/L2 Cache 命中与自动 SIMD
    data: Vec<f32>,
}

impl VectorCache {
    pub fn search(
        &self,
        query: &[f32],
        k: usize,
        allowed: Option<&HashSet<String>>,
    ) -> Vec<(String, f32)> {
        if self.ids.is_empty() || k == 0 || query.len() != self.dim {
            return vec![];
        }
        let q = l2_normalize(query);
        let mut heap: BinaryHeap<ScoredIdx> = BinaryHeap::with_capacity(k + 1);
        for (idx, chunk_vec) in self.data.chunks_exact(self.dim).enumerate() {
            if let Some(allow) = allowed {
                if !allow.contains(&self.ids[idx]) {
                    continue;
                }
            }
            let score = dot_product(chunk_vec, &q);
            // 维护大小为 k 的最小堆，O(N log k) 无需全排序
            push_top_k(&mut heap, idx, score, k);
        }
        drain_descending(heap, &self.ids)
    }
}
```

#### [NEW] `src-tauri/crates/douyin-core/src/embedder.rs`
替代原 [embedder.py](core/embedder.py)：
- 默认使用 `ort` + `tokenizers`（均为 Rust 原生生态）加载 **INT8 量化版 `bge-small-zh-v1.5`**（约 24 MB），保留按文本长度排序分批策略以减少 padding 计算。
- 向量维度保持 **512 维**（与原 FP32 模型完全一致），`meta.embedding_model` 写入版本标识，老库可平滑触发增量/全量重算或直接兼容。
- Windows 平台支持检测并优先启用 `DirectMLExecutionProvider`，失败时无感回退多线程 CPU 推理。

#### [NEW] `src-tauri/crates/douyin-core/src/tasks.rs`
替代原 [tasks.py](core/tasks.py)：
- 纯 Rust 任务（建库、导入、统计、画像、报告）直接在 `tokio` 异步运行时内运行，使用 `CancellationToken` 毫秒级取消，通过 Tauri `Channel<TaskProgressEvent>` 实时推送进度与日志，不再反复读写磁盘日志。
- 采集类任务（调用外部 Collector Sidecar）保留「写入 `.cancel` 优雅停机 + 超时强杀进程树」的安全机制，防止全量采集半途硬杀导致丢历史消息。

---

### Component 3: 采集层解耦与分步瘦身

#### Phase 1–2（低风险保稳定）
- **保留** `core/collector/` 与 `core/collector/upstream/`，剥离一个专用的精简采集依赖清单（仅含 `playwright`、`httpx`、`cryptography`、`certifi`、`truststore`，剔除 `streamlit`、`fastembed`、`onnxruntime`、`numpy`、`jieba`、`openai`、`pydantic`、`pillow`、`typer`）。
- Rust 侧 `collector.rs` 复用现有的 `@@` JSON 事件协议与 [errors.py](core/collector/errors.py) 报错翻译逻辑，UI 层完全无感。

#### Phase 3（彻底轻量化 Spike 与替换）
- **Spike 验证**：用 Rust `chromiumoxide`（直接通过 CDP WebSocket 控制 Windows 系统 Edge，约 2 MB）或 Tauri WebView2 子窗口验证抖音扫码登录 + 页面内 `fetchBatch` 注入。
- 验证通过后，将 [web_scraper.py](core/collector/upstream/extractor/web_scraper.py) 中的 Protobuf 解码（`prost`）、AES-GCM 合并转发解密（`aes-gcm` crate）与导出逻辑迁入 Rust，彻底移除 Python 运行时与 165 MB Playwright！

---

### 分阶段实施路线（以推荐路线 A 为例）

| 阶段 | 核心交付 | 可验收里程碑 | 预估工作量（1 人全职） |
|---|---|---|---:|
| **Stage 0: 脚手架与架构验证** | 初始化 Tauri v2 + Vue 3 + TS + Rust Workspace；验证 `rusqlite` 读取现有真实 `app.db` + `ort` INT8 推理精度对比 | 跑通 `app.db` 只读校验；INT8 vs FP32 检索评测 Recall 差异 < 1% | 2–3 天 |
| **Stage 1: Rust 核心引擎 (`douyin-core`)** | 迁移 `config/db/etl/loader/chunker/textutil/index/embedder/retriever/stats/masking/skills/llm/agent/profiler/report` | Rust 单元测试 + 与原 Python 全部 `tests/fixtures` 黄金数据对比 100% 一致 | 8–12 天 |
| **Stage 2: Vue 3 现代前端 + Tauri 集成** | 实现 Setup / Sync / Memory / Chat 四大页面、引用原文抽屉、ECharts 交互图表、实时任务流、系统托盘与浅/深主题 | 全部 UI 主流程端到端可用；冷启动 < 0.5s；无缝接入旧版 `data/` 目录 | 8–10 天 |
| **Stage 3: 打包分发与兼容清理** | Tauri NSIS 安装包构建 + 精简采集 Sidecar 集成 + GitHub Actions CI (`windows-latest` + `ubuntu-latest`) | 在纯净 Windows 虚拟机实测安装 → 扫码采集 → 建库 → 问答 → 卸载（保留数据） | 3–4 天 |
| **Stage 4（可选）: 采集器去 Python 化** | CDP 直连 Edge / WebView2 采集器 Spike 与替换 | 彻底移除 Python 与 Playwright，安装包降至 **~30–40 MB** | 5–8 天 |

---

## Verification Plan

### 1. Automated Tests（自动化一致性与回归验证）

- **Rust 核心逻辑单测与集成测试**：
  - 将现有 Python 测试套件（[test_etl.py](https://github.com/cin330/douyin_Agent/blob/a75a5ba1af88a1a45cc1cc9a6fc4af8f24123082/tests/test_etl.py)、[test_loader.py](https://github.com/cin330/douyin_Agent/blob/a75a5ba1af88a1a45cc1cc9a6fc4af8f24123082/tests/test_loader.py)、[test_masking.py](https://github.com/cin330/douyin_Agent/blob/a75a5ba1af88a1a45cc1cc9a6fc4af8f24123082/tests/test_masking.py)、[test_rag.py](https://github.com/cin330/douyin_Agent/blob/a75a5ba1af88a1a45cc1cc9a6fc4af8f24123082/tests/test_rag.py)、[test_skills.py](https://github.com/cin330/douyin_Agent/blob/a75a5ba1af88a1a45cc1cc9a6fc4af8f24123082/tests/test_skills.py)、[test_providers.py](https://github.com/cin330/douyin_Agent/blob/a75a5ba1af88a1a45cc1cc9a6fc4af8f24123082/tests/test_providers.py)、[test_chatlog.py](https://github.com/cin330/douyin_Agent/blob/a75a5ba1af88a1a45cc1cc9a6fc4af8f24123082/tests/test_chatlog.py)）的核心断言移植为 Rust `cargo test` 套件。
  - 命令：`cargo test --workspace`
- **Python ↔ Rust 黄金一致性对拍测试（Parity Test）**：
  - 使用 [fake_chat.py](https://github.com/cin330/douyin_Agent/blob/a75a5ba1af88a1a45cc1cc9a6fc4af8f24123082/tests/fixtures/fake_chat.py) 生成同一份虚构 ChatLab JSONL，分别用旧 Python 引擎与新 Rust 引擎执行 `import`、`build`、`stats`，逐字段断言 `messages`、`chunks`、统计 JSON、脱敏占位符完全一致。
- **检索质量评测（INT8 vs FP32）**：
  - 使用现有 [eval_retrieval.py](scripts/eval_retrieval.py) 评估集对比原 `fastembed FP32` 与新 `Rust ort INT8` 的 Top-8 召回率与 MRR，确保召回质量不退化。
- **前端类型检查与组件测试**：
  - 命令：`cd frontend && pnpm type-check && pnpm test:unit && pnpm build`
- **性能与体积基准（Benchmark）**：
  - 记录并对比以下量化指标：安装包大小、解压后大小、冷启动时间、空闲/峰值内存、1 万条消息导入+切块+统计耗时、3.9k 块向量化耗时、单次混合检索延迟。

### 2. Manual Verification（手工实机验收）

1. **老数据原地升级验证**：将现有 `data/` 目录（含 `app.db`、`config.yaml`、`my_profile.md`、`raw_jsonl/`）直接交给新版 Tauri 应用打开，验证统计数据、画像、历史问答和检索无需重建即可正常使用。
2. **完整新手流程实测（Windows 11 洁净环境）**：
   - 双击安装包（含中文和空格路径）→ 启动主窗口（验证 < 1 秒打开、无命令行黑框、无 VC++ DLL 缺失报错）。
   - 初始配置（测试厂商预设、自动拉取模型列表、测试连接、保存）。
   - 导出与同步（扫码登录 / Cookie 导入 → 刷新会话 → 勾选含逗号群名 → 采集并建库 → 中途点击「取消」验证优雅停机不丢数据）。
   - 我的记忆库（切换年份秒级响应、热力图与柱图交互、深浅主题切换、编辑并保存画像、预览与导出年度报告）。
   - 智能对话（流式打字机无闪烁、点击 `[1]` 打开原文上下文抽屉、追问上下文保持、切换回答技能、按我的语气回复、重启应用后历史对话保留）。
3. **隐私红线核查**：确认测试代码、日志、仓库提交中绝不包含任何真实聊天数据或 API Key。
