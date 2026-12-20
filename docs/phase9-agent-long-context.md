# Phase 9 交付验收说明书：AI Agent 长上下文工程四件套、AI 脱敏分享卡片与拾光自定义导出位置

> 对应规划：`docs/upgrade-roadmap-v3.md` 第 4 节（Phase 9）及用户追加需求「自定义导出拾光的位置」。

---

## 1. 核心交付清单

### 1.1 大工具结果缓存与分段读取（`ResultStore + read_result`）
- 新增模块：[result_store.rs](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/src-tauri/crates/douyin-core/src/ai/result_store.rs)
- 单次问答维护独立内存 `ResultStore`（容量上限 32 条、总字节上限 16 MiB，超限时按 FIFO 淘汰最旧条目），分配短 ID `r1 / r2 ...`；
- 动态预算函数 `compute_result_budget` 按模型上下文窗口 20% 限幅在 `2,000–12,000` 字符（支持通过 `answer.result_budget_chars` 显式覆写）；
- 工具返回结果先经过 `Masker` 脱敏再入库缓存，超预算时自动返回截断预览与元信息提示，引导模型调用本地零副作用只读工具 `read_result(result_id, offset, limit, query)` 分段翻页或按关键词精准定位。

### 1.2 流式断线自动续写（`addContinuation`）
- 改造模块：[llm.rs](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/src-tauri/crates/douyin-core/src/llm.rs)
- 精细化错误分级：`is_retryable_status` 与 `is_insufficient_balance` 严格区分「余额/额度不足（429 含 `insufficient_quota` / `余额不足` 等，绝不重试）」与可重试的瞬时故障（`408` 超时、普通 `429` 限流、`5xx`、流中途网络异常或未收到 `[DONE]` / `finish_reason` 的意外 EOF）；
- 采用指数退避 + 轻量抖动策略（默认最多 3 次重试），重试期间响应 `CancellationToken` 实时取消；
- 若中断前已向前端推送部分正文 `carried`，通过 `build_continuation_messages` 自动追加已生成片段及续写指令，续写时关闭 `tools` 以避免重复触发工具调用，前端无感无缝拼接。

### 1.3 对话历史自动压缩摘要（`Compaction`）
- 新增模块：[compaction.rs](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/src-tauri/crates/douyin-core/src/ai/compaction.rs)，路由新增 `LlmTask::HistoryCompaction`（[router.rs](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/src-tauri/crates/douyin-core/src/ai/router.rs)）
- 引入轻量化 Token 估算 `estimate_tokens`（ASCII 按 `len/4` 向上取整，非 ASCII 字符计 `1`）；
- 当「系统提示 + 检索片段 + 历史对话 + 当前提问」超过预算（`answer.context_budget_tokens`，默认 `12,000`）的 75% 时：
  1. 先裁剪较早轮次的冗长回答，若已回到预算内则零额外模型调用；
  2. 否则将已脱敏的较早历史交由 `LlmTask::HistoryCompaction`（优先 `fast_llm`，缺省回退主模型）压缩为结构化 `<compacted-summary>`（当前探讨的人物与时间范围、已确认事实与结论、尚未解决或待跟进的问题）；
  3. 以较早历史链的 `SHA-256` 为键做线程安全 LRU 缓存（容量 64），避免连续追问重复摘要；
  4. 仅当压缩后字符数严格小于原文 80% 时采纳，失败或不达标时平滑回退到传统滑窗 `trim_history`。

### 1.4 工具渐进披露（`request_tools`）与 AI 回答脱敏分享卡片
- 工具渐进披露（[agent.rs](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/src-tauri/crates/douyin-core/src/agent.rs)）：
  - 默认注入 6 个固定前缀核心工具（`search_memories`、`search_exact_messages`、`expand_chunk_context`、`get_contact_stats`、`read_result`、`request_tools`）；
  - 冷门扩展工具（`get_contact_overview`、`list_contacts`、`compare_years`、`list_memory_items`）按需通过 `request_tools` 解锁并追加在工具列表尾部，保证前缀字节序稳定以保护厂商侧 Prompt Cache 命中率。
- AI 回答脱敏分享卡片：
  - 新增纯前端脱敏与高分 Canvas 渲染引擎 [aiShare.ts](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/frontend/src/aiShare.ts) 与弹框组件 [AgentReplyShareModal.vue](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/frontend/src/components/AgentReplyShareModal.vue)，接入 [ChatView.vue](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/frontend/src/views/ChatView.vue)；
  - 复用 `Masker` 规则（链接/邮箱/身份证/手机号/Luhn 银行卡/微信号）+ 联系人昵称代号替换，支持实时勾选「隐藏提问」「隐藏联系人真实昵称」「脱敏敏感字段」，适配浅/深色弥散毛玻璃卡片样式，一键导出匿名命名（`ai-share-YYYYMMDD-HHMMSS.png`）高清 2x PNG。

### 1.5 自定义导出拾光的位置
- 后端配置与 IPC：
  - `AppConfig` 新增向后兼容配置段 `export.story_dir`（[config.rs](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/src-tauri/crates/douyin-core/src/config.rs)）；
  - 新增桌面 IPC 命令 `choose_directory`、`get_story_export_dir`、`set_story_export_dir`（[sync.rs](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/src-tauri/src/commands/sync.rs)、[memory.rs](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/src-tauri/src/commands/memory.rs)）；
  - `export_story` 支持通过 UTF-8 百分号编码头 `x-story-dir` 或已保存配置写入自定义目录，校验绝对路径且拒绝 `..` 路径穿越；`export_report` 同步接入自定义目录并返回完整保存路径（[story.rs](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/src-tauri/src/story.rs)、[report.rs](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/src-tauri/crates/douyin-core/src/report.rs)）。
- 前端交互：
  - [AnnualStory.vue](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/frontend/src/components/AnnualStory.vue)、[Report.vue](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/frontend/src/components/Report.vue) 与 [AgentReplyShareModal.vue](file:///C:/Users/mytu/orca/workspaces/douyin_Agent/7/frontend/src/components/AgentReplyShareModal.vue) 统一提供当前导出位置展示、「自定义导出位置」文件夹选择与「恢复默认」按钮。

---

## 2. 验证记录

- 前端静态类型检查（`vue-tsc --noEmit`）、单元测试（Vitest 含 `aiShare.test.ts` 与 `desktop.test.ts`）及生产构建（`vite build`）；
- Python 隐私红线扫描（`uv run python scripts/privacy_check.py`）；
- Rust 核心单元测试与集成测试（`result_store`、`compaction`、`llm` 断线续写与余额不足分级、`agent` 渐进工具披露与大结果分页、`story` 自定义目录与中文路径解码、`ipc_contract_tests` 拾光导出目录持久化）及 GitHub Actions 5/5 CI 验证。
