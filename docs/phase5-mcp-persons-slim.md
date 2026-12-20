# Phase 5 · 开放接口、人物合并与桌面包精简制作与验收文档

> 对应路线图：[upgrade-roadmap-v2.md](upgrade-roadmap-v2.md)「Phase 5 · 开放接口、人物合并与桌面包精简」
> 合并记录：PR #4（主分支提交 `8284069`），GitHub Actions CI Run `50592242330` 5/5 全绿（Ubuntu + Windows Rust/Tauri 测试、前端检查构建、Python 基线与跨语言对拍）。

---

## 1. 交付总览

| 子项 | 核心实现位置 | 关键能力与安全/回退取舍 | 自动化验证状态 |
| --- | --- | --- | --- |
| **5.1 本地只读 MCP** | `src-tauri/crates/douyin-core/src/mcp.rs`<br>`src-tauri/crates/douyin-cli/src/main.rs`<br>`src-tauri/crates/douyin-core/src/config.rs` | `douyin-agent-rs mcp` stdio JSON-RPC 2.0，提供 4 个只读工具：`search_memories`、`get_scoped_stats`、`get_profile`、`list_promises`。强制联系人白名单与 `Masker` 脱敏，空白名单不返回数据，禁止回退至全员缓存或 `my_profile.md`。 | ✅ CI 单元测试全通过（白名单拦截、越权拒绝、强制脱敏、零落盘只读） |
| **5.2 ChatLab 多平台适配与人物合并** | `src-tauri/crates/douyin-core/src/db.rs`<br>`src-tauri/crates/douyin-core/src/loader.rs`<br>`src-tauri/crates/douyin-core/src/scopes.rs`<br>`src-tauri/src/commands/memory.rs`<br>`frontend/src/views/MemoryView.vue` 等 | 扩展微信、QQ、Telegram 原生 JSON 与 ChatLab 适配，统一 `<platform>:<raw_id>` 命名空间防冲突；新增 `persons` / `person_conversations` 表与 IPC/界面支持合并、拆分、单人合并视图及原话平台来源标注。 | ✅ Rust 核心单测 + IPC 契约测试 + 前端 46/46 Vitest 全通过 |
| **5.3 原生采集验证框架** | `src-tauri/crates/douyin-core/src/collector.rs`<br>`src-tauri/crates/douyin-cli/src/main.rs` | 引入 `CollectorBackend`（`sidecar` / `webview2_isolated` / `edge_cdp`）、隔离配置目录 `webview2_profile`、6 项真机验收门槛状态与 `validate_chatlab_jsonl` / `compare_chatlab_jsonl_parity` 对拍器及 `collector-check` CLI。**完整保留 Python + Playwright Sidecar 回退。** | ✅ 自动回退与 JSONL 对拍单测通过；真机扫码/风控待 Windows 实测 |
| **5.4 Candle INT8 量化与回退** | `src-tauri/crates/douyin-core/src/embedder.rs`<br>`src-tauri/crates/douyin-cli/src/main.rs` | 支持对称逐通道 INT8 权重加载（`model_int8.safetensors`）、`quantize_fp32_safetensors_to_int8` 量化工具、`evaluate_quantization_compatibility` 旧索引 Recall@K 评测，及缺失/损坏自动回退 FP32；`embed --bench --precision int8` 与 `quantize-embed` CLI 接入。 | ✅ 合成 BERT 量化/兼容/回退单测通过；真实 `bge-small-zh-v1.5` 体积与 Recall@8 待实机记录 |

---

## 2. 子项详细设计与接口契约

### 2.1 本地只读 MCP（`douyin-agent-rs mcp`）

#### 启动方式与白名单配置

```bash
# 方式 A：命令行显式授权会话 ID / 联系人名称 / 跨平台人物 ID（优先于 config.yaml）
douyin-agent-rs mcp --allow-conv-id douyin:1001 --allow-conv-id wechat:1001
douyin-agent-rs mcp --allow-contact 林夏
douyin-agent-rs mcp --allow-person-id person:xxxx

# 方式 B：使用 data/config.yaml 中的 mcp 白名单段
# mcp:
#   allowed_conv_ids:
#     - "douyin:1001"
#   allowed_person_ids:
#     - "person:xxxx"
```

#### 只读工具清单（JSON-RPC 2.0 over stdio）

协议版本 `2024-11-05`，支持 `initialize`、`notifications/initialized`、`ping`、`tools/list`、`tools/call`。日志与错误诊断只写 `stderr`，`stdout` 严格只输出 JSON-RPC 报文。

| 工具名 | 复用内核能力 | 强制安全边界 |
| --- | --- | --- |
| `search_memories` | `retriever::search_enhanced`（混合检索 + 时间意图） | `conv_ids` 必须落在白名单内；命中 `text` 与 `contact` 经 `Masker` 强制脱敏。 |
| `get_scoped_stats` | `stats::compute` | 仅按白名单 `conv_ids` 现场计算，**绝不读取**全员 `meta.stats_card` 缓存；结果字符串强制脱敏。 |
| `get_profile` | `scopes::get_profile_record` | 仅读取白名单对应的 `Single` / `Multi` 快照，**绝不回退**到 `ScopeType::All` 或 `data/my_profile.md`；正文与备注强制脱敏。 |
| `list_promises` | `memories::list_memory_items`（Phase 3） | 仅返回白名单内会话的承诺/约定/种草/推荐条目，摘要与原话强制脱敏。 |

#### 隐私与只读红线
1. **严格只读**：通过 `db::open_readonly` 打开 `app.db`，仅在内存中加载已有 `mask_map`（绝不写库、不新增 `mask_map` 行）。
2. **空白名单零返回**：当 CLI 与 `config.yaml` 均未配置有效白名单（或解析后为空）时，所有工具直接返回 `isError: true` 且不查询任何业务数据。
3. **强制脱敏不可关闭**：即使 `config.yaml` 中 `privacy.masking: false`，MCP 仍强制对所有返回文本执行 `Masker::mask`，绝不调用 `unmask`。
4. **群聊开关一致**：`privacy.include_groups: false` 时，白名单解析会自动剔除群聊会话。

---

### 2.2 ChatLab 多平台适配与人物合并

#### 数据库增量迁移（`db.rs`）

```sql
CREATE TABLE IF NOT EXISTS persons (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    note       TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS person_conversations (
    person_id TEXT NOT NULL,
    conv_id   TEXT NOT NULL,
    PRIMARY KEY (person_id, conv_id)
);
CREATE INDEX IF NOT EXISTS idx_person_conversations_conv
    ON person_conversations(conv_id);
```

#### 多平台适配器（`loader.rs`）
- **平台归一化**：`normalize_platform` 统一映射 `douyin`、`wechat`（兼容 `wx/weixin/微信`）、`qq`（兼容 `tim/ntqq`）、`telegram`（兼容 `tg`）。
- **原生格式支持**：在保留标准 ChatLab v0.0.2 JSONL / JSON 100% 兼容的前提下，新增自动识别：
  - **Telegram Desktop JSON**：支持 `personal_chat` / 群聊、`date_unixtime` / `date`、字符串与富文本数组 `text`、`reply_to_message_id` 引用还原及语音/贴纸/图片/视频媒体类型；
  - **微信 JSON**：支持 `wxid` / `talker`、`StrContent` / `CreateTime` / `msgSvrId`、`is_sender` / `IsSender` / `isSend` 及常见消息类型码；
  - **QQ JSON**：支持 `uin` / `peerUid` / `groupCode`、`senderUin` / `msgId` / `msgSeq` / `elements` 文本与媒体展平。
- **防冲突与幂等**：会话 ID 统一为 `<platform>:<raw_id>`，消息 ID 统一为 `<conv_id>#<pmid>`（或内容哈希）。即便四个平台出现完全相同的数值会话 ID `1001` 与消息 ID `42`，入库后也互不覆盖，重复导入保持 `added == 0`。

#### 人物合并 / 拆分与单人视图保持
- **Tauri IPC**：新增 `list_persons`、`save_person(id?, name, note?, convIds)`、`delete_person(id)`；`get_profile` 与 `save_profile` 新增可选参数 `personId`。
- **单人视图语义**：前端在「记忆空间 · 单人」模式下选择已合并的跨平台人物时，复用 `convIds` 过滤传递该人物名下所有平台会话，同时附带 `activePersonId` / `personId` 保持单人视图（展示聚合双边指标与「我和 `<人物名>`」心象标题）。
- **拆分与溯源**：删除/拆分人物仅移除 `persons` / `person_conversations` 映射，**绝不删除**底层会话或消息；热力图与时间区间原话抽屉（`OriginalList.vue`）按 `conv_id` 还原并展示每条原话所属平台（抖音 / 微信 / QQ / Telegram）。

---

### 2.3 原生采集验证框架（保留 Sidecar 回退）

遵循 [stage4-webview2-spike.md](stage4-webview2-spike.md) 的 Go / No-Go 门槛，**本阶段不移除 Python + Playwright Sidecar**：
- `config.yaml` 新增 `collector.backend`（默认 `"sidecar"`，可选 `"webview2_isolated"` / `"edge_cdp"`）。
- `resolve_collector_backend` 在原生路径未通过 6 项真机门槛前自动安全回退到 `sidecar`，并报告隔离目录 `<data>/collector/webview2_profile`（与 Sidecar `browser_profile` 严格隔离）。
- 新增 `validate_chatlab_jsonl` 与 `compare_chatlab_jsonl_parity`：逐字段对拍 `header.meta`（含带逗号群名）、`member` 数量、`message` 条数/时间戳单调性/正文/`douyinShare.itemId`。
- 新增诊断命令：

```bash
# 查看当前采集后端与 6 项真机门槛状态
douyin-agent-rs collector-check

# 对拍 Sidecar 基准导出与原生候选导出的 ChatLab JSONL
douyin-agent-rs collector-check --baseline sidecar.jsonl --candidate webview2.jsonl
```

---

### 2.4 Candle INT8 量化验证与原精度回退

- 在 `embedder.rs` 中将 `FastCandleBert` 的词表嵌入（`word_embeddings.weight`）与 Encoder 线性层权重抽象为 `Fp32` / `Int8` 双路径，支持读取对称逐通道量化权重 `model_int8.safetensors`（权重以 `U8 = i8 + 128` 存储，附带每行 `F32 .scale`，LayerNorm 与偏置保持 `F32`）。
- **自动回退机制**：当 `embedding.precision = "int8"` 但 `model_int8.safetensors` 缺失、损坏或维度不匹配时，自动无缝回退到 `model.safetensors`（FP32）并记录 `EmbedPrecisionStatus { requested, active, fellBackToFp32, fallbackReason, weightFile, weightBytes }`。
- **量化与压测命令**（兼容 [candle-bench-protocol.md](candle-bench-protocol.md)）：

```bash
# 1. 将本地 FP32 bge-small-zh-v1.5 量化为 model_int8.safetensors，并评测旧 FP32 索引 Recall@8
douyin-agent-rs quantize-embed --eval-file /path/to/bench.jsonl --top-k 8

# 2. 按 Candle 压测协议分别实测 FP32 与 INT8 吞吐、耗时与峰值内存
douyin-agent-rs embed --input-file /path/to/bench.jsonl --batch-size 16 --warmup 2 --runs 5 --bench --precision fp32
douyin-agent-rs embed --input-file /path/to/bench.jsonl --batch-size 16 --warmup 2 --runs 5 --bench --precision int8
```

---

## 3. 自动化验证记录

| 检查项 | 执行环境 | 结果 |
| --- | --- | --- |
| `uv run ruff check .` | 本地 Windows & CI Ubuntu/Windows | ✅ 通过 |
| `uv run python scripts/privacy_check.py` | 本地 Windows & CI Ubuntu/Windows | ✅ 通过（0 敏感泄露） |
| `frontend`: `pnpm type-check` + `pnpm test:unit` + `pnpm build` | 本地 Windows & CI Ubuntu | ✅ 通过（46/46 Vitest 用例全绿） |
| `cargo test --workspace --manifest-path src-tauri/Cargo.toml`（含 `desktop` 特性） | GitHub Actions Ubuntu & Windows (`50592242330`) | ✅ 全通过（含 MCP、多平台导入/人物合并、采集对拍、INT8 量化与回退、IPC 契约） |
| Python ↔ Rust 黄金一致性对拍（Stage 0 只读 + Stage 1 逐字段） | GitHub Actions Ubuntu & Windows (`50592242330`) | ✅ 0 差异通过 |

---

## 4. 真机验收与安装包体积实测记录表（待 Windows 实机补填）

> **重要说明**：路线图中的「模型约 90 MB 降至约 25 MB」「移除约 165 MB 采集依赖」「整包压到 50 MB 级」均为初始估算。**必须分别实测以下 4 项组成后再决定是否移除 Python + Playwright Sidecar，以及评估 50 MB 目标能否与 WebView2 离线安装器同时满足。**

### 4.1 桌面安装包分项体积实测表

| 组成部分 | 初始估算 | 实测未压缩体积 (MB) | 实测安装包/压缩增量 (MB) | 备注 / 采集命令 |
| --- | --- | --- | --- | --- |
| 1. 栖语主程序 + 前端资源（`qiyu.exe` + `prompts/`） | ~15–20 MB | _待实机填写_ | _待实机填写_ | `src-tauri/target/release/` |
| 2a. 嵌入权重 FP32（`BAAI/bge-small-zh-v1.5/model.safetensors`） | ~90 MB | _待实机填写_ | _待实机填写_ | 基线对比项 |
| 2b. 嵌入权重 INT8（`model_int8.safetensors`） | ~25 MB | _待实机填写_ | _待实机填写_ | `douyin-agent-rs quantize-embed` 产出 |
| 3. 采集 Sidecar 依赖（独立 Python 3.12 + Playwright） | ~165 MB（2026-12-16 实测 167.12 MB / ZIP 61.17 MB） | _待实机复测_ | _待实机复测_ | 仅在原生采集通过全部 6 项门槛后才可评估移除 |
| 4. WebView2 离线安装器（`offlineInstaller`） | ~130–170 MB | _待实机填写_ | _待实机填写_ | `src-tauri/tauri.conf.json` 离线包形态增量 |
| **合计 A：在线引导版（INT8 + 去 Sidecar + 在线 WebView2）** | ~50 MB 级 | _待实机填写_ | _待实机填写_ | 评估是否达成 50 MB 目标 |
| **合计 B：完全离线版（INT8 + 离线 WebView2）** | 预计高于 50 MB（受限于 WebView2 离线包本体） | _待实机填写_ | _待实机填写_ | 明确区分「在线轻量版」与「断网完整版」定位 |

### 4.2 `bge-small-zh-v1.5` INT8 实机压测对照表（按 Candle 压测协议）

| 指标 | FP32 基线 | INT8 量化版 | 验收门槛 |
| --- | --- | --- | --- |
| 模型文件体积（MB） | _待实测_ | _待实测_ | 显著下降（目标 ~25 MB） |
| 峰值常驻内存 `peak_rss_mb` | _待实测_ | _待实测_ | 低于 FP32 基线 |
| 中位吞吐 `chunks_per_sec`（3,900 块） | _待实测_ | _待实测_ | 不出现明显劣化 |
| 与 FP32 向量余弦相似度（min / mean） | 1.0000 | _待实测_ | `min >= 0.95` |
| 旧 FP32 索引 `Recall@8` | 1.0000 | _待实测_ | `>= 0.95`（无须强制重建旧索引） |
| 删除/损坏 `model_int8.safetensors` 回退 | N/A | _待实测_ | 自动回退 FP32 且不报错 |

### 4.3 原生采集 Go / No-Go 真机验收清单

1. [ ] 隔离 `data/collector/webview2_profile` 扫码登录并重启应用，登录态持久化不失效且不污染 Sidecar `browser_profile`。
2. [ ] `ICoreWebView2_2::CookieManager` 正确读写 `.douyin.com` `httpOnly` `sessionid`。
3. [ ] 连续 3 天拉取私信会话列表与消息无异常滑块/403/429 风控升级（若触发风控则按 [stage4-webview2-spike.md](stage4-webview2-spike.md) 转评估 `edge_cdp` 或保留 Sidecar）。
4. [ ] 增量/全量导出覆盖文本、语音转写、分享视频卡片与 AES-GCM 合并转发解密。
5. [ ] 采集中途取消不丢历史，重新开始可增量续跑。
6. [ ] 使用 `douyin-agent-rs collector-check --baseline <sidecar.jsonl> --candidate <native.jsonl>` 对拍结果为 `passed: true`（0 差异）。
