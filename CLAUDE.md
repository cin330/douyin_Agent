# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## 项目是什么

抖音记忆助手：把抖音私信聊天记录导出 → 自动建 RAG 知识库 → 生成个人画像 → 基于原话问答。目标用户是 Windows 上的编程新手，要求双击启动、全程网页操作。

- `PLAN.md` 是**执行计划**（技术栈、架构、分阶段路线、验收标准），开发按其第 7 节的 Phase 顺序推进。
- `1.md` 是用户最初的草案，只读参考，不要修改；两者冲突时以 `PLAN.md` 为准（第 2 节列了对草案的修正）。
- `docs/spike-notes.md` 记录了对上游 douyin-chat-export 源码的分析结论（数据格式、时间戳单位、私聊无会话 ID 等），改采集或导入逻辑前先看。

## 工作约定（用户要求）

- **按 PLAN 第 7 节逐个阶段推进**。每完成一个阶段：先向用户汇报（做了什么、怎么验证的、还有什么没完成），
  再提交并推送到 origin（`github.com/cin330/douyin_Agent`，私有仓库），然后进入下一阶段。提交信息用中文。
- **绝不能把真实聊天数据里看到的任何内容写进仓库**：昵称、群名、消息原文、网址、视频 / 贴纸 ID、作者或主播名，
  一律不能出现在测试、文档、prompt 示例或提交信息里，要用虚构数据（小王、example.com、7300000000000000xxx）。
  曾经发生过并且改写过一次历史。检查 `data/` 里的真实数据时，只输出统计数字和截断的样本。
- 用户用中文交流，代码注释和界面文字也用中文。

**当前进度**（2026-12-02）：Phase 0～4 完成，采集主流程已提前接入并用真实数据验证过（Linux + Chrome）。
开发已迁到 Windows 11，`docs/windows.md` 第 4 节的实测全部通过（Edge 扫码 → 采集 → 建库 → 问答）。
Phase 5 进行中，清单见 `docs/windows.md` 第 5 节：会话名带逗号、限速与中文报错提示、语音补全、Cookie 导入已完成（假数据测试），
采集提速和以上几项**待真实账号验证**；方案 B（查视频详情）需要先用真实账号摸清接口。
Phase 6 按用户要求提前开始（2026-12-02）：离线安装包已在本机构建，并在带中文和空格的路径上实测过安装 → 启动 → 后台任务 →
卸载（保留数据）；GitHub Actions 的安装包流程还没运行过；`start.sh`、新手试用未做。

## 常用命令

```bash
uv sync                                   # 安装依赖（含 dev 组）
uv run pytest -q                          # 全部测试
uv run pytest tests/test_config.py::test_roundtrip_keeps_chinese   # 单个测试
uv run ruff check .                       # lint（--fix 自动修复）
uv run python scripts/check_env.py        # 环境自检；加 --api 测试 data/config.yaml 里的模型接口
uv run douyin-agent import <文件或目录>    # 导入 ChatLab JSONL/JSON；info 查看统计；set-owner <ID> 指定「我」
uv run douyin-agent login                  # 弹出浏览器扫码登录抖音（登录态存 data/collector/）
uv run douyin-agent cookie-login <文件>     # 备用登录：导入浏览器里复制的 Cookie
uv run douyin-agent conversations          # 列出私信会话
uv run douyin-agent export --names "A,B"   # 采集 → 导出 JSONL → 自动导入（--incremental 只拉新消息；名字带逗号用 --name，可多次）
uv run douyin-agent voices                  # 补全历史语音的转写（抖音自带转写），有新的才重新导入
uv run douyin-agent build                  # 建库：视频主题归类 → 切块 → 关键词索引 → 本地向量化（增量）
uv run douyin-agent search "问题"          # 只检索不调用大模型（不花钱，调试用）
uv run douyin-agent ask "问题" -c 联系人    # 问答，附出处
uv run douyin-agent stats [--year 2026]     # 统计（代码精确计算）
uv run douyin-agent report --year 2026      # 年度报告 HTML（data/reports/），--no-ai 不写 AI 寄语
uv run douyin-agent profile [--estimate]    # 个人画像 data/my_profile.md（窗口摘要有缓存）
uv run douyin-agent ui                      # 启动图形界面（Streamlit，入口 app.py，页面在 views/）
uv run python scripts/build_installer.py    # Windows 离线安装包 → dist/（需要 Inno Setup 6；--fast 试装用）
```

uv 装在 `~/.local/bin/uv`。默认包索引是清华源（`pyproject.toml` 的 `[[tool.uv.index]]`），CI 用 `UV_DEFAULT_INDEX=https://pypi.org/simple` 覆盖。

## 架构要点

**采集与分析解耦，唯一接口是 ChatLab v0.0.2 JSONL。** 采集层（`core/collector/`）把抖音私信写成 JSONL 放进 `data/raw_jsonl/`；之后的导入、清洗、切块、检索、画像只读 JSONL，不依赖采集器。抖音改版只影响采集层；用户也可以直接导入别的工具导出的 ChatLab 文件。

**采集层借用上游 douyin-chat-export（MIT）。** 它靠 Playwright 持久化浏览器在页面里调用抖音 IM 接口，借用页面签名，所以采集必须有浏览器（Cookie 导入也只是写进浏览器 profile）。以最小改动放在 `core/collector/upstream/`（ruff 已排除该目录），改动记录在 `UPSTREAM.md`。Playwright 一律在子进程里跑（Windows 上和 Streamlit 的事件循环会冲突）：`core/collector/runner.py` 启动 `core/collector/worker.py`，worker 把 `upstream/` 加进 sys.path，输出里 `@@` 开头的行是 JSON 事件。worker 的 `export` 是本项目自己的导出适配（不嵌图片、私聊写 `meta.convId`、分享卡片规范化并附 `douyinShare` 字段），改上游代码前先看 `upstream/UPSTREAM.md`，补丁的测试在 `tests/test_upstream_patches.py`（假页面，不联网）。
会话名一律逐个传 `--name=昵称`（群聊名常带逗号）。runner 逐行用 `core/collector/errors.py` 把采集器的技术报错翻译成
「💡 」开头的中文提示，界面从任务日志里挑出来显示；`fatal` 只给「正常退出但什么也没采到」的最终结果。浏览器通道由 `core/collector/browser.py` 选择：Windows 优先系统 Edge（`msedge`），其它平台优先 Chrome，最后回退自带 Chromium。

**所有私人数据都在 `data/` 下**（已 gitignore）：`config.yaml`（含 API Key）、`app.db`、`raw_jsonl/`、`collector/`（浏览器登录态等同账号密码）、`my_profile.md`、`logs/`。路径统一从 `core.config.get_paths()` 取；环境变量 `DOUYIN_AGENT_DATA_DIR` 可改位置，测试里的 `paths` fixture（`tests/conftest.py`）就是这样把每个测试隔离到临时目录的。

**`app.db` 一个 SQLite 文件装下全部索引**（表结构在 `core/db.py` 的 `SCHEMA`）：消息、聊天块、`chunk_vectors`（float32 归一化向量 BLOB）、`chunks_fts`（FTS5，存 jieba 分词后空格连接的 token）、画像摘要缓存、脱敏映射。`core/index.py` 的 `VectorStore` 把整库向量加载成 numpy 矩阵常驻内存，以 `meta.vectors_version` 判断是否需要重新加载——任何写向量的代码都必须走 `VectorStore.upsert/delete/clear`，否则缓存不会失效。检索是向量 + FTS5 关键词两路，结果用 RRF 合并（PLAN 6.4）。

**清洗以内容为主、类型为辅**（`core/etl.py`）：上游把语音、视频、系统消息都标成 TEXT 类型，所以靠 `[语音 3秒] …` 这类内容特征识别；结果是 `Cleaned(kind, text)`，`kind` 存进 `messages.kind` 供统计和画像使用。用例在 `tests/test_etl.py`，改规则时先加用例。

**RAG 链路**：`build.py` 串起 `video_topics.py`（方案 A，标题归类）→ `chunker.py`（块 ID 由内容哈希得出，内容变了就是新块）→ `index.py`（向量 + FTS5）；`agent.py` 调 `retriever.py` 混合检索后交给 `llm.py`。脱敏（`masking.py`）只在数据离开本机时做：发给大模型的片段和问题、以及 `embedding.provider: api` 时的建库文本；本地存储和本地向量化用原文。大模型服务商见 `core/providers.py`：几家主流厂商做预设（只写接口地址，模型名各家变得快，界面「获取模型列表」从 `/models` 拉），其它服务和中转站按 OpenAI 兼容接口直接接。思考模式按接口域名传关闭参数（DeepSeek / 智谱 / 豆包用 `thinking`，通义 / 硅基流动用 `enable_thinking`），中转站不传；`LLMClient._create` 在可选参数（JSON 模式、思考开关、temperature、max_tokens）被对方 400 拒绝时去掉重试并记住，测试用 `tests/test_providers.py` 里的假中转站。测试用 `tests/fakes.py` 里的 FakeEmbedder / FakeLLM，不联网。

**三层知识**：问答的 system prompt = 画像（`profiler.py` 生成的 `data/my_profile.md`）+ 统计卡片（`stats.py`，建库时存进 `meta.stats_card`）+ 检索片段。整体类问题靠统计卡片，具体事件靠片段。统计一律由代码计算，绝不让模型估算数字。`charts.py` 是不依赖图表库的 SVG 组件（配色按 dataviz 规范校验过），`report.py` 用它拼年度报告，界面也复用它。

**回答技能与对话记忆**（2026-12-04，用户嫌回答太依赖检索、没人味、记不住上下文）：`answer_system.md` 只写底线——
用户生活里的具体事实只能来自片段和画像，数字只用统计卡片；常识、建议、推测可以由模型补，但要让人听出是猜的。
怎么说话由 `{skills}` 决定：`core/skills.py` 按问题挑 `prompts/skills/*.md`（YAML 头 `always` / `triggers` 正则 /
`search` / `order`）拼进去；`data/skills/` 里的同名文件覆盖内置、`enabled: false` 关掉，界面「回答技能」可逐个关
（`answer.disabled_skills`）；闲聊技能 `search: false`，命中时不检索。对话记忆：带最近 `answer.history_turns` 轮、
总字数 `history_chars` 以内（`agent.trim_history`，会去掉历史回答里的 `[n]`，免得和这一轮的编号混淆）；追问时检索
额外用「上一问 + 这一问」以 0.5 权重参与 RRF，并把上一轮回答引用过的片段（`cited_chunks`，最多 4 段）带上——
真实数据上「她当时怎么回的」光靠检索和上一轮片段重合是 0/8。
对话本身存在 `data/chat_history.json`（`core/chatlog.py`，最多 200 条，连 `ids` 一起存），刷新、重启后接着聊；
「清空对话」「清空数据」都会删它。不放进 app.db：`ui.data_version()` 用 app.db 的修改时间做缓存键，每问一次就写库会让统计缓存全部失效。

**「我」由 worker 导出时确定**（`core/collector/worker.py` 的 `resolve_owner`：采集时记下的登录账号 → 私聊会话 ID 里双方的交集 → 昵称等于会话名的是对方），不要用上游的 `_detect_owner`：只采一个私聊时它会把对方当成「我」。私聊里的抖音 AI 宠物等非真人发言导出成系统消息，导入时丢弃。

**时间戳统一为秒**（`core.etl.normalize_ts` 兼容毫秒/微秒，Phase 1 创建）。私聊的 ChatLab 头部没有会话 ID，本项目自己的导出会额外写 `meta.convId`。

**安装版**（Phase 6）：`scripts/build_installer.py` 把独立 Python（uv 管理的 python-build-standalone）+ 锁文件里的运行依赖 +
程序文件 + 向量模型放进 `build/bundle`，再用 `installer/douyin-agent.iss`（Inno Setup，带 BOM 的 UTF-8）编译。
装到 `%LOCALAPPDATA%\Programs\DouyinAgent`（不要管理员），数据在安装目录的 `data\`。桌面图标运行
`python\pythonw.exe launcher.pyw` → `core/launcher.py`：不弹命令行窗口，已在运行就复用（`data/ui.json`），
界面侧边栏有「退出程序」。打开界面和年度报告一律用 `launcher.open_in_browser`（Windows 固定用 Edge，
不用 `webbrowser.open`）：有人的默认浏览器画不出图表的柱子和格子，换 Edge 正常。安装包自带的模型在 `<安装目录>/models`，`embedder.model_cache_dir` 优先用它。
构建脚本装依赖前会确认目标 Python 是打包目录里那个——曾经误把依赖装进 uv 自己的 Python。
onnxruntime 依赖 `msvcp140*.dll`，Python 只带了 `vcruntime140*.dll`：构建脚本从本机 System32 复制 VC++ 运行库到
`python\` 目录，扫描所有 dll/pyd 的导入表确认运行库齐全，冒烟测试再确认进程加载的是打包目录里那份。
开发电脑装过 VC++ 运行库，在本机试装**测不出**缺 DLL（v0.1.1 就是在别人电脑上建库时报 `DLL load failed`）。
安装版的 Python 不能受用户电脑环境影响：快捷方式和安装/卸载命令都带 `-E -s`，启动器用 `launcher.clean_env()` 清掉所有 `PYTHON*` 环境变量再启动界面服务（后台任务从它继承）。

## 必须遵守的约束

- **Streamlit 界面不能触发 pyarrow / pandas。** 这几个包（加 pydeck、altair）被 `pyproject.toml` 的 `override-dependencies` 去掉了（省约 270MB）。因此：不用 `st.write_stream`（流式输出用 `core.ui.stream_markdown`），`st.write` 只传字符串；不用 `st.dataframe` / `st.table` / `st.*_chart` / `st.map` 等（图表用 `core.ui` 的 HTML 组件）；`st.fragment(run_every=...)` 写数字不写 `"5s"`。`tests/test_streamlit_rules.py` 会扫描 `app.py`、`core/ui.py`、`views/*.py` 并检查这些包没被装回来。
- **图表用 `core.ui.chart()` 嵌入**（内部是 `st.markdown(unsafe_allow_html=True)`），不能用 `st.html`：它会把 SVG 过滤掉。页面目录必须叫 `views/` 而不是 `pages/`，否则会触发 Streamlit 旧式多页面、和 `st.navigation` 冲突。界面里的耗时操作一律通过 `core.tasks.start()` 放进子进程。
- **界面流畅度**（2026-12-04）：只影响页面一小块的控件（开关、输入框、多选、单独的按钮）放进 `@st.fragment`，点了只重跑那一块；
  fragment 里启动任务照常用 `ui.start_task`（它的 `st.rerun()` 是整页刷新，顶部任务面板才会出现），不要用 `st.rerun(scope="fragment")`
  （碰上整页重跑时会报错）。点完只改 session_state 的按钮用 `on_click` 回调，不要「改完再 `st.rerun()`」跑两遍；下载按钮用 `on_click="ignore"`。
  `app.py` 每次运行调用 `ui.global_style()`（重跑 0.8 秒后才变淡，快操作不闪灰）和 `ui.warm_up()`（后台线程预加载分词词典、openai、
  向量模型和向量矩阵，服务进程多占约 170MB）；测试里由 `tests/conftest.py` 设置 `DOUYIN_AGENT_NO_WARMUP` 关掉预热。
- **任务可以取消**（`tasks.cancel()` 创建 `<id>.cancel`，执行器把路径放进环境变量 `DOUYIN_AGENT_CANCEL_FILE`）：采集类步骤（`tasks.CANCEL_GRACE`）先等它自己停——worker 的 `guard_page` 在每次 `page.evaluate` 时检查，抛出继承 BaseException 的 `Cancelled`（上游到处 `except Exception`，普通异常会被吞掉），途中的 finally 会把全量采集拉到一半的会话的旧消息合并回去；超时或其它步骤直接结束整个进程树。**不要硬杀正在全量采集的 worker**，会丢历史。
- **不要引入 chromadb 等重依赖**；新增依赖前考虑体积（PLAN 3.1）。
- **Windows 兼容**：所有 `open()` / `read_text()` / `write_text()` 显式写 `encoding="utf-8"`（Windows CI 故意不设 `PYTHONUTF8`，漏写会挂）；路径用 `pathlib`；Windows 上删不掉打开中的 SQLite 文件，清空数据前先关连接（用 `core.db.session()`）。
- 面向用户的文字和代码注释用中文。
- 测试只用假数据（`tests/fixtures/`），仓库里不能出现真实聊天记录。
