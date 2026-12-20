# Phase 3 制作与验收文档 · 让记忆保留时间与出处

> 对应路线图：[`docs/upgrade-roadmap-v2.md`](upgrade-roadmap-v2.md) · Phase 3  
> 合并提交：`136b591`（PR #3，GitHub Actions CI 5/5 全绿，Run `50588874290`）

## 1. 阶段目标与交付总览

Phase 3 围绕「让记忆保留时间感与可追溯出处」完成了四项核心能力，全部坚持本地优先、隐私脱敏与人工可审计原则：

1. **跨年度时间感知检索**
   - 位置：`src-tauri/crates/douyin-core/src/retriever.rs`
   - 强化 `extract_time_intent`：支持「最近 / 这阵子 / 近期 / 本月」触发 `TimeBias::Recent`，支持「以前 / 原来 / 当初 / 刚认识」在非跨时期对比场景下触发 `TimeBias::Earliest`，跨时期对比问句仍不施加单一年度硬过滤。
   - 升级 `search_enhanced` 排序偏置：`TimeBias::Recent` 采用 90 天半衰期尺度的指数时间衰减 `(-age_days / 90.0).exp()`，`TimeBias::Earliest` 偏向早期记录。

2. **承诺、约定与种草清单（`memory_items`）及事件摘要（`episodes`）**
   - 数据表：`src-tauri/crates/douyin-core/src/db.rs`
     - `memory_items(id, conv_id, category, summary, quote_msg_id, ts, status)`，在 `(conv_id, quote_msg_id)` 建立唯一索引。
     - `episodes(id, conv_id, contact_name, start_ts, end_ts, msg_count, title, summary, updated_at)`。
   - 核心引擎：`src-tauri/crates/douyin-core/src/memories.rs`
     - `extract_memory_items_rule_based`：规则初筛提取 `promise / plan / wishlist / recommendation`，按 `(conv_id, quote_msg_id)` 幂等去重，重复建库时严格保留用户已标记的 `done / dismissed` 状态。
     - `extract_memory_items_with_router`：可选批量轻量模型提炼（路由至 `LlmTask::CommitmentExtract`，遵循 `Masker` 脱敏，且不在 `.await` 期间持有 SQLite 连接，满足 `Send`）。
     - `build_episodes` / `list_episodes`：按 6 小时静默间隔聚类连续对话，生成可追溯至精确 `start_ts..end_ts` 原话区间的事件摘要。
   - 自动建库集成：`src-tauri/crates/douyin-core/src/build.rs` 在建库第 4 步自动执行规则初筛与事件摘要聚类。

3. **双年度变化报告（`compare_years`）**
   - 位置：`src-tauri/crates/douyin-core/src/memories.rs`
   - 同一范围（全员 / 单人 / 多人圈子）下并列对比两个年份的精确统计指标（消息总量、活跃天数、视频分享、深夜占比）及精确差值（增减量、变化百分比）。
   - 提取各年度代表原话（支持点击回溯上下文），并读取对应年份心象快照；若某年缺少心象快照，返回 `missing_profile_years`，由前端明确提示并在用户手动确认后才触发模型生成。

4. **可审计的记忆卡片（`user_facts`）与非侵入式提议流（`MemorySuggestion`）**
   - 数据表：`user_facts(id, conv_id, content, source_session_id, created_at, enabled)`。
   - 流式事件：`src-tauri/crates/douyin-core/src/agent.rs` 新增 `StreamEvent::MemorySuggestion`，仅在普通问答中检测用户主动补充的背景事实（不干扰 `style_reply`），**绝不未经确认自动落库**。
   - 上下文注入规则：`active_user_facts_for_prompt` 与 `open_memory_items_for_prompt` 仅注入已确认且 `enabled = 1` 的事实卡片与 `status = 'open'` 的待办清单；未确认、停用或删除的事实以及 `done / dismissed` 条目不会进入待办/事实上下文。

### 发送前脱敏与范围隔离

开启「发送前脱敏」后，普通问答会在系统提示词组装完成后统一处理全局和联系人记忆、待办、画像、统计及技能。它们与检索片段、历史对话和本轮问题共用同一套占位符，流式回复在本地还原。原始记忆保留在本机。关闭该设置后，模型会收到未替换的内容。

清单与事实卡片的联系人标签使用展示名，缺少展示名时使用「未命名联系人」，不附加内部会话 ID。普通昵称仍可能出现在模型请求中。选择超过四位联系人时，专属画像和统计仍受数量限制，清单和事实按选择范围查询，保留全局事实，不引入其他联系人的待办。

在 `src-tauri/` 运行 `cargo test --locked -p douyin-core --test integration_tests phase3_`。离线回归测试使用虚构数据和本地模拟模型，检查全员、单人、五人、随手帮回和清单提炼的 HTTP 请求体、开关行为以及本地占位符还原。

## 2. Tauri IPC 契约清单

实现位置：`src-tauri/src/commands/memory.rs`，注册位置：`src-tauri/src/lib.rs`，前端桥接：`frontend/src/api/bridge.ts`、`frontend/src/api/types.ts`、`frontend/src/api/demo.ts`。

| Tauri 命令 | 用途 | 读写属性 |
| --- | --- | --- |
| `list_memory_items` | 按范围、分类、状态查询承诺/约定/种草清单 | 只读 |
| `update_memory_item_status` | 更新条目状态（`open` / `done` / `dismissed`） | 写入 |
| `delete_memory_item` | 删除指定清单条目 | 写入 |
| `extract_memory_items` | 触发规则重新扫描或可选 AI 补充提炼 | 写入 |
| `list_episodes` | 按年份、范围与时间区间列出事件摘要 | 只读 |
| `compare_years` | 计算同范围双年度精确统计差值、快照与代表原话 | 只读 |
| `list_user_facts` | 列出记忆卡片（含可选停用项与来源会话） | 只读 |
| `save_user_fact` | 用户确认后保存或编辑记忆卡片 | 写入 |
| `toggle_user_fact` | 一键启用或停用记忆卡片 | 写入 |
| `delete_user_fact` | 删除记忆卡片 | 写入 |

## 3. 前端界面改动

- **记忆空间 →「清单与对比」标签页**（`frontend/src/components/MemoryTimeline.vue`、`frontend/src/views/MemoryView.vue`）：
  - 承诺/约定/种草清单：分类/状态筛选、原话上下文抽屉、完成/忽略/恢复/删除操作、规则扫描与 AI 补充提炼入口。
  - 事件摘要：按当前范围展示聚类事件，点击直达对应时段原话。
  - 双年度变化报告：双年份选择器、精确差值卡片、代表原话跳转、年份心象快照并列预览与缺失快照的显式确认生成按钮。
- **栖语 AI 对话页**（`frontend/src/stores/chat.ts`、`frontend/src/views/ChatView.vue`）：
  - 消费 `memorySuggestion` 流式事件，在回答下方展示可编辑的轻量确认卡（「确认记住」/「忽略」）。
  - 顶部新增「记忆卡片」管理弹窗，查看来源会话并支持新增、编辑、启停开关与删除。

## 4. 验证与 CI 验收记录

- **本地检查**：
  - `uv run ruff check .`：通过。
  - `uv run python scripts/privacy_check.py`：通过（无真实密钥、Cookie、手机号或视频 ID 泄漏）。
  - `frontend`：`pnpm type-check` 0 错误、`pnpm test:unit` 35/35 通过、`pnpm build` 成功。
- **GitHub Actions CI（PR #3 · Run `50588874290` · 5/5 绿灯）**：
  - `Rust 内核、Tauri 构建与跨语言对拍 (ubuntu-latest)`：通过（含 `douyin-core` 单元测试、Phase 3 端到端集成测试、`ipc_contract_tests`、Release CLI 构建与 Python↔Rust Stage 0/Stage 1 黄金对拍）。
  - `Rust 内核、Tauri 构建与跨语言对拍 (windows-latest)`：通过。
  - `Vue 3 前端检查与构建`：通过。
  - `Python 基线与隐私红线 (ubuntu-latest / windows-latest)`：全部通过。
