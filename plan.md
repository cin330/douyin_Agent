# 抖音记忆助手重构工作计划（plan.md）

> 2026-12-16 收尾时的验证结果、复现步骤及未验收风险见 [项目交接文档](docs/handover.md)。下文的阶段快照保留当时的测量口径。

> 本文档综合 [tech_stack_upgrade_plan.md](tech_stack_upgrade_plan.md) 与 [agent.md](agent.md)，用于统筹 **Vue 前端智能体**、**Rust 后端智能体** 以及 **跨端联调、测试验证与打包发布** 的全流程协作。

---

## 1. 已锁定的技术路线与核心约束

- **总体路线（路线 A）**：直接建设 **Tauri v2 + Vue 3 + TypeScript + Rust Core**，跳过 FastAPI 过渡层。迁移期间保留当前可运行的 Python + Streamlit 版本用于行为对照与回退。
- **本地向量推理**：已选定 **Candle**（纯 Rust），目标模型为 `BAAI/bge-small-zh-v1.5`。先验证 CPU 推理、模型格式与旧库向量兼容性，再评估量化方案。*注：原技术方案中以 `ort`、ONNX INT8 和 DirectML 为前提的体积/速度预测不能直接套用，实测结果需单独记录。*
- **采集层策略**：Stage 0–3 保留 `core/collector/` 作为独立 Python + Playwright Sidecar（按 ChatLab v0.0.2 JSONL 契约解耦）；Stage 4 优先验证 **Tauri 独立 WebView2 采集窗口**，确认通过抖音风控后再决定是否去 Python 化。
- **数据原地兼容（硬红线）**：
  - 严格复用 `DOUYIN_AGENT_DATA_DIR` 与原安装目录下 `data/` 的路径解析规则，兼容 `app.db`、`config.yaml`、`raw_jsonl/`、`my_profile.md`、`chat_history.json`、`skills/`、`collector/` 和模型缓存。
  - **先只读，再迁移**：旧库可能开启 WAL，检查时使用 SQLite 备份接口制作一致性副本；首次打开不得清空索引或强制重建；写入迁移必须具备备份、版本记录、事务和回退路径。
  - 保存 `config.yaml` 时保留未识别字段；导出配置不得包含密钥。
- **默认离线与隐私红线**：默认使用独立临时目录 + 纯虚构 ChatLab 样本 + 模拟模型响应。真实聊天、昵称、链接、账号/视频 ID、Cookie、API Key 严禁进入测试代码、样例、日志、截图或 Git 提交。

---

## 2. 当前进度快照与待拍板项

### 当前状态（截至 2026-12-16 21:50）
- **Vue 前端（`frontend/`）**：已完成 Vite + Vue 3 + TS + Pinia 骨架、[bridge.ts](frontend/src/api/bridge.ts)、[types.ts](frontend/src/api/types.ts)、[demo.ts](frontend/src/api/demo.ts)、9 个业务组件与 4 大主页面（`SetupView` / `SyncView` / `MemoryView` / `ChatView`），通过 Windows + Linux `type-check`、`test:unit`（30/30）与 `build`。
- **Rust 后端（`src-tauri/`）**：已完成 `douyin-core`（22 个核心模块 + `keyring` 密钥托管 + `FastCandleBert` CPU 优化）、`douyin-cli`（独立发布 `douyin-agent-rs-windows-x86_64.exe` `14.75 MB`）及 Tauri v2 桌面壳（20 个 IPC 命令、单实例、系统通知、托盘、图标与 NSIS 打包配置）；Ubuntu + Windows 双平台 `desktop` 特性测试与跨语言对拍全绿。
- **跨端测试、打包与 Windows 实机验收（泳道 C）**：GitHub Actions CI（Run `49791977530`）5/5 全绿，Windows NSIS 安装包工作流（Run `49791976448`）已产出 **`抖音记忆助手_0.2.0_x64-setup.exe`（`91.95 MB`）** 与独立 CLI（`14.75 MB`）；已在本机 Windows 11 完成含中文与空格路径安装、离线便携 Sidecar 隔离冒烟、真机冷启动（`1,038 ms`）/ 空闲内存（`87.82 MB`）、单实例防多开、旧版 WAL 库只读哈希 0 变化与卸载保留 `data/` 实测通过；详见 [docs/performance-report.md](docs/performance-report.md) 与 [docs/windows-tauri-acceptance.md](docs/windows-tauri-acceptance.md)。

### 已拍板与待拍板事项
- [x] **Vue UI 样式与组件库策略**：已锁定为 **Tailwind CSS + shadcn-vue（Reka UI）**（按需轻量引入，保留现有浅粉/深黑设计语言与产物体积优势）。
- [x] **Rust CLI（`douyin-cli`）发布形式**：已锁定为 **不打进桌面安装包，仅在 GitHub Releases 单独附带 CLI 二进制（`douyin-agent-rs-windows-x86_64.exe`）并作为 CI 对拍入口**。
- [ ] **Stage 4 采集器最终选型**：待 Stage 4 WebView2 Spike 验证结果出来后再确认是否移除 Python / Playwright。

---

## 3. 角色分工总览

| 泳道 | 负责目录 / 范围 | 核心交付 |
|---|---|---|
| **泳道 A：Vue 前端智能体** | `frontend/` | 4 大页面（Setup / Sync / Memory / Chat）、Pinia 状态管理、ECharts 图表、引用原文抽屉、流式 Markdown、浅/深主题、前端类型检查与单测 |
| **泳道 B：Rust 核心与 Tauri 智能体** | `src-tauri/`（`douyin-core`、可选 `douyin-cli`、Tauri 壳） | SQLite/FTS5 存储、ETL/导入/切块、Candle 向量推理与混合检索、脱敏、LLM/Agent/技能/画像/统计/报告、Tokio 任务调度、Sidecar 适配、桌面托盘与 IPC |
| **泳道 C：跨端协调、测试与发布** | `scripts/`、测试基线、打包环境、`.github/workflows/` | IPC 契约对齐、虚构样本与 Python↔Rust 对拍、Candle 召回评测、精简 Python Sidecar 环境、NSIS 打包、CI/CD、性能基准、Windows 实机验收与隐私核查 |

---

## 4. 前后端 IPC 契约对齐清单（双智能体共用基线）

当前 [frontend/src/api/bridge.ts](frontend/src/api/bridge.ts) 已定义了 **20 个 Tauri IPC 命令**，Rust 侧需优先对齐以下命名与协议，避免联调返工：

### 4.1 已约定命令（20 项）
- **概览与配置**：`get_overview`、`get_config`、`save_config`、`test_llm_connection`、`list_models`
- **统计与内容**：`get_stats`、`get_slot`、`get_profile`、`save_profile`、`get_report`、`export_report`
- **对话与溯源**：`list_sessions`、`delete_session`、`get_chunk_context`、`ask_stream`（通过 `Channel<StreamEvent>` 推送 `meta → delta* → done/error`）
- **采集与任务**：`login`、`list_conversations`、`choose_files`、`start_task`（通过 `Channel<TaskProgressEvent>` 推送）、`cancel_task`
- **桌面事件**：WebView 文件拖放事件（`onDragDropEvent`）

### 4.2 契约对齐与待补齐项
- [ ] **字段命名一致性**：前端 [types.ts](frontend/src/api/types.ts) 使用 `camelCase`（如 `baseUrl`、`hasKey`、`builtAt`、`sessionId`、`chunkId`、`replyInStyle`、`taskId`），Rust 结构体须统一添加 `#[serde(rename_all = "camelCase")]`，并核对 Tauri v2 命令参数名的自动映射规则。
- [ ] **配置与厂商预设**：补充服务商预设列表、本地模型状态/下载配置，并明确 `save_config` 只更新已提交字段、保留 `config.yaml` 中未识别字段。
- [ ] **技能与数据管理接口**：补齐回答技能列表与开关（含 `data/skills/` 同名覆盖规则）、数据清空/重算与隐私安全（`keyring` 状态）相关命令。
- [ ] **取消与竞态规范**：`ask_stream` 在用户取消或切换会话后，前端丢弃过期 `taskId`/`sessionId` 事件，Rust 侧触发 `CancellationToken` 立即中止上游请求与流推送。
- [ ] **错误文案规范**：所有 IPC 错误返回可读中文说明（说清发生了什么 + 下一步怎么做），不在桌面模式静默回退到 demo 假数据。

---

## 5. 分阶段执行与验收计划

### Stage 0 · 架构验证与基准搭建（当前阶段）

**Rust 后端智能体**
- [x] 初始化 `src-tauri/` Cargo Workspace，建立 `crates/douyin-core`、`crates/douyin-cli` 与 Tauri v2 入口。
- [x] 实现路径解析（尊重 `DOUYIN_AGENT_DATA_DIR` 与原安装目录 `data/`）及 `app.db` **只读概览读取**（`get_overview`，只读校验与建表/迁移代码分离）。
- [x] 用 **Candle** 跑通 `BAAI/bge-small-zh-v1.5` 的文档与查询双路径向量化，核对分词器、查询前缀、截断、池化与 L2 归一化，并完成 `FastCandleBert` + `gemm` + `rayon` CPU 加速。

**Vue 前端智能体**
- [x] 完善 `bridge.ts` 对桌面 IPC 与 demo 模式的隔离逻辑，跑通概览信息展示界面。
- [x] 保持 `pnpm --dir frontend type-check` 与 `pnpm --dir frontend build` 通过（Windows + Ubuntu CI 均已通过，单测 30/30）。

**跨端协调与验证**
- [x] 新建纯虚构 ChatLab 样本生成器（[scripts/gen_fake_data.py](scripts/gen_fake_data.py)），用旧版 Python 引擎在临时目录生成标准旧库 `app.db`（WAL 模式）、`config.yaml`、`my_profile.md`、`chat_history.json` 与 10 题评测集。
- [x] 验证 Rust `douyin-agent-rs overview` 只读读取旧版 WAL 库，经 `scripts/parity_check.py run-rust` 校验内容哈希 **0 变化**（待 Tauri 桌面窗口真机启动时再做一次 UI 展示目视复验）。
- [x] 在 [scripts/eval_retrieval.py](scripts/eval_retrieval.py) 与 [docs/eval-questions.example.yaml](docs/eval-questions.example.yaml) 中补充 **Recall@8、MRR** 与基线对比阈值（`--compare` / `--max-recall-drop 0.01`），已完成离线跑通。
- [x] 验证 Candle 新查询向量检索旧版 Python 文档向量的兼容性（[scripts/eval_candle_compat.py](scripts/eval_candle_compat.py)）：
  - 10 组真实文本向量余弦相似度 `0.999999`（最大绝对误差 `0.000285`），`meta.embedding_model` 完全一致，**老用户升级零重建兼容**；
  - 46 块带干扰数据集 10 题评测：Python 基线、跨引擎（Candle 查 Python 旧向量）、纯 Rust Candle 三组全部达到 **Hit@8 `100%` / Recall@8 `95.0%`（下降 `0.0%`，达标 `< 1%`）/ MRR `1.0000`**。
  - ✅ **性能优化完成（已解除预警）**：经 `FastCandleBert`（融合 QKV + `gemm` AVX2/SIMD + 末层 CLS-only 裁剪 + token 预算动态分桶 + LPT 12 线程并行）优化后，3,900 块混合长度实测达 **`194.86 块/s`（`20.01 s`，峰值 `795.48 MB`）**，已反超 Python `fastembed` ONNX（`187.07 块/s` / `20.85 s`）并远超 `100 块/s` 理想目标；详见 [docs/performance-report.md](docs/performance-report.md)。

> **Stage 0 通过条件**：Vue 在 Tauri 窗口中正确展示旧库概览且旧库无写入改动；Candle 向量兼容结论明确且检索质量达标。

---

### Stage 1 · Rust 核心引擎迁移（`douyin-core`）

按依赖顺序推进，每模块配 Rust 单元测试（对应 [agent.md](agent.md) 模块迁移约定）：

**Rust 后端智能体**
- [x] **配置与存储（`config.rs`、`db.rs`）**：`rusqlite` + FTS5 兼容全部既有表（`conversations`、`members`、`messages`、`shared_videos`、`chunks`、`chunk_vectors`、`chunks_fts`、`conv_summaries`、`mask_map`、`meta`）及列迁移；支持 `keyring` 托管 API Key（兼容旧配置明文与便携模式）；新增 `chat_sessions` / `chat_messages` 表并实现 `chat_history.json` 安全迁入（备份、版本记录、事务、回退、幂等不重复导入）。
- [x] **导入与清洗（`etl.rs`、`loader.rs`）**：ChatLab v0.0.2 JSONL 流式导入与 JSON 文件导入；时间戳统一为秒、私聊归属、分享卡片 `ShareInfo` 解析、坏行计数、增量去重。
- [x] **切块、分词与检索（`chunker.rs`、`textutil.rs`、`index.rs`、`embedder.rs`、`retriever.rs`）**：对话切块与内容哈希 ID、`jieba-rs` + FTS5、连续 `Vec<f32>` 归一化向量检索与按 `meta.vectors_version` 缓存失效、RRF 混合召回、联系人/时间过滤、追问上下文与按 chunk 取前后 20 条原文。
- [x] **脱敏与隐私（`masking.rs`）**：持久化 `mask_map` 脱敏与跨流式分片的 `StreamUnmasker`；核对远程问答、对话历史、画像、视频归类和远程向量化外发路径。
- [x] **LLM、技能与 Agent（`providers.py`→`providers.rs`、`llm.rs`、`skills.rs`、`agent.rs`）**：`reqwest` OpenAI 兼容 HTTP/SSE 客户端、可选参数自动降级、复用 `prompts/` 与 `data/skills/` 同名覆盖、引用编号 `[1]`、`meta → delta* → done/error` 流式编排与按用户语气回复。
- [x] **统计、画像与年度报告（`stats.rs`、`profiler.rs`、`video_topics.rs`、`report.rs`）**：精确统计指标与热力图槽位下钻、Map-Reduce 画像生成与窗口摘要缓存、分享视频主题并发归类、零外部依赖独立离线 HTML 年度报告。
- [x] **任务与采集适配（`tasks.rs`、`collector.rs`）**：Tokio 任务管理与 `CancellationToken`；参照 `core/collector/runner.py` 启动 `worker.py`（优先探测打包精简 Sidecar）、解析 `@@` JSON 事件、保留中文报错翻译与含逗号群名、通过 `DOUYIN_AGENT_CANCEL_FILE` 优雅取消（超时再杀进程树）。
- [x] **`douyin-cli`**：复用 `douyin-core` 提供 CLI 入口（含 `parity-prep`、`embed --bench` 压测协议、`search --bench-runs`），用于对拍与自动化基准测试。

**跨端协调与验证**
- [x] **Python ↔ Rust 黄金对拍实跑通过（`uv run python scripts/parity_check.py run-rust`）**：同一份虚构样本在独立临时目录分别跑 Python 与 `douyin-agent-rs`，`conversations / members / messages / shared_videos / mask_map / chunks（含 SHA-1 块 ID）/ masking（含 2 字符流式分片还原）/ stats（全部、2024、2025）` 全部 100% 逐字段一致，且 Rust 重复导入幂等（`added == 0`）。
- [x] 验证边界场景：重复导入不增行（Python & Rust 双端）、建库中断续跑、追问引用与流式脱敏还原（覆盖于 `douyin-core` 集成测试）。
- [x] 跑通 `cargo test --workspace --no-default-features --manifest-path src-tauri/Cargo.toml`（20/20 通过，0 警告）；已补齐图标与桌面插件配置，`desktop` 特性由 CI（Ubuntu/Windows）编译验收。

> **Stage 1 通过条件**：全部核心模块单测通过，Python ↔ Rust 黄金对拍逐字段一致，脱敏与迁移回退均验证通过。

---

### Stage 2 · Vue 3 前端完善与桌面端全链路集成

**Vue 前端智能体**
- [x] **SetupView（初始配置）**：厂商预设、拉取模型列表、连接测试、隐私脱敏与群聊开关、密钥移除确认与本地模型配置。
- [x] **SyncView（导出与同步）**：扫码/Cookie 登录、会话搜索与勾选（兼容含逗号群名）、增量/全量采集、拖放/选择文件导入、建库维护与取消；升级为独立 [TaskBanner.vue](frontend/src/components/TaskBanner.vue)，支持 4 阶段分阶段可用指示、已处理片段/速度/预计剩余时间展示、迷你条收起与错误/中断断点续跑。
- [x] **MemoryView（我的记忆库）**：KPI 概览、年份无刷新切换、按需加载 ECharts（月度堆叠柱图、7×24 可点击下钻热力图、关系排行横向柱图、联系人对比，保留色弱友好的蓝橙双色板并适配浅/深主题）、分享视频与表达方式、「AI 眼中的你」Markdown 预览/编辑与费用预估、年度报告内置预览与导出，底栏展示分阶段索引状态。
- [x] **ChatView（智能对话）**：左侧多会话列表、流式 Markdown 增量渲染、联系人与时间筛选、技能开关、按我的语气回复、可点击 `[1]` 引用胶囊及右侧滑出「原文上下文抽屉」（高亮命中片段并支持向上/向下展开前后 20 条原文），补充后台建库期间非阻塞提示与单条提问错误重试。
- [x] **体验与质量**：浅/深主题切换、空状态与报错引导、键盘可达性；已完成前端单测（28/28），通过 `type-check`、`test:unit`、`build`。

**Rust 后端智能体 & 跨端联调**
- [x] 将 20 个 IPC 命令全部接入真实 `douyin-core` 与 `TaskManager` 状态（通过 `ipc_contract_tests.rs` 校验）。
- [x] 接入单实例防多开、系统托盘、后台任务运行时关窗最小化到托盘与任务完成/失败系统通知（待桌面环境真机目视复验）。
- [ ] 端到端联调完整业务流：配置 → 同步/导入 → 建库 → 记忆库统计/画像/报告 → 流式对话与引用溯源 → 取消任务 → 重启恢复。

> **Stage 2 通过条件**：四大页面与全部后台任务端到端跑通；重启后会话、画像与设置完整保留；旧版 `data/` 无需手工搬迁即可直接使用。

---

### Stage 3 · 打包分发、CI/CD 与 Windows 洁净环境验收

**跨端协调、打包与发布**
- [x] **精简采集 Sidecar 打包清单与脚本**：经全量 AST 审计确认仅依赖 `playwright`、`httpx`、`cryptography`、`certifi`、`truststore`，已建立 [installer/collector-sidecar-requirements.txt](installer/collector-sidecar-requirements.txt) 与 [scripts/build_collector_sidecar.py](scripts/build_collector_sidecar.py)；Linux venv 实测 `271.41 MB`，Windows `--portable` 实测未压缩 **`167.12–168.44 MB`**（ZIP `61.17 MB`，中文空格路径搬家 + 隔离冒烟 `smoke_ok: true`）。
- [x] **Tauri NSIS 安装包配置与资源编排**：已配置 `src-tauri/tauri.conf.json`（图标、`prompts/` + Candle 模型 + 精简采集 Sidecar 目录递归映射、WebView2 静默引导、NSIS `hooks.nsh` 卸载保留 `data/`），已由 Run `49791976448` 实测出包 **`91.95 MB`**。
- [x] **升级 GitHub Actions**：已更新 [.github/workflows/ci.yml](.github/workflows/ci.yml)（Ubuntu + Windows 5/5 全绿）、[.github/workflows/release.yml](.github/workflows/release.yml)（自动构建 Tauri v2 NSIS 安装包、输出组件体积并独立构建 `douyin-cli`）及 [.github/workflows/benchmark.yml](.github/workflows/benchmark.yml)。
- [x] **体积与性能实测记录**：已完成 Linux 多规模压测、Candle 6 组压测、25 题质量回归、混合检索延迟，以及 Windows 11 真实 NSIS 安装包体积、桌面冷启动与空闲内存实测，详见 [docs/performance-report.md](docs/performance-report.md)。
- [ ] **Windows 10/11 洁净虚拟机全链路验收**（对照 [docs/windows-tauri-acceptance.md](docs/windows-tauri-acceptance.md) 与 [scripts/verify_windows_install.ps1](scripts/verify_windows_install.ps1)）：
  - [x] 含中文和空格路径静默安装、无黑框启动、无 VC++ DLL 缺失报错、安装目录内便携 Sidecar 隔离冒烟；
  - [x] 旧版 WAL 虚构库只读打开（内容 SHA-256 哈希 0 变化、`config.yaml` 未知字段保留）；
  - [x] 重复启动单实例防多开（`SINGLE_INSTANCE_OK=True`）、卸载后 `data/` 完好保留（`VerifyUninstall` 通过）；
  - [ ] 洁净无 WebView2 虚拟机验证联网引导与人工目视交互全链路（扫码/真实账号同步、托盘最小化、系统通知与 UI 操作复验）。
- [x] **自动化隐私红线扫描脚本（[scripts/privacy_check.py](scripts/privacy_check.py)）**：已建立并完成当前仓库扫描通过（发布前需再次执行复核）。

> **Stage 3 通过条件**：干净 Windows 环境离线安装 → 完整业务闭环 → 卸载保留数据全部通过，CI 全绿，性能与体积基准留档。

---

### Stage 4 · 采集器去 Python 化预研与替换（可选，主流程稳定后推进）

- [ ] **路径 2 优先 Spike（Tauri 独立 WebView2 采集窗口）**：隔离 `DataDirectory` 加载 `www.douyin.com`，验证扫码登录、读取 `httpOnly` Cookie、JS 注入拉取会话与消息、增量/全量导出、取消恢复、历史完整性与 ChatLab v0.0.2 JSONL 一致性，重点评估**抖音风控对 WebView2 指纹/UA 的接受度**。
- [ ] **路径 1 备选对比（若路径 2 触发风控）**：评估 Rust CDP（`chromiumoxide`）直连系统 Edge。
- [ ] 记录实测报告并人工确认选型；确认稳定后将 Protobuf 解码与 AES-GCM 合并转发解密迁入 Rust，移除 Python 与 Playwright Sidecar，保留验证记录与必要回退手段。

---

## 6. 验证命令与实测基准表

### 标准自动化验证命令（仓库根目录执行）
```bash
# 旧版 Python 基线（迁移期间保持可用）
uv run ruff check .
uv run douyin-agent --help

# 跨端测试、对拍、评测与隐私红线（泳道 C）
uv run python scripts/privacy_check.py
uv run python scripts/parity_check.py run-rust --rust-bin src-tauri/target/release/douyin-agent-rs
uv run python scripts/parity_check.py bench --scale 10000 --rust-bin src-tauri/target/release/douyin-agent-rs
uv run python scripts/prepare_candle_model.py
uv run python scripts/eval_candle_compat.py --bench-chunks 64
uv run python scripts/gen_fake_data.py --out /tmp/dy_fake_check
uv run python scripts/eval_retrieval.py --k 8 --data-dir /tmp/dy_fake_check --offline-embedder
uv run python scripts/build_collector_sidecar.py --out /tmp/dy_sidecar --dry-run

# 新版 Rust & Vue
cargo test --workspace --manifest-path src-tauri/Cargo.toml
pnpm --dir frontend type-check
pnpm --dir frontend test:unit
pnpm --dir frontend build
```

### 体积与性能基准记录（预期与实测分开记录）

| 指标 | 目标 / 预期 | 实测结果（标注机器/构建模式/样本规模，详见 [docs/performance-report.md](docs/performance-report.md)） |
|---|---|---|
| 主程序体积（含 Tauri + Rust） | — | - Windows Tauri 桌面端（`douyin-agent-desktop.exe`，Release）：**`25.39 MB`**<br>- Windows 独立 CLI（`douyin-agent-rs-windows-x86_64.exe`，Release）：**`14.75 MB`**<br>- Linux Release CLI（`douyin-agent-rs`）：**`19.70 MB`** |
| Candle 模型体积 | — | `BAAI/bge-small-zh-v1.5` FP32 实测 `91.81 MB`（`model.safetensors` `91.39 MB` + `tokenizer.json` `0.42 MB` + `config.json`）；量化版待评估 |
| 精简采集 Sidecar 体积 | — | - Windows `--portable`（独立 Python 3.12.14 + 13 包）：安装后未压缩 **`167.12–168.44 MB`**，ZIP 压缩 **`61.17 MB`**（中文+空格路径隔离冒烟 `smoke_ok: true`）<br>- Linux 精简 venv：`271.41 MB`（未压缩，`smoke_ok: true`） |
| 完整 Windows 安装包大小 | 显著低于旧版 ~230 MB（Stage 4 后目标 ~30–40 MB） | **Windows 11 x64 NSIS 实测**：`抖音记忆助手_0.2.0_x64-setup.exe` = **`91.95 MB`**（`96,417,000 bytes`，含预置 Candle 模型与便携采集 Sidecar，较旧版降低 **60%**；安装后目录总占用 `285.74 MB`） |
| 冷启动到首屏可操作 | `< 0.5 s`（目标） | **Windows 11 x64 安装版实测**：首次冷启动至主窗口句柄就绪 **`1,038 ms`**（`1.04 s`，含 WebView2 首次冷初始化；Candle 模型按需懒加载 `171–193 ms`） |
| 空闲 / 建库峰值内存 | 显著低于旧版 ~200 MB / ~700 MB | - **Windows 11 x64 Tauri 桌面主进程空闲工作集实测**：**`87.82 MB`**（较旧版 Streamlit ~200 MB 降低 > 55%）<br>- **Linux x86_64（i9-13900HX）CLI 实测**：3,906 块混合检索峰值 RSS `293.8 MB`；3,900 块 12 线程向量化压测峰值 RSS `795.5 MB`（`mixed`）/ `851.8 MB`（`uniform`） |
| 1 万 / 3 万条消息导入 + 统计耗时 | — | **Linux x86_64 32T（Python 3.12.16 vs Rust Release）**：<br>- **10,021 条 / 3,340 块**：导入 `186.7 → 148.6 ms`（**1.26×**）；切块 `130.8 → 74.7 ms`（**1.75×**）；全量统计 `1,190.4 → 76.7 ms`（**15.53×**）<br>- **30,021 条 / 10,006 块**：导入 `551.4 → 338.9 ms`（**1.63×**）；切块 `383.3 → 104.9 ms`（**3.65×**）；全量统计 `2,324.5 → 228.9 ms`（**10.16×**） |
| 约 3,900 聊天块本地向量化耗时 | 合格 `≤ 78 s`（`≥ 50 块/s`）<br>理想 `≤ 39 s`（`≥ 100 块/s`） | **Linux x86_64（i9-13900HX），seed=`20261216`，`batch_size=16`，预热 2 轮 + 正式 5 轮中位数（含批量写 SQLite）**：<br>- `mixed 64`：Python `496.7 ms`（`128.9 块/s`）vs Rust **`763.7 ms`（`83.8 块/s`，RSS `383.8 MB`）**<br>- `mixed 512`：Python `2,857.5 ms`（`179.2 块/s`）vs Rust **`2,962.0 ms`（`172.9 块/s`，RSS `686.0 MB`）**<br>- **`mixed 3900`**：Python `20.85 s`（`187.1 块/s`）vs Rust **`20.01 s`（`194.9 块/s`，`padding_ratio=1.0019`，RSS `795.5 MB`）** ✅ 反超 Python<br>- **`uniform 3900`**：Python `22.62 s`（`172.4 块/s`）vs Rust **`21.20 s`（`183.9 块/s`，`padding_ratio=1.0000`，RSS `851.8 MB`）** ✅ 反超 Python<br>- **真实端到端 `douyin-agent-rs build`**（3,906 块含切块 + FTS5 + 向量化 + 分批提交）：**`29.19 s`** |
| 统计页切换年份延迟 | `< 10 ms` | **同上环境 5 次均值**：1 万条 Python `352.9 ms` → Rust `46.2 ms`（**7.64×**）；3 万条 Python `942.2 ms` → Rust `125.3 ms`（**7.52×**；前端命中年份缓存后 `< 1 ms`） |
| 单次混合检索延迟 | — | **3,906 向量 + FTS5 + RRF（3 组查询 × 10 次热态中位数）**：<br>- Python ONNX：冷首查 `1,477.2 ms`，热态中位 **`16.9–32.2 ms`**（均值 `25.0 ms`）<br>- Rust Candle：冷首查 **`457.7–615.3 ms`**（**2.4–3.2×**），热态中位 **`15.1–20.2 ms`**（均值 `17.6 ms`，**1.42×**） |
| 检索质量（Recall@8 / MRR） | Recall@8 较 Python 基线下降 `< 1%` | **真实 `BAAI/bge-small-zh-v1.5` 25 题完整集实测（54 块带干扰集）**：<br>- Python 基线：Hit@8 `100%` / Recall@8 `98.0%` / MRR `0.9800`<br>- **Candle 查 Python 旧向量**：Hit@8 `100%` / Recall@8 `98.0%`（`0.0%` 变化）/ MRR `0.9800`（余弦 `0.999999`）<br>- 纯 Rust Candle：Hit@8 `100%` / Recall@8 `98.0%`（`0.0%` 变化）/ MRR `0.9800` |

---

## 7. 主流程稳定后的增强排期（暂不挤占主线）

- **检索与对话质量**：字符级 bigram/trigram 索引（提升昵称/缩写召回）、时间衰减排序、可选轻量 Reranker、历史问答全文搜索、单条回答重新生成、导出 Markdown。
- **工程与产品扩展**：`tauri-plugin-updater` 应用内增量更新、macOS/Linux 安装包构建、多聊天软件数据源扩展（微信导出 / QQ 导出 / 通用 ChatLab）。
