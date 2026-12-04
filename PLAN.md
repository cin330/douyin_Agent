# 抖音记忆助手：技术方案与实施计划

> 基于 `1.md` 草案和 douyin-chat-export 源码分析整理。`1.md` 保留原样作为草案，本文件是修订后的执行版本。
> 工期按「1 人全职」估算；业余时间开发大约 ×2～3。

---

## 1. 目标与范围

### 要做到的
1. **新手能上手**：Windows 上解压后双击启动，全程在网页里点按钮完成，不碰命令行。
2. **不只是导出**：把聊天记录建成知识库，AI 能大致了解「我」，并基于原话回答问题、给出出处。
3. **每个人自动建自己的助手**：登录 → 勾选联系人 → 一键采集并建库，整个流程自动化，不需要开发者帮忙。
4. **支持 Windows**：Windows 10/11 是主要目标平台；Linux/macOS 用于开发，能跑即可。

### v1 不做的
图片和视频内容理解、多账号、手机端、云端部署、给别人提供托管服务。

---

## 2. 对 `1.md` 草案的评审

草案的整体方向没问题：统一入口、采集和分析分开、双层记忆、统计由代码计算、4 步向导。下面这些地方需要修正或补充：

| # | 草案内容 | 结论 | 原因与改法 |
|---|---|---|---|
| 1 | 「Cookie 导入模式直接走 HTTP/Protobuf 请求，完全不需要 Chromium，安装包 50MB 以内」 | ❌ **关键错误** | 上游代码**不是**直接发 HTTP 请求。它注释里写明直接调用过不了 secsdk 签名校验，实际是在浏览器页面里发请求，借用页面自身的签名；一对一私聊甚至要截获 SDK 发出的已签名请求。上游的 Cookie 导入也只是把 Cookie 写进浏览器 profile，**导出仍然离不开浏览器**。改法：Windows 上用系统自带的 Edge（Playwright `channel="msedge"`），这样不用下载也不用打包 Chromium。 |
| 2 | Cookie 导入作为首选 | ⚠️ 调整 | `sessionid` 是 httpOnly cookie，`document.cookie` 读不到，新手需要在 F12 的 Application/Network 面板里复制，门槛反而更高。改成**扫码登录为主（在 Edge 里），Cookie 导入作备用**。 |
| 3 | 切块 800～1000 字，重叠 100 字 | ⚠️ 调整 | 本地模型 bge-small-zh 最多只接受 512 token，超长部分会被截断；按字数重叠还会把一句话切成两半。改成**默认约 500 字（可配置），按消息重叠（2 条）**。 |
| 4 | 只用向量检索 | ⚠️ 补充 | 昵称、网络用语、具体数字这类内容，向量检索容易漏掉。加上**关键词检索（jieba + BM25）**，两路结果用 RRF 合并。 |
| 5 | 元数据 `"start_time": "..."` 存字符串 | ⚠️ 调整 | 字符串时间没法做范围过滤。改成存**整数时间戳** `start_ts/end_ts`。 |
| 6 | 脱敏映射表只放在内存里 | ⚠️ 调整 | Embedding 也是外部 API，所以必须**在向量化之前**就脱敏；映射要在整个语料里保持一致（同一个号码始终对应同一个占位符），而且要**持久化存储**，否则以后没法还原原文。另外要说清楚：正则只能识别手机号、邮箱这类有固定格式的信息，**人名、地址和聊天内容本身照样会发出去**。真正保护隐私要靠本地模式（Ollama）。 |
| 7 | 画像只用「本人高频发言抽样」 | ⚠️ 补充 | 只看自己说的话，看不出关系和事件。改成：**先给每个高频联系人写关系摘要，再汇总成总画像**，同时加入本人发言抽样和统计数据；摘要要缓存，重新生成时不用重复付费。 |
| 8 | 路线图从下游 RAG 开始 | ⚠️ 补充 | 最大的风险是「抖音现在还能不能采集、在 Windows 上能不能跑」，这个必须**最先验证**（Phase 0），同时拿到自己的真实数据。用假数据调 RAG 效果，调出来的结论不可靠。 |
| 9 | 「全新电脑 3 分钟跑通全流程」 | ⚠️ 调整 | 首次安装依赖要联网下载，几千条消息做向量化也要时间，3 分钟做不到。改成：首次安装 ≤ 10 分钟，之后启动 ≤ 30 秒。 |
| 10 | 用 Streamlit 做界面 | ✅ 保留 | 但要注意：Streamlit 每次交互都会重新执行整个脚本，**采集、建库这类耗时任务必须放到子进程里跑**，界面定时去读进度。 |
| 11 | 工期合计约 10 天 | ⚠️ 偏乐观 | 画像效果调优和 Windows 兼容性最费时间，实际约 5～6 周（见第 7 节）。 |

---

## 3. 技术栈

| 层 | 选型 | 选它的原因 | 备选 / 以后可换 |
|---|---|---|---|
| 运行时 | **Python 3.12** | 和上游项目同一种语言；所有依赖在 Windows 上都有现成的安装包 | — |
| 依赖管理 | **uv** + `pyproject.toml` + `uv.lock` | 只有一个可执行文件，能自动下载 Python，版本锁定，可以配国内镜像 | pip + venv |
| 浏览器自动化 | **Playwright (Python)** | 沿用上游方案；Windows 上用 `channel="msedge"`，Linux 开发机用 Chrome/Chromium | — |
| 采集逻辑 | 移植并精简 **douyin-chat-export**（MIT 许可） | 已经解决了 IM 接口调用和 protobuf 解析 | 跟进上游更新 |
| 中间格式 | **ChatLab v0.0.2 JSONL** | 上游原生输出，格式开放；采集和分析之间就靠它连接 | — |
| 结构化存储 | **SQLite**（标准库 `sqlite3`） | 不用部署服务，只有一个文件；存消息、统计、摘要缓存、脱敏映射 | — |
| 关键词检索 | **jieba** 分词 + **SQLite FTS5**（`bm25()`） | 中文分词；和主库放在同一个文件里 | rank_bm25（纯内存） |
| 向量库 | **SQLite + numpy**（向量存在 app.db 的 `chunk_vectors` 表） | 个人数据量 numpy 直接算相似度只要几毫秒；比 ChromaDB 少装 277MB；备份和清空只涉及一个文件 | ChromaDB / LanceDB（数据量上几十万块再考虑） |
| Embedding | **本地 fastembed + `BAAI/bge-small-zh-v1.5`**（ONNX，不用装 torch；模型约 90MB，经 hf-mirror 下载） | DeepSeek 没有 Embedding 接口（2026-11 官方文档）；本地计算不用再注册 Key，聊天内容不发给 Embedding 服务商。真实数据 3.9k 块首次约 1.5 分钟、内存约 0.7GB | OpenAI 兼容 embeddings API（如硅基流动 bge-m3），`embedding.provider: api` |
| 大模型 | **`openai` SDK** 调用 OpenAI 兼容接口，默认 DeepSeek `deepseek-flash`（base_url `https://api.deepseek.com`，关闭思考模式） | 同一套代码就能接 DeepSeek、通义、Kimi、智谱等。注意 `deepseek-chat` 等旧模型名已停用 | 本地：Ollama + Qwen |
| 统计与图表 | SQL 计算 + `core/ui.py` 里的 HTML 柱状图 | 统计结果准确，不会像大模型那样编数字；不依赖 pandas | — |
| Web 界面 | **Streamlit**（去掉 pyarrow / pandas / pydeck / altair） | 纯 Python，自带聊天组件。去掉的几个包共 270MB，代价是不能用 `st.write_stream`、表格和图表组件（见 3.1） | Gradio |
| 命令行 | **Typer** | 界面背后的每个功能都能在命令行单独跑，方便测试 | argparse |
| 配置 | **pydantic** + **PyYAML** | 带校验和默认值 | — |
| 测试与规范 | **pytest**、**ruff**、GitHub Actions（ubuntu + **windows-latest**） | 防止 Windows 兼容性被后续改动破坏 | — |
| 分发 | v0.x：`uv.exe` + 源码 + `一键启动.bat`（在线安装）<br>v1.0：CI 构建的离线便携包 | 先能用，再做到不用联网安装 | PyInstaller |

### 3.1 依赖体积控制

| 措施 | 省下 |
|---|---|
| 向量库用 SQLite + numpy，不用 ChromaDB（连带 onnxruntime、kubernetes、grpcio 等） | 277MB |
| 用 uv 的 `override-dependencies` 去掉 Streamlit 带的 pyarrow、pandas、pydeck、altair | 约 270MB |
| **合计**：运行时依赖从 916MB 降到 366MB（另加 Python 解释器约 110MB） | 550MB |
| 之后为本地 Embedding 加上 fastembed（onnxruntime 等） | +110MB，当前合计 450MB |

去掉 Streamlit 那几个包的代价，界面代码必须遵守三条规则（`tests/test_streamlit_rules.py` 自动检查）：
1. 不用 `st.write_stream`；`st.write` 只传字符串。流式输出用 `core.ui.stream_markdown`。
2. 不用 `st.dataframe`、`st.table`、`st.*_chart`、`st.map` 等表格和图表组件。图表用 `core.ui` 里的 HTML 组件。
3. `st.fragment(run_every=...)` 写数字（秒），不写 `"5s"`。

剩下的大头是 playwright（170MB，自带 Node 驱动，采集必需）和 jieba（38MB，中文分词必需）。

---

## 4. 架构与数据流

```
                 一键启动.bat → Streamlit (localhost:8501)
                                   │  界面只是外壳，所有功能都由下面的模块提供
   ┌───────────────────────────────┼──────────────────────────────────┐
   ▼                               ▼                                  ▼
[采集 collector]             [导入 loader]                     [配置 / 数据管理]
 Edge 扫码 / Cookie 导入       拖入已有的 ChatLab JSONL
 勾选会话 → 增量拉取
 （在子进程中运行）
   │                               │
   └──────► data/raw_jsonl/*.jsonl ◄┘      ← 契约：ChatLab v0.0.2
                     │
                     ▼
            [ETL] 清洗 → 识别「我」 → 入库 app.db（消息表）
                     │
         ┌───────────┼─────────────────────┐
         ▼           ▼                     ▼
     [切块+脱敏]   [统计 stats]          [画像 profiler]
     ├→ Embedding API → 向量表           先按联系人写摘要，再汇总
     └→ jieba → FTS5                     → my_profile.md
         │           │                     │
         └───────────┴──────────┬──────────┘
                                ▼
         [问答 agent] 画像 + 统计卡片 + 混合检索片段 → 大模型 → 流式回答 + 出处
```

### 三条架构原则
1. **ChatLab JSONL 是采集和分析之间唯一的接口。** 抖音改版时只需要修采集模块；以后想支持微信、QQ，只要找到能导出 ChatLab 格式的工具就行。
2. **界面只是命令行的外壳。** 所有功能都能用 `douyin-agent <命令>` 单独运行和测试；界面通过子进程调用这些命令，再读取进度。
3. **所有私人数据都放在 `data/` 目录下。** 删掉这个目录就等于清空全部数据（包括 API Key 和登录状态）；整个 `data/` 不提交到 git。

### 存储设计
```
data/
├── config.yaml            # API 配置（草案放在根目录，这里移进 data/，方便一起清空和忽略）
├── browser_profile/       # 浏览器登录状态，等同于账号密码
├── raw_jsonl/             # ChatLab 导出文件
├── app.db                 # SQLite 主库
│   ├── conversations      (id, name, type, msg_count, last_ts)
│   ├── messages           (id, conv_id, sender_id, sender_name, is_me, ts, type, content)
│   ├── chunks             (id, conv_id, start_ts, end_ts, msg_count, text, hash)
│   ├── chunk_vectors      (chunk_id, vec)                  ← float32 归一化向量
│   ├── chunks_fts         FTS5(chunk_id, tokens)           ← jieba 分词后用空格连接
│   ├── conv_summaries     (conv_id, window_hash, summary)  ← 画像摘要缓存
│   ├── mask_map           (placeholder, original)          ← 脱敏映射，持久保存
│   └── meta               (key, value)                     ← embedding 模型名/维度、schema 版本
├── my_profile.md          # 个人画像，用户可以手动修改
└── logs/                  # 运行日志、子进程进度 (task.jsonl)
```
- 换了 embedding 模型或者维度变了，就**强制重建**向量库（启动时检查 `meta`）。
- 建库时对比 `chunks`、`chunk_vectors`、`chunks_fts` 三张表的 id，多的删、缺的补。

### 命令行设计
```
douyin-agent login                 # 扫码登录（Edge）/ --cookie 导入
douyin-agent export [--incremental] [--select]   # 采集并输出 JSONL
douyin-agent import <file.jsonl>   # 导入已有的 JSONL
douyin-agent build [--rebuild]     # 清洗 → 切块 → 脱敏 → 向量化 → 建索引
douyin-agent stats [--contact 名字]
douyin-agent profile [--estimate]  # 生成画像（--estimate 只估算 token 用量）
douyin-agent ask "问题" [--contact 名字] [--since 2024-01-01]
douyin-agent ui                    # 启动 Streamlit
```

---

## 5. 目录结构

```
douyin_Agent/
├── 一键启动.bat / start.sh
├── pyproject.toml  uv.lock  .python-version
├── .streamlit/config.toml         # maxUploadSize 等设置
├── app.py                         # Streamlit 入口
├── views/                         # 4 个页面（不能叫 pages/：会触发 Streamlit 旧式多页面，和 st.navigation 冲突）
│   ├── setup.py  sync.py  memory.py  chat.py
├── core/
│   ├── cli.py                     # Typer 命令行入口
│   ├── config.py                  # pydantic 配置模型
│   ├── db.py                      # app.db 的表结构和读写
│   ├── llm.py                     # OpenAI 兼容客户端（对话 + embedding，带重试和限速）
│   ├── tasks.py                   # 子进程任务运行器（进度写入 task.jsonl）
│   ├── collector/                 # 精简移植自上游
│   │   ├── LICENSE                # 上游的 MIT 许可证
│   │   ├── UPSTREAM.md            # 来源 commit 和改动清单
│   │   ├── login.py  scraper.py  exporter.py
│   ├── loader.py                  # ChatLab JSONL → app.db
│   ├── etl.py                     # 清洗、切块
│   ├── masking.py                 # 脱敏与还原
│   ├── index.py                   # VectorStore(SQLite+numpy) + KeywordStore(FTS5)
│   ├── textutil.py                # jieba 分词、停用词
│   ├── retriever.py               # 混合检索 + RRF + 过滤
│   ├── stats.py                   # 统计指标
│   ├── profiler.py                # 画像生成
│   └── agent.py                   # Prompt 组装、流式输出、引用出处
├── prompts/                       # 所有 prompt 模板（.md），方便调整
├── tests/
│   ├── fixtures/make_fake_chat.py # 假数据生成器（不要提交真实数据）
│   └── test_*.py
├── docs/spike-notes.md            # Phase 0 的验证记录
└── data/                          # 被 .gitignore 忽略
```

---

## 6. 关键设计细节

### 6.1 采集
- 登录：Windows 用 `channel="msedge"`，Linux/macOS 用 `chrome`，都找不到就用 Playwright 自带的 Chromium。用 `sessionid` cookie 是否出现来判断登录成功。
- **Playwright 一律放在子进程里运行**：它在 Windows 上对 asyncio 事件循环有要求，和 Streamlit 放在同一个进程里容易冲突；而且子进程崩了不会把界面带崩。
- 会话列表先拉回来，让用户勾选要采集哪些，默认**只勾私聊**，不勾群聊。
- 限速：会话之间随机间隔 1～3 秒，分页之间也加延迟；遇到风控提示就停下来，告诉用户原因。
- 增量采集：直接用上游的 `--incremental` 逻辑。
- 把技术错误翻译成中文提示，比如「登录已失效，请重新扫码」「抖音页面可能改版，请更新程序」。

### 6.2 清洗规则

| 消息类型 | 处理 |
|---|---|
| 文本 | 保留 |
| 分享视频 | 保留成 `[分享视频] 标题 @作者`，**去掉链接**。这是判断兴趣最直接的依据 |
| 表情 | 保留表情名 `[捂脸]`，只有表情的连续多条压缩成一条 |
| 图片 / 视频 / 语音 | 换成 `[图片]` `[视频 N秒]`；语音有转写文字的话就用转写文字 |
| 系统消息、撤回提示 | 丢弃 |
| 群聊 | 默认不纳入，用户勾选后才处理 |

### 6.3 切块参数（都可以在 config 里改）
- 同一会话里，相邻消息间隔 **> 30 分钟** 就切成新的一段对话。
- 每块上限 **约 400 字**（bge-small-zh 最多 512 token，块头和时间戳也占位置），超出就按消息边界拆开，相邻两块**重叠 2 条消息**。
- 每块开头加一行标题：`[与 小王 的私聊 | 2024-03-01 21:03 ~ 21:40]`，说话人统一写成「我」或对方昵称。
- 元数据：`conv_id, contact, is_group, start_ts(int), end_ts(int), msg_count`。
- 每块的 id 用 `hash(conv_id + 首尾消息 id)` 生成，内容没变就不再调用 embedding。

### 6.4 检索
1. 过滤条件来自界面上选的联系人和时间范围（Phase 7 再改成让大模型从问句里自己解析）。
2. 向量检索取前 20 + FTS5 关键词检索取前 20，两边用同样的过滤条件。
3. 用 RRF（k=60）合并，取前 8 块，再**按时间顺序**排好，拼进上下文。

### 6.5 问答 Prompt 骨架
> **2026-12-04 用户反馈**：回答太依赖检索片段、没有人味，上下文也记不住。改成「底线 + 回答技能」：
> 生活里的具体事实仍然只能来自片段和画像、数字只用统计卡片；常识、建议、带依据的推测可以由模型补。
> 语气和资料用法拆成 `prompts/skills/` 里的技能，按问题挑选（见 CLAUDE.md「回答技能与对话记忆」）。
```
[system]
你是用户的私人记忆助手……像一个认识 TA 很久、记性很好的老朋友。
底线：生活里的具体事实只能来自片段和画像；数字以统计卡片为准；引用片段标 [编号]；占位符原样保留。
# 回答技能
{按问题挑出来的技能：说人话、不只靠记录（每次）；先接住情绪、出主意、讲回忆、聊人和关系、闲聊（按关键词）}
# 用户画像
{my_profile.md}
# 统计卡片
{stats 摘要}

[之前的对话：最近 8 轮，8000 字以内，去掉旧的 [编号]]

[user]
## 聊天片段（检索系统按问题自动找的，不一定都相关）
【片段 1】{chunk}  【片段 2】{chunk} ...（追问时含上一轮引用过的片段；闲聊不检索）
## 问题
{question}
```
界面上，回答下面放一个可折叠区域，按 `[编号]` 显示原话、联系人和日期（脱敏的内容在这里还原）。

### 6.6 个人画像（先分后合，带缓存）
1. **分**：取消息数前 N 位（默认 20）的联系人，按时间窗口分段，每段生成结构化摘要：`{关系推断, 常聊话题, 重要事件(带日期), 我在这段关系中的说话特点}`，结果缓存到 `conv_summaries`。
2. **合**：把所有摘要、统计数据和本人发言的分层抽样（每个时间段取若干条，过滤掉 4 字以下的短句）汇总成 `my_profile.md`，固定分成这几节：基本信息 / 兴趣标签 / 语言风格 / 重要关系 / 时间线 / **不确定项** / **手动补充**。
3. 重新生成时不动「手动补充」这一节；运行前先显示**预计消耗的 token 数**，用户确认后再执行。
4. 大模型调用并发数限制为 4，失败自动重试，中途中断后可以接着跑。

### 6.7 统计指标定义（全部由代码计算）

| 指标 | 定义 |
|---|---|
| 消息数 / 字数占比 | 私聊中双方各自发的条数、字数 |
| 回复延迟 | 对方发消息后，我方下一条消息隔了多久；超过 12 小时的不算回复，最后取**中位数** |
| 主动破冰率 | 沉默 ≥ 6 小时后，第一条消息是谁发的 |
| 活跃时段 | 按 24 小时统计分布；深夜占比 = 0:00～5:00 的消息占比 |
| 高频词 | jieba 分词 + 停用词表，去掉单字，取前 20 |

### 6.8 脱敏
- 在 **embedding 之前**和**发给大模型之前**两个地方生效；使用云端 API 时默认开启。
- 识别范围：手机号、身份证号、银行卡号、邮箱、URL；微信号只在「微信 / vx / wx」这类字样后面出现时才识别。
- 同一个原值在整个语料里始终对应同一个占位符（如 `[PHONE_3]`），映射保存在 `mask_map` 表里。
- 在界面上明确告诉用户：聊天内容本身仍然会发给云端模型；想完全不出电脑，请用本地模式。

### 6.9 分享视频的主题（用户确认的方案，2026-11-26）

聊天里的分享视频是判断兴趣最直接的信号：用户**主动分享**的内容比聊天文字更能体现兴趣。

| 方式 | 做法 | 安排 |
|---|---|---|
| 基础信息 | 导入时从消息里解析视频 ID、标题、作者、`#话题`，存进 `shared_videos` 表；消息的 `item_id` 指向它（引用视频也算） | ✅ Phase 1 已完成 |
| **A. 读标题** | 建库时把标题分批交给大模型，归到固定主题分类，再加 1～3 个自由标签，写回 `shared_videos.topic/tags`。只发标题（公开内容），不发聊天内容 | Phase 2（建库流程中，在切块之前） |
| **B. 查视频详情** | 采集时用已登录的浏览器按视频 ID 在页面内查详情：完整文案、话题标签、抖音自带的分类标签、时长、背景音乐，写进 `shared_videos.detail`。视频被删或设为私密时跳过；要限速。实际能拿到哪些字段需用真实账号确认 | Phase 5 |
| C. 看封面 | 封面图交给能看图的大模型描述画面，只处理 A、B 都判断不出主题的视频（标题只有「哈哈哈」、纯表情等） | Phase 7，可选 |
| D. 看视频内容 | 下载视频、语音转文字、关键帧识别。依赖重（ffmpeg + 语音识别模型）、慢、贵，还有版权和平台规则风险 | 默认不做；最多做成手动选项，只处理聊得最多的少数几个视频 |

**固定主题分类**（A 使用，写在 `prompts/` 里）：美食、旅行户外、搞笑娱乐、影视综艺、音乐舞蹈、游戏、科技数码、知识教育、情感生活、时尚美妆、运动健身、萌宠、母婴亲子、汽车、财经职场、新闻时事、动漫二次元、其他。

**用途**：
- 问答：切块时分享那一行带上主题，如 `[分享视频] 香山攻略 @户外君（主题：旅行户外·徒步）`，问「我给小王分享过哪些做饭视频」也能检索到。
- 画像：按发出 / 收到分别统计主题分布，进入「兴趣标签」；按联系人统计，看出和谁常聊什么话题。
- 统计卡片：最常分享的主题、最常分享的作者。

### 6.10 Windows 适配清单
- [ ] 所有 `open()` 都写 `encoding="utf-8"`；启动脚本里设置 `PYTHONUTF8=1`（中文 Windows 默认编码是 GBK）
- [ ] 路径一律用 `pathlib`；启动时检测项目路径里有没有中文或空格，有的话给出提示
- [ ] `.bat` 开头加 `chcp 65001`，脚本里尽量只写英文和 ASCII 字符
- [ ] 国内镜像：`UV_INDEX_URL`（清华 / 阿里）、`HF_ENDPOINT=https://hf-mirror.com`
- [ ] 「清空数据」之前先关闭 SQLite 连接，因为 Windows 删不掉正在被占用的文件
- [ ] 启动前检查 8501 端口，被占用就自动换一个
- [ ] Streamlit 的上传大小限制改大（`server.maxUploadSize`）；文件特别大时，引导用户直接把文件放进 `data/raw_jsonl/`
- [ ] 在 README 里说明 SmartScreen 和杀毒软件可能拦截，以及怎么放行

---

## 7. 实施路线：先做什么，再做什么，最后做什么

### 排序原则
1. **先处理最大的风险**：采集现在还能不能用，用上游现成的代码就能验证，不用自己写一行。
2. **再做核心价值**：RAG 和画像，用**真实数据**调效果。
3. **然后做体验**：界面。
4. **采集器移植放在界面之后**：到那时已经很清楚 RAG 需要哪些字段，可以放心精简；在这之前，直接用上游导出的 JSONL 开发，不会被卡住。
5. **最后做分发**：功能稳定之后，打包才有意义。

### 总览

| 阶段 | 内容 | 工期 | 里程碑 |
|---|---|---|---|
| **Phase 0** | 可行性验证 + 工程骨架 | 2～3 天 | **M0：在 Windows 上拿到自己的真实 JSONL（决定是否继续）** |
| **Phase 1** | 数据层：导入、清洗、入库 | 2～3 天 | |
| **Phase 2** | RAG 问答闭环（命令行） | 4～5 天 | **M1：命令行能准确回答问题，并给出出处** |
| **Phase 3** | 统计 + 个人画像 | 3～4 天 | **M2：AI「了解我」** |
| **Phase 4** | Streamlit 4 页界面 | 4～5 天 | **M3：自己日常能用（通过导入 JSONL）** |
| **Phase 5** | 采集器移植 + Windows 适配 | 4～5 天 | **M4：在界面里完成登录 → 采集 → 建库** |
| **Phase 6** | 一键启动 + 打包 + 新手试用 | 3～4 天 | **M5：v0.1 发给 3～5 个新手朋友试用** |
| **Phase 7** | 增强功能 | 持续进行 | v1.0 |

合计约 **22～29 个全职工作日（5～6 周）**。

---

### Phase 0：可行性验证 + 工程骨架（2～3 天）· 最先做
**目标**：搞清楚两件事：上游的采集现在还能不能用？在 Windows 上能不能用？同时拿到自己的真实数据。

- [ ] 工程骨架：`uv init`、`pyproject.toml`、目录结构、`.gitignore`（**第一次提交就要包含 `data/`、`*.jsonl`、`config.yaml`**）、ruff、pytest、README 初稿
- [ ] 在 Linux 开发机上**直接运行**上游项目（不用 Docker）：`login.py` 扫码 → `extract.py` 采集 2～3 个私聊 → `export.py` 生成 JSONL
- [ ] 研究 JSONL，写进 `docs/spike-notes.md`：`header.meta.ownerId` 有没有、`timestamp` 是秒还是毫秒、各种消息类型的比例、分享消息的格式、语音转写依赖什么（决定这个功能放到哪个阶段做）
- [ ] 在 **Windows 真机或虚拟机**上重复一遍（把浏览器改成 `channel="msedge"`），记下所有报错
- [ ] 写几个小脚本验证：Windows 的 Python 自带 FTS5、embedding 和大模型 API 能连通

**交付物**：`spike-notes.md`、自己的真实 JSONL（放在 `data/raw_jsonl/`，不提交）
**决定是否继续**：Windows 上能导出至少一个私聊的完整历史就继续。如果不行，先做「只支持导入 JSONL」的版本，采集问题去上游提 issue 或者等他们修复，后面的阶段照常进行。

### Phase 1：数据层（2～3 天）
- [ ] 定义 `app.db` 的表结构（第 4 节）和 `db.py`
- [ ] `loader.py`：把 ChatLab JSONL/JSON 导入 `app.db`，用 `platformMessageId` 去重，保证重复导入不会多出数据
- [ ] 识别「我」：优先用 `ownerId`，没有的话让用户从联系人里选
- [ ] `etl.py` 里的清洗规则（6.2）
- [ ] 假数据生成器 + 导入和清洗的单元测试；GitHub Actions 在 ubuntu 和 windows 上都跑测试
- [ ] 命令行：`import`、`info`（显示会话数、消息数、时间范围）

**验收**：导入真实数据后条数和 JSONL 一致；重复导入不会产生重复数据；两个平台的 CI 都通过。

### Phase 2：RAG 问答闭环（4～5 天）· 核心价值 —— ✅ 完成（2026-11-26）
- [x] 分享视频主题（6.9 方案 A）：标题分批归类，写回 `shared_videos`，已归类的不再重复调用
- [x] 切块（6.3），分享那一行带上视频主题
- [x] `masking.py` 脱敏（6.8）：只在数据离开本机时做（发给大模型的片段和问题；API 方式的 Embedding）
- [x] `llm.py`：DeepSeek `deepseek-flash`，关闭思考模式，流式输出，中文错误提示
- [x] `embedder.py`：DeepSeek 没有 Embedding 接口 → 本地 fastembed + bge-small-zh-v1.5
- [x] `index.py`：同时写向量表和 FTS5，按内容哈希跳过没变的块，可中断续跑
- [x] `retriever.py`：混合检索 + 过滤 + RRF（6.4）；「最近聊了什么」类问题补上范围内最新的块
- [x] `agent.py`：Prompt 组装（6.5）、`[编号]` 引用
- [x] 命令行：`build`、`search`、`ask`
- [ ] **评测集**：`scripts/eval_retrieval.py` 和模板 `docs/eval-questions.example.yaml` 已就绪，**需要用户写 20～30 个自己的问题**到 `data/eval/questions.yaml`

**验收**：在自己的评测集上 hit@8 ≥ 80%；回答都带出处；重复执行 `build` 不会再次调用 API。

**真实数据结果**：4 个会话 → 3967 块；首次建库约 1.5 分钟、内存约 0.7GB；2216 个视频归类。具体事件类问题（「聊过生日吗」）回答准确；
「最近聊了什么」加了按时间补充后回答完整；**「我喜欢分享什么类型的视频」这类整体问题只看 8 个片段，和统计不一致 → Phase 3 的统计卡片和画像解决**。

### Phase 3：统计 + 个人画像 + 年度报告（3～4 天）—— ✅ 完成（2026-11-26）
- [x] `stats.py`：6.7 的全部指标 + 分享视频主题（发出 / 收到）+ 常用表情 + 高频词 + 最忙的一天 / 最晚的一条 / 最长连续聊天；`stats` 命令
- [x] `profiler.py`：先分后合（窗口摘要 → 联系人关系 → 总画像），按内容哈希缓存，`--estimate` 估算，保留「手动补充」，发送前脱敏
- [x] 画像和统计卡片注入问答的 system prompt；建库时自动更新统计卡片
- [x] `prompts/` 里的画像模板（profile_map / profile_contact / profile_reduce）
- [x] **（用户追加）年度报告 + 图表**：`report --year 2026` 生成独立 HTML（`data/reports/`），含 KPI、每月趋势（堆叠柱）、
  活跃热力图、聊天对象排行、关系温度表、分享主题对比（分组条形）、常用表情、高频词，以及 AI 年度寄语（只发送统计数字）
- [x] `charts.py`：图表组件按 dataviz 规范实现（配色经校验脚本验证、深浅色模式、悬停提示、数据表视图），Phase 4 界面直接复用

**验收**：画像每条都带出处、数字与统计一致；「我喜欢分享什么类型的视频」「我和谁最熟、几点聊天」改为以统计卡片为准后回答准确。
**真实数据**：52 段窗口约 59 万字，生成画像 67 秒；统计 1.5 秒。

### Phase 4：Streamlit 界面（4～5 天）—— ✅ 完成（2026-11-26）
- [x] `tasks.py`：后台任务（子进程执行若干条 `douyin-agent` 命令，日志 + 状态文件，同时只允许一个任务，刷新页面不影响）；
  界面用 `st.fragment(run_every=1)` 轮询进度，结束后自动刷新页面
- [x] **初始配置**页：进度清单（下一步做什么）、大模型服务商预设（DeepSeek / 本地 Ollama / 其他）、测试连接、向量模型、隐私开关
- [x] **导出与同步**页：扫码登录、检查登录状态、刷新会话列表、勾选会话「采集并建库」（可只拉新消息）、拖入 JSONL 导入、重新建库
- [x] **我的记忆库**页：年份筛选、KPI、每月趋势、热力图、趣味数据、聊天对象排行、关系温度、分享视频主题、常用表情、高频词、
  画像查看 / 编辑 / 生成、年度报告生成 / 下载 / 打开、清空数据（输入「删除」确认，可选同时退出登录）
- [x] **智能对话**页：联系人和时间范围筛选、流式回答 + 出处、多轮追问、一键分析（关系温度报告 / 近期聊天复盘 / 我的聊天习惯）、
  **按我的语气回复**（用发给对方的真实消息做风格样本，给 3 条候选）
- [x] `douyin-agent ui` 启动命令（自动找空闲端口）

**验收**：AppTest 覆盖 4 个页面（有数据 / 无数据）、保存配置、提问出答案和出处、会话列表、后台任务成功和失败；
实际启动后用浏览器逐页截图检查，并用真实 DeepSeek 完成一次问答。
**踩到的坑**：`st.html` 会把 SVG 整个过滤掉 → 图表改用 `st.markdown(unsafe_allow_html=True)`（有回归测试）；
页面目录叫 `pages/` 会和 `st.navigation` 冲突 → 改名 `views/`。

### Phase 5：采集器移植 + Windows 适配（4～5 天）
- [ ] 把上游 `extractor/` 中需要的部分移植到 `core/collector/`，在 `UPSTREAM.md` 里记下来源 commit 和每处改动，同时保留 LICENSE
- [ ] 删掉 Docker、控制面板、Vue 前端、定时任务、推送、视频解密；`rm -rf` 和 `cp -a` 改成 `shutil`
- [ ] 浏览器 `channel` 自动选择；Cookie 导入作为备用（图文教程放在界面里）
- [ ] 会话列表勾选、增量采集、限速、进度输出为 JSON 行、中文错误提示（6.1）
- [ ] 分享视频详情（6.9 方案 B）：按视频 ID 查详情写进 `shared_videos.detail`；导出 ChatLab 时额外带上封面地址
- [ ] 「导出与同步」页接入采集：登录 → 勾选 → **一键采集并建库**
- [ ] 把通用的 Windows 修复（编码、路径等）**提 PR 给上游**，减少以后同步时的差异

**验收**：在 Win11 上能在界面里完成登录 → 采集 → 建库；第二次运行只拉新消息。（用户决定不单独测 Win10，2026-11-27）

### Phase 6：一键启动 + 打包 + 新手试用（3～4 天）· 最后做
> **2026-12-02 用户决定**：不做 `.bat` + 在线安装，直接做**离线安装包**（Inno Setup）：独立 Python + 全部依赖 + 向量模型，
> 装完不用再下载；装到当前用户目录，不需要管理员权限。原来排在 Phase 7 第 8 项的「离线便携包」因此提前。
- [x] ~~`一键启动.bat`~~ → 桌面图标运行 `pythonw.exe launcher.pyw`（`core/launcher.py`）：不弹命令行窗口、端口自动选择、
  已在运行就复用、启动失败弹窗说明；界面侧边栏「退出程序」
- [x] `scripts/build_installer.py` + `installer/douyin-agent.iss`：本机构建离线安装包，构建时冒烟测试、断网加载模型
- [ ] `start.sh`（Linux/macOS）
- [ ] GitHub Actions 在 Windows 上构建安装包（`.github/workflows/release.yml`，推 `v*` 标签发布到 Releases）：流程已写好，**还没运行过**
- [ ] 写给新手的 README：每一步配截图，外加常见问题（SmartScreen 拦截、端口被占用、登录失效、API 余额不足）
- [ ] **找 3～5 个不会编程的朋友试用**：只给压缩包，不提供任何帮助，记下他们在哪里卡住，然后改进

**验收**：在全新的 Windows 电脑上，解压 → 双击 → 首次安装 ≤ 10 分钟（取决于网速），之后启动 ≤ 30 秒；试用的朋友能独立走完全部流程。

### Phase 7：增强功能（持续进行，按优先级排序）
1. 工具调用式 Agent：`search_chats(query, contact, start, end)`、`get_stats(...)`、`read_conversation(...)`，让大模型自己从问句里解析出「去年」「和小王」这类条件
2. 本地模式：Ollama 跑大模型和 embedding，数据完全不出电脑
3. 一键更新：增量采集 → 增量建库 → 按需刷新画像
4. Reranker 重排序（例如 bge-reranker），进一步提高检索准确率
5. 「模拟分身 / 按我的语气回复」：用我和同一个联系人的历史发言作为 few-shot 示例
6. 语音转文字（看 Phase 0 的调研结果决定怎么做）
7. 分享视频看封面（6.9 方案 C，可选）：只处理标题和详情都判断不出主题的视频
8. 离线便携包（embeddable Python 或 python-build-standalone，用 CI 构建，在干净的虚拟机上验证）
9. 可选纳入群聊；定时自动同步；（可选）MCP Server，让其他 AI 客户端也能读取这个知识库

---

## 8. 测试与质量
- **单元测试**：加载器、清洗、切块、脱敏、统计都用假数据测；**仓库里绝不出现真实聊天数据**。
- **检索评测**：每次改了切块或检索参数，都跑一遍 hit@k 评测脚本，用数字说明效果变好还是变差。
- **跨平台 CI**：每次提交都在 ubuntu 和 windows-latest 上跑 pytest。
- **手动测试**：每次发版前，在干净的 Win10 和 Win11 虚拟机上把全流程走一遍。
- **开发环境说明**：主力开发机是 Linux，所以**需要准备一台 Windows 实机或虚拟机**，从 Phase 0 开始就要用。

---

## 9. 风险与对策

| 风险 | 概率 | 影响 | 对策 |
|---|---|---|---|
| 抖音改版导致采集失效 | 高 | 高 | 采集和分析分开；保留导入 JSONL 的入口；跟进上游；在 `UPSTREAM.md` 里记录来源 commit |
| 账号被风控 | 中 | 高 | 限速；只采集用户勾选的会话；在界面上提示风险；只导出自己账号的数据 |
| 隐私泄露 | 中 | 高 | 脱敏 + 本地模式 + 明确提示；`data/` 不进 git；浏览器登录目录等同账号密码，要单独提醒 |
| 画像内容是编造的 | 中 | 中 | 统计数字由代码计算；画像里专门列出「不确定项」；用户可以手动修改 |
| Windows 环境差异大 | 高 | 中 | Windows CI + 干净虚拟机测试 + 启动时自检 + 中文错误提示 |
| API 费用超出预期 | 中 | 中 | 建库前先估算 token；只处理勾选的联系人；摘要和 embedding 都缓存 |
| 上游许可证问题 | 低 | 中 | 上游是 MIT 许可，保留 LICENSE 和版权声明即可 |

---

## 10. 第一周行动清单

| 天 | 做什么 | 完成标志 |
|---|---|---|
| Day 1 | 搭工程骨架：uv、目录、`.gitignore`、ruff、pytest、CI 配置文件；第一次提交 | `uv run pytest` 通过（即使还是空测试） |
| Day 1～2 | 在 Linux 上直接运行上游项目，扫码登录，导出 2～3 个私聊 | 得到真实的 JSONL；写好 `spike-notes.md` 的初稿 |
| Day 2～3 | 准备 Windows 环境，用 Edge 再跑一遍上游；验证 FTS5、API 都能用 | **M0 决定是否继续** |
| Day 3～5 | 进入 Phase 1：表结构、加载器、清洗、假数据和测试 | 真实数据成功导入 `app.db` |
