# 栖语后续更新计划 v2

**先修复桌面版的可靠性问题，再让统计、原话和画像共用同一份「联系人范围 × 时间范围」。** 用户在「记忆空间」选中「大学室友 · 2025 年」后，图表、热力图下钻和画像都应只反映这群人在这一年的记录。切换到某个人时，可以进一步查看双方如何互动，并在栖语 AI中使用这段关系的画像。

本文以 2026-12-19 工作区为基线。Phase 0–5 用于安排后续产品迭代，[技术栈迁移计划](../tech_stack_upgrade_plan.md)中的 Stage 编号保持原义。当前桌面联调、旧库对拍和 Windows 安装验收沿用[项目交接文档](handover.md)。下文的新增接口、数据表和指标均为计划，工期为开发粗估，实机验收另记。

## 迭代顺序

| 阶段 | 用户可见的交付 | 依赖 | 估计工作量 |
| --- | --- | --- | --- |
| Phase 0 · 可靠性 | 首次刷新可用，旧聊天安全迁移，问答能结束，支持离线安装 | 优先处理 | 半天 |
| Phase 1 · 统计与画像 | 全员、单人、多人圈子共用筛选器，可查原话、生成和保存年度画像 | Phase 0 | 2–3 天 |
| Phase 2 · 私信互动 | 视频共鸣、连续互动与关系变化、那年今日和渐淡提醒 | Phase 1 的筛选能力 | 2–3 天 |
| Phase 3 · 时间与记忆 | 约定清单、时间感知检索、双年度对比、可管理的事实卡片 | Phase 1 的范围与画像快照 | 4–5 天 |
| Phase 4 · 桌面与分享 | 快捷回复浮窗、全员或双人年度故事、脱敏 PNG | Phase 1–2 | 3–4 天 |
| Phase 5 · 开放与精简 | 本地 MCP、跨平台人物合并、原生采集、INT8 量化 | 各子项按依赖独立排期 | 分批评估 |

## Phase 0 · 修复阻塞项并核验入库状态

| 检查项 | 当前状态 | 完成条件 |
| --- | --- | --- |
| 会话刷新 | [sync.rs](../src-tauri/src/commands/sync.rs) 只合并缓存与本地库 | 用户主动刷新时调用 [worker.py](../core/collector/worker.py) 的 `list --out`，空缓存、空库也能看到会话。失败时保留上次列表并提示重试。 |
| 旧聊天迁移 | [chatlog.rs](../src-tauri/crates/douyin-core/src/chatlog.rs) 已有保存点，但读取或解析失败仍可能标记完成，备份错误被忽略 | 先验证源文件和备份。消息、会话与成功标记在同一事务内提交。损坏 JSON、备份失败、写入中断均可恢复，重启不重复导入。 |
| 流式问答 | [chat.rs](../src-tauri/src/commands/chat.rs) 的工作区改动已加入错误事件兜底，待编译与回归验证 | 每个已受理的请求恰好收到一次 `Done` 或 `Error`。覆盖首个分片前失败、取消、断流、落库失败，界面均能退出等待。 |
| pnpm 版本 | [frontend/package.json](../frontend/package.json) 已锁定 `pnpm@10.34.4`，[CI](../.github/workflows/ci.yml) 和[发布流程](../.github/workflows/release.yml) 已引用该文件 | 核对各作业实际使用的版本，并验证冻结锁文件安装、类型检查、单测与构建。 |
| WebView2 | [Tauri 配置](../src-tauri/tauri.conf.json) 使用 `downloadBootstrapper` | 切换至 `offlineInstaller`，在缺少运行时的干净 Windows 10/11 环境断网安装并启动，记录安装包增量。 |
| 前端任务横幅 | [TaskBanner.vue](../frontend/src/components/TaskBanner.vue) 已由 Git 跟踪 | 入库项已完成。干净检出后随前端构建回归验证。 |

进入 Phase 1 前，用隔离的虚构旧库跑通[交接文档中的验证流程](handover.md)，记录通过项、失败项与待实机验证项。旧库如启用 WAL，使用 SQLite 在线备份接口制作一致性副本。

## Phase 1 · 全员、单人、多人统计与画像

### 1.1 统一筛选与统计口径

在[记忆空间](../frontend/src/views/MemoryView.vue)顶部提供「全员 / 单人 / 多人」选择器、联系人搜索、圈子预设和年份选择。切换范围只读取统计和已有画像，用户点击生成后才启动模型任务。若快速切换，丢弃旧范围的迟到响应，并关闭或重新加载原话抽屉。

| 视图 | 统计重点 | 画像回答的问题 |
| --- | --- | --- |
| 全员 | 总量、活跃天数、月趋势、热力图、联系人排行 | 综合不同人的聊天记录，我有哪些稳定的特点？ |
| 单人 · 我和 TA | 双方消息数与字数占比、发起次数、回复中位数、高频词、共同分享的视频 | TA 是什么样的人？我在 TA 面前是什么样子？我们有哪些默契、分歧和共同回忆？ |
| 多人 · 自定义圈子 | 合并热力图、话题词云、成员互动对比榜 | 我在这群人里扮演什么角色？成员风格和共同兴趣有何异同？ |

**范围约定**

- `conv_ids` 缺省或为 `null` 表示全员。显式空数组表示未选中任何人，返回空结果并禁用生成。非空列表按稳定会话 ID 去重、排序，单个 ID 为单人，多个为多人。同名联系人仍可区分。
- 圈子保存多段会话的组合。平台群聊仍受 `privacy.include_groups` 控制，不能通过预设绕过。单人双边指标只用于一对一会话。
- 时间沿用 [StatsFilter](../src-tauri/crates/douyin-core/src/stats.rs) 的本地自然年和 Unix 秒级闭区间。传入 `year` 时以年份为准，否则使用 `since`、`until`，均缺省时覆盖全时段。统计与原话下钻接受相同的时间条件。
- 首版画像支持全时段和年度快照。自定义日期区间先用于统计与下钻，界面标明画像暂不支持该区间，避免误显示全时段画像。

**Rust 实现**　让 [memory.rs](../src-tauri/src/commands/memory.rs) 透传已有筛选字段，`stats::compute` 与 `stats::slot_messages` 共用筛选逻辑。优先透出 `ContactStat` 已有的双向发起、回复中位数及分享数，再补字数和双方分享过的相同视频。回复样本不足时显示「暂无数据」，保留真实的零秒回复。热力图沿用周一为 0、小时为 0–23 的约定，抽屉注明原话展示条数上限。

### 1.2 圈子、画像与缓存

在 [db.rs](../src-tauri/crates/douyin-core/src/db.rs) 增量迁移，保留旧表及向量索引。圈子成员可编辑，已生成的历史快照保留生成时的范围。

| 表 | 拟用字段 | 用途 |
| --- | --- | --- |
| `contact_groups` | `id`、`name`、`conv_ids_json`、`updated_at` | 保存、重命名、修改、删除常用组合 |
| `profiles` | `id`、`scope_type`、`scope_key`、`conv_ids_json`、`year`、`title`、`content_md`、`manual_notes`、`updated_at` | 按范围和年份读写画像，人工补充独立保留 |

- `scope_type` 取 `all / single / multi`。全员使用固定键，其他范围对规范化的 ID 列表计算哈希。按类型、范围键和年份保证唯一，`year IS NULL` 的全时段记录单独设唯一约束。
- [profiler.rs](../src-tauri/crates/douyin-core/src/profiler.rs) 在切窗前过滤会话和时间。生成估算、聊天窗口、本人发言抽样和统计卡片使用相同条件。按 `conv_id + window_hash` 复用 `conv_summaries`，只提炼缺失或变化的窗口。界面区分窗口缓存命中与最终汇总可能产生的模型费用。
- 全员沿用 [profile_reduce.md](../prompts/profile_reduce.md)，新增 `prompts/profile_pair.md` 和 `prompts/profile_group.md`。三套模板都应区分有原话依据的观察与推测，样本不足时明确说明。
- 兼容旧版 `data/my_profile.md`。全员全时段画像首次读取可回退到旧文件，保存或生成成功后同步镜像。单人、圈子及年度快照不得覆盖该文件。重新生成保留人工补充，镜像失败可重试。
- [agent.rs](../src-tauri/crates/douyin-core/src/agent.rs) 在栖语 AI明确选中某联系人时，组合全员画像与该联系人专属画像。缺失时回退到全员画像，切换联系人后清除上一人的专属上下文。

### 1.3 首轮 IPC 对接清单（草案）

下表按 Rust 参数名描述。前端在 [bridge.ts](../frontend/src/api/bridge.ts) 集中映射命令参数，例如 `conv_ids` 对应 `convIds`。旧调用省略新增参数时保持原行为。

| 命令或任务 | 拟议改动 | Vue 对接 |
| --- | --- | --- |
| `get_stats` | 接收 `year, conv_ids, since, until`，补双边指标 | 同步刷新概览、趋势、热力图、排行和词云 |
| `get_slot` | 接收 `year, weekday, hour, conv_ids, since, until` | 点击热力格时携带当前筛选，展示范围内原话 |
| `get_profile` / `save_profile` | 增加 `conv_ids, year`，保留正文与估算，区分人工备注和更新时间 | 显示快照、空态和生成估算，编辑时绑定原范围 |
| `start_task` 的 `profile` 分支 | 在 [sync.rs](../src-tauri/src/commands/sync.rs) 传递 `conv_ids, year` 到生成任务 | 沿用任务横幅、进度和取消，完成后刷新对应快照 |
| `list_contact_groups` / `save_contact_group` / `delete_contact_group` | 新增预设列表、按 ID 新建或更新、删除 | 多选后保存为圈子，可再次选择和管理 |

**验收样例**　用两位同名联系人 A、B 和一位圈外人 C，构造跨年消息。选择「A + B · 2025」后，消息总量等于两人当年各自总量之和，活跃天数按日期去重，抽屉与画像无 C 或跨年内容。交换选人顺序仍命中同一快照。切到 A 后只展示 A 的双边指标，重启后圈子、快照和备注仍在。重复生成时检查窗口调用次数和旧文件内容。

## Phase 2 · 本地私信互动分析

复用 Phase 1 的会话与时间条件。基于本地消息和已有视频主题计算，缺少主题时归入「未分类」，浏览页面不触发模型调用。

| 功能 | Rust 计算 | Vue 与桌面体验 |
| --- | --- | --- |
| 视频共鸣图谱 | 从 `kind = 'share'` 出发，建议以同会话 30 分钟内另一方的首条消息作为回应。按主题、成员和方向统计发送量、接收量、回应率与延迟 | 展示收发矩阵、兴趣同频指数和「搞笑搭子」「美食同好」等标签，可查看样本数与依据。时间相邻只能说明有回应，无法证明认同。 |
| 关系生命周期 | 按周或月汇总消息量与主动度，识别初识、升温、峰值、平稳、渐淡及转折周 | 点击曲线查看对应周的原话。历史不足时只展示趋势。 |
| 本地火花与陪伴 | 按本地自然日计算双方都有发言的最长连续天数、起止日期，统计 23:00 至次日 03:00 的互动与双向回复延迟 | 展示连续互动榜、深夜陪伴榜和双方回复速度对比，注明本地计算口径，与平台火花标识区分。 |
| 那年今日与渐淡提醒 | 新增 `get_daily_memory_cards()`，查往年同月同日的密集片段及历史高频、最近 N 天未联系的对象 | 记忆卡可回看原话。设置中可开启每日托盘通知，通知隐藏正文，点击定位到对应原话抽屉。 |

**验收**　覆盖连续分享、无人回应、窗口边界、跨午夜、闰日、缺失日期与筛选后空数据。明确同频指数公式、最小样本量和渐淡阈值，再展示标签。关闭通知后不再推送，同一天避免重复提醒。

## Phase 3 · 让记忆保留时间与出处

1. **承诺、约定与种草清单**。新增 `memory_items(id, conv_id, category, summary, quote_msg_id, ts, status)`。类别为 `promise / plan / wishlist / recommendation`，状态为 `open / done / dismissed`。建库时可开启规则初筛和可选的批量模型提取。相同来源去重，用户可查看原话、完成或忽略。相关问答优先引用当前联系人的有效条目。
2. **时间感知检索**。复用 [retriever.rs](../src-tauri/crates/douyin-core/src/retriever.rs) 工作区已有的时间意图解析和排序偏置，验证「最近」「这阵子」「以前」「刚认识」「去年」等问法。近期问题引入时间衰减，历史问题优先召回对应区间。按会话和时间段生成事件摘要（Episode），从摘要可追溯到原话。
3. **双年度变化报告**。全员或单人选择同一范围的两个年份，例如 2024 与 2025。并列展示年度画像、精确统计差值及代表性原话。缺少快照时提示补齐，用户确认后再生成。
4. **可审计的记忆卡片**。新增 `user_facts(id, conv_id, content, source_session_id, created_at, enabled)`，空 `conv_id` 表示全局事实。栖语 AI通过 `MemorySuggestion` 事件提议保存用户主动补充的事实。确认后写入，管理抽屉支持查看来源、新增、编辑、停用和删除。

**验收**　重复建库保留已处理状态。未确认、停用或删除的事实不进入后续问答。用同一批跨年样本对照近期与历史问题的召回结果，检查引用时间、联系人和年度差值。

## Phase 4 · 快捷回复与年度故事

### 随手帮回

Tauri 接入 `tauri-plugin-global-shortcut` 和剪贴板插件，提供无边框置顶窗口 `quick-reply`。用户复制消息后按 `Ctrl+Alt+R` 唤起，仅在唤起时读取剪贴板。支持在设置中自行修改快捷键，冲突时可改键。

根据本地向量相似度和近期活跃度推荐联系人，允许快速切换。结合选中联系人的画像与 `style_reply` 生成 3 条候选。按 1、2、3 或回车将选中内容写回剪贴板并隐藏窗口，发送动作留给用户。沿用模型配置和脱敏设置。

### 年度故事

在现有年度报告基础上，支持「我的年度记忆」和「我和 TA 的年度故事」。Vue 分屏展示年度趋势、视频共鸣、连续互动和代表性片段。提供脱敏预览，昵称替换为代号，头像替换或模糊，原话中的敏感内容同步处理。支持导出单卡 PNG 或整页长图。

**验收**　验证快捷键冲突、空剪贴板、切换联系人、取消和复制。分别导出全员与双人故事，核对预览、导出图片和文件名，检查真实昵称、头像、链接及标识符是否泄露。

## Phase 5 · 开放接口、人物合并与桌面包精简

| 子项 | 实施路径 | 验收与取舍 |
| --- | --- | --- |
| 本地 MCP | 在 [douyin-cli](../src-tauri/crates/douyin-cli/src/main.rs) 增加 `douyin-agent-rs mcp`，通过 stdio JSON-RPC 提供只读的 `search_memories`、`get_scoped_stats`、`get_profile`、`list_promises` | 复用混合检索和 [masking.rs](../src-tauri/crates/douyin-core/src/masking.rs)，强制脱敏。所有工具限定联系人白名单，空白名单不返回数据，禁止用全员缓存绕过范围。清单工具依赖 Phase 3。 |
| ChatLab 人物合并 | 在 [loader.rs](../src-tauri/crates/douyin-core/src/loader.rs) 扩展微信、QQ、Telegram 等适配器。新增 `persons` 和 `person_conversations`，把一个人映射到多个平台会话 | 用户可合并或拆分，保留来源。复用会话列表过滤，另传人物身份以保持单人视图。验证跨平台 ID 冲突、重复导入及原话溯源。 |
| 原生采集 | 在 [collector.rs](../src-tauri/crates/douyin-core/src/collector.rs) 优先验证隔离的 WebView2 子窗口，按需评估 Rust 直连 Edge CDP | 对拍扫码登录、会话列表、增量与全量导出、取消恢复和 ChatLab JSONL 完整性。通过验收并确认回退方案后，再移除 Python 与 Playwright Sidecar。 |
| INT8 量化 | 在 [embedder.rs](../src-tauri/crates/douyin-core/src/embedder.rs) 验证 Candle 加载 `bge-small-zh-v1.5` 量化权重的可行性 | 按 [Candle 压测协议](candle-bench-protocol.md) 对比模型体积、内存、吞吐、Recall@8 和旧索引兼容性。保留原精度回退路径。 |

**体积目标待实测**　模型约 90 MB 降至约 25 MB、移除约 165 MB 的采集依赖、整包压到 50 MB 级均为初始估算。分别记录主程序、权重、采集依赖和包含 WebView2 离线安装器的完整安装包体积，再评估 50 MB 目标能否与离线安装同时满足。

## 协作与交付

每阶段先确定数据结构和事件契约，再并行开发 Rust 与 Vue，最后在 Tauri 桌面端联调。

1. **契约先行**。列出命令参数、可空字段、返回样例、错误与取消语义、旧调用兼容方式。用同一份虚构样例覆盖空数据、单人、多人、全员和跨年场景。
2. **Rust 内核与桌面端**。业务规则、缓存、数据库迁移放在 [douyin-core](../src-tauri/crates/douyin-core/src)，命令与系统集成放在 [Tauri 应用层](../src-tauri/src)。同步更新核心单测和 [IPC 契约测试](../src-tauri/tests/ipc_contract_tests.rs)。
3. **Vue 前端**。同步更新 [types.ts](../frontend/src/api/types.ts)、[bridge.ts](../frontend/src/api/bridge.ts)、[演示数据](../frontend/src/api/demo.ts) 和[桌面桥接测试](../frontend/src/api/desktop.test.ts)，覆盖切换、加载、空态、失败恢复与取消。
4. **桌面验收**。按[项目开发指南](../agent.md)使用隔离数据目录、虚构数据和模拟服务。每阶段记录验证环境、结果、未通过项、回退方式和下一步。真实账号采集、真实数据副本与外部模型调用需单独授权。

**下一次迭代**　先按 Phase 0 表格逐项复现和验证。随后锁定 Phase 1 的范围参数与测试样例，先打通「选人和年份 → 统计 → 原话下钻」，再接入圈子保存、画像快照及栖语 AI。
