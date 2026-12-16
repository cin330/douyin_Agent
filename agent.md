# 抖音记忆助手开发指南

本项目把抖音私信导入本地 SQLite，提供检索问答、个人画像和年度报告。主要用户是 Windows 10/11 上的非技术用户。用中文沟通、写注释和界面文案，报错时说明发生了什么、用户下一步可以怎么做。

## 当前状态与升级方向

仓库目前运行 Python + Streamlit 版本。升级按《抖音记忆助手技术栈升级评估与实施计划》推进，以下统一用 Stage 0–4 标记进度。**下一步是 Stage 0**。先检查工作区和已有实现，后续接手时从首个未验收的阶段继续。

- **默认按推荐路线 A 实施**。直接搭建 Tauri v2 + Vue 3 + TypeScript + Rust 核心，跳过 FastAPI 过渡层。迁移期间保留可运行的 Python 版本，供行为对照和回退。
- **本地推理已选 Candle**。目标模型为 `BAAI/bge-small-zh-v1.5`。先验证 CPU 推理、模型格式和检索质量，再评估 INT8。方案中以 `ort`、ONNX INT8 和 DirectML 为前提的示例、体积及速度预测不能直接套用。
- **采集器先保留 Python + Playwright Sidecar**，即由 Rust 按需启动的独立子进程。优先验证方案中的第二条路径，即独立 WebView2 采集窗口。验证通过后再决定是否替换，保留现有采集器作为回退方案。
- **尚待选择**的事项包括 Vue 组件库、Rust CLI 的发布形式及采集器最终实现。先保持业务逻辑独立于组件库、桌面窗口和 CLI。只在决策影响当前交付时向用户确认。

开始前查看 `git status --short` 和相关差异，保留用户已有的修改和删除。当前使用流程见 [README.md](README.md)，`1.md` 是只读草案。旧文档中的阶段编号、测试路径和依赖以工作区实际情况为准。

## 数据和隐私约束

1. **原地兼容旧数据**。Python 使用 `core.config.get_paths()`，Rust 实现相同的路径解析规则，优先尊重 `DOUYIN_AGENT_DATA_DIR`。识别原安装目录下的 `data/`，保留 `app.db`、`config.yaml`、`raw_jsonl/`、`my_profile.md`、`chat_history.json`、`skills/`、`collector/` 和模型缓存。保存配置时保留未识别字段。
2. **先只读，再迁移**。用虚构数据生成旧版库，真实数据兼容性检查须经授权并使用一致性副本。旧库可能启用了 WAL，使用 SQLite 备份接口制作快照。首次打开不得清空索引或强制重建。写入迁移须有备份、版本记录、事务和可验证的回退路径，重复启动不得重复导入。
3. **默认离线验证**。将数据目录指向独立临时目录，用虚构的 ChatLab 数据和模拟模型响应。真实消息、昵称、链接、账号或视频 ID、Cookie、API Key 不得进入样例、提示词示例、日志、截图或提交记录。真实账号采集和外部 API 测试仅在授权范围内执行。
4. **控制外发内容**。遵循 `privacy.masking`，核对远程问答、对话历史、画像、视频归类和远程向量化路径。保留脱敏映射及跨流式分片的占位符还原。计划通过 `keyring` 接入 Windows 凭据管理器，兼容旧配置和便携模式。配置导出不含密钥。

## 分阶段实施与验收

| 阶段 | 要交付的内容 | 通过条件 |
| --- | --- | --- |
| Stage 0 · 验证架构 | 建立 `src-tauri/` Cargo 工作区、`douyin-core` 和 `frontend/`，打通一个只读概览命令。用 Candle 跑通文档和查询两种向量化。 | Vue 能展示旧库统计，数据库内容未变。用同一组虚构问题对照 Python 基线，验证旧向量兼容性，达到下文的检索质量目标。 |
| Stage 1 · 迁移核心 | 按配置与存储、导入清洗、切块检索、统计、问答与画像、报告的顺序迁移。补 Rust 单测和跨语言对照用例。 | 同一输入下，消息、块 ID、统计和脱敏占位符逐字段一致。验证重复导入、建库中断续跑、追问引用和错误恢复。 |
| Stage 2 · 集成桌面端 | 接通四个页面、任务进度与取消、采集子进程、系统托盘、深浅主题和报告预览。 | 配置 → 同步或导入 → 建库 → 检索问答全程可用。重启后保留对话、画像和设置，旧数据无需手工搬迁。 |
| Stage 3 · 打包分发 | 用 Tauri NSIS 打包主程序、模型和精简采集子进程。GitHub Actions 覆盖 Windows 和 Ubuntu。 | 在干净 Windows 环境验证离线安装、旧版升级、重复启动、完整业务流程及卸载保留数据。覆盖中文和空格路径、WebView2 运行时和缺失依赖提示。 |
| Stage 4 · 可选采集替换 | 在隔离窗口验证 WebView2，必要时对比系统 Edge 的 CDP 方案。 | 验证登录、会话列表、增量与全量导出、取消恢复、历史完整性和 JSONL 一致性。记录结果并确认选型后再考虑移除 Python 和 Playwright。 |

每阶段结束时更新进度，说明修改范围、验证证据、遗留问题和下一步。预期性能与实际测量结果分开记录。

主流程稳定后再评估字符级二元和三元索引、时间衰减排序、重排模型、历史问答搜索与 Markdown 导出。应用内更新、macOS/Linux 分发和其他 ChatLab 数据源按需单独排期。

## 模块迁移约定

### Rust 核心与采集

业务逻辑放在 `src-tauri/crates/douyin-core/src/`，保持可独立测试。`src-tauri/src/` 负责窗口、托盘、共享状态与 IPC 命令。可选的 `douyin-cli` 复用同一核心。

| 现有实现 | 迁移时要保留的行为 |
| --- | --- |
| `core/config.py`、`core/db.py` | 使用 `rusqlite` 和 FTS5，兼容原表结构与 `meta`。只读校验与建表、迁移代码分开。 |
| `core/loader.py`、`core/etl.py`、`core/chunker.py` | 保留 ChatLab JSONL 流式导入和 JSON 文件导入。时间戳统一为秒，结合内容识别消息类型。核对私聊归属、坏行计数、增量去重、切块边界和内容哈希。 |
| `core/build.py`、`core/index.py`、`core/retriever.py`、`core/embedder.py` | 用 `jieba-rs` + FTS5 和归一化 f32 向量做混合检索，按 RRF 合并，保留联系人、时间过滤及追问上下文。向量变更同步更新 `meta.vectors_version`，使缓存失效。 |
| `core/llm.py`、`core/providers.py`、`core/agent.py`、`core/skills.py` | 用 `reqwest` 处理 OpenAI 兼容请求和 SSE，保留可选参数降级、引用编号、技能开关及按用户语气回复。复用 `prompts/`，保留 `data/skills/` 同名覆盖规则。 |
| `core/stats.py`、`core/profiler.py`、`core/video_topics.py`、`core/report.py` | 数字由代码精确计算，个人事实以画像或聊天片段为依据。保留画像窗口摘要缓存、视频主题归类和可独立离线打开的 HTML 年度报告。 |

**向量兼容性**需单独验证。核对分词器、查询前缀、截断、池化、归一化及 `meta.embedding_model`。即使同为 512 维，也要测试新查询向量检索旧文档向量的效果。无法兼容时保留旧索引，说明原因和重建成本，另建索引验证后再切换。

**采集边界**以 ChatLab v0.0.2 JSONL 为准。分析层不读采集器的 `chat.db`。Rust 适配层参照 `core/collector/runner.py` 启动 `worker.py`，解析 `@@` JSON 事件，保留中文错误提示和含逗号的会话名。取消时先通过 `DOUYIN_AGENT_CANCEL_FILE` 指定的文件通知子进程，让它合并旧消息并关闭浏览器，超时后再按现有策略处理进程树。

改采集或导入前先看 [数据格式笔记](docs/spike-notes.md)。优先在适配层修改，必要的上游补丁记录到 [UPSTREAM.md](core/collector/upstream/UPSTREAM.md)。精简依赖只针对采集子进程的打包环境，保留旧版开发环境。

### Vue 前端与任务

使用 Vue 3、TypeScript、Vite 和 Pinia。由 `frontend/src/api/bridge.ts` 统一封装 Tauri `invoke` 和 `Channel`，组件只调用类型明确的接口。Rust 任务用 Tokio 和 `CancellationToken`，进度按任务 ID 推送。问答流按 `meta → delta* → done/error` 处理，取消或切换会话后忽略过期事件。

- **SetupView** 提供厂商预设、模型列表、连接测试、隐私选项和本地模型配置。
- **SyncView** 支持扫码或 Cookie 登录、会话选择、增量同步、拖放导入、建库和取消。显示当前步骤、进度与可操作的中文提示。
- **MemoryView** 用按需加载的 ECharts 展示统计，支持年份筛选、热力图下钻、联系人对比、画像编辑与年度报告预览和导出。
- **ChatView** 支持多会话、流式 Markdown、联系人和时间筛选、技能切换及语气回复。点击引用打开原文抽屉，高亮命中片段并可展开前后各 20 条消息。将旧历史导入 `chat_sessions` 和 `chat_messages` 时保留来源、技能和块 ID，验证重复启动与清空后的行为。

设计时参考 Mobbin、Refero 的页面流程和信息密度，参考 Linear、Raycast 等产品的层级、留白、主题和快捷键提示。Three.js 可用于寻找动效灵感。优先保证流式输出稳定、键盘可用、空状态清楚。保留现有图表蓝橙配色，并检查深浅主题下的可读性。

## 开发与验证命令

### 当前 Python 版本

默认 Python 3.12，支持 3.11 至 3.13。在仓库根目录按需运行，最后两项对应[现有 CI](.github/workflows/ci.yml)。

```bash
uv sync
uv run python scripts/check_env.py
uv run douyin-agent ui
uv run ruff check .
uv run douyin-agent --help
```

- 旧版页面位于 `views/`，由 `app.py` 使用 `st.navigation` 注册。耗时任务走 `core.ui.start_task()`。界面测试可用 `DOUYIN_AGENT_NO_WARMUP=1` 关闭预热。
- 旧版排除了 pandas、pyarrow、altair 和 pydeck。避免 `st.dataframe`、`st.table`、`st.*_chart`、`st.map` 和 `st.write_stream`。`st.write` 只传字符串，流式回答用 `core.ui.stream_markdown()`，图表用 `core.ui.chart()`。
- Python 路径用 `pathlib`，文本读写指定 `encoding="utf-8"`，用 `core.db.session()` 管理连接。Windows 删除数据库前关闭连接。原安装流程见 [Windows 验证清单](docs/windows.md)。

### 新版脚手架就绪后

以下命令以仓库根目录为起点。建立工作区和前端脚本后再接入 CI。

```bash
cargo test --workspace --manifest-path src-tauri/Cargo.toml
pnpm --dir frontend type-check
pnpm --dir frontend test:unit
pnpm --dir frontend build
```

- **一致性**。当前工作区没有旧版 `tests/fixtures/`。新建可复用的虚构样本，让 Python 和 Rust 分别在独立临时目录运行导入、建库和统计。重复导入同一文件，确认消息数不增加。固定模拟模型输出，避免网络和随机性影响结果。
- **检索质量**。按[题目模板](docs/eval-questions.example.yaml)构建固定评测集。[现有脚本](scripts/eval_retrieval.py)只统计 Hit@K。补充相关片段标注、Recall@8 和 MRR 后，对比 Python 基线、Candle 及可用的量化版本。目标是 Recall@8 下降小于 1 个百分点。
- **性能**。记录机器、构建模式、数据规模和重复测量结果。分别报告主程序、模型、采集子进程和完整安装包大小。测量冷启动到首屏可操作时间、空闲与峰值内存、1 万条消息导入与统计、约 3,900 块向量化和混合检索延迟。冷启动目标低于 0.5 秒，统计切换年份目标低于 10 毫秒。

交付前复查差异，列出实际运行的检查及未验证场景。需要提交时使用中文提交信息。
