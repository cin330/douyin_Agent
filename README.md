# 栖语

<img src="frontend/public/icon-192.png" width="96" alt="栖语" />

> **🚨 永久完全免费声明**：本项目基于 [MIT 协议](LICENSE) **100% 永久免费开源**，从未授权任何收费渠道。**凡是以任何名义售卖安装包、收费下载或付费代装的都是骗子，花钱买到的请立刻退款并举报！**
>
> **⚠️ 免责声明与使用须知**：本项目为个人开源技术研究与本地聊天记录离线整理工具，与抖音或任何第三方平台无隶属/合作关系。所有数据仅保存于用户本机，严禁用于非法抓取、侵犯他人隐私或违法用途；使用本软件产生的账号风险、数据保管与分享责任均由用户自行承担。使用前请完整阅读 [使用协议与免责声明（DISCLAIMER.md）](DISCLAIMER.md)。
>
> **🔐 Code Signing Policy**: Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/). See [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md) for team roles, build provenance, and our zero-telemetry local-first privacy policy.

> **开发交接**　新版 Tauri + Vue + Rust 正在桌面联调。请从 [项目交接文档](docs/handover.md) 开始，另见 [后续更新计划 v2](docs/upgrade-roadmap-v2.md)、[前端预览与接口](frontend/README.md) 和 [性能报告](docs/performance-report.md)。下方安装与浏览器使用步骤适用于原 Python 版本。

把你的抖音私信聊天记录变成一个真正「了解你」的本地私人 AI 助手：**私信采集 → 自动建库 → 统计图表与年度报告 → 个人画像 → 带原话出处的栖语 AI**。

所有私人数据（聊天记录、向量索引、个人画像、API Key、抖音登录状态）都只保存在你自己的电脑上。

---

## 核心功能

- **私信采集与多种导入方式**
  - 内置浏览器扫码登录（支持 Edge / Chrome），也提供 Cookie 导入作为备用方案。
  - 按会话选择采集，支持**增量拉取**只同步新消息、自动识别「我」、跳过非真人系统消息、补全历史语音转文字，以及随时安全取消后台任务。
  - 采集层与分析层完全解耦，也支持直接导入 ChatLab 格式（`.jsonl` / `.json`）的聊天记录文件。
- **本地单文件知识库与混合检索**
  - 全部消息、切片、关键词索引（SQLite FTS5 + jieba 分词）与本地向量（`BAAI/bge-small-zh-v1.5`）存放在单个 SQLite 文件中，向量检索与关键词检索通过 RRF 融合。
  - 建库时自动对分享视频标题进行主题归类，且支持增量更新与断点续跑。
- **有温度、可溯源的栖语 AI**
  - **三层知识支撑**：问答同时参考「个人画像 + 精确统计卡片 + 检索到的聊天原话」，回答附带原话出处编号，支持按联系人与时间范围筛选。
  - **对话记忆与持久化**：自动记住多轮上下文并保存在本机，刷新网页或重启程序后可继续聊；追问时自动衔接上一轮引用过的原话片段。
  - **回答技能系统**：内置「说人话」「不只靠记录」「先接住情绪」「出主意」「聊人和关系」「回忆往事」「闲聊」等技能，可在界面随时开关，也支持自定义 Markdown 技能文件。
  - **一键分析 & 语气回复**：一键生成「羁绊 · 关系分析」「近期聊天复盘」「我的聊天习惯」；开启「按我的语气回复」可参考你平时给某人发过的消息，给出 3 条贴合你风格的候选回复。
- **记忆空间与年度报告**
  - **精确统计图表**（全部由代码计算，不让 AI 估算数字）：每月消息柱状图、24 小时 × 星期活跃热力图、关系温度排行（互动频次、主动度、回复速度）、分享视频主题与常转发作者、常用表情与高频词。
  - **心象**：自动总结个人画像（支持在线编辑，「手动补充」一节在重新生成时会保留）。
  - **独立 HTML 年度报告**：一键导出包含全部图表和 AI 年度寄语的单文件网页，可直接下载或用浏览器打开保存。
- **多家大模型支持与隐私保护**
  - 内置 **DeepSeek（推荐）**、**通义千问**、**智谱 GLM**、**Kimi**、**豆包**、**本地 Ollama** 预设，并支持接入任意 OpenAI 兼容接口和中转站（支持一键拉取 `/models` 列表，自动适配接口参数）。
  - 默认本机计算向量；内容发往云端大模型前，默认自动对手机号、身份证、银行卡、邮箱、链接、微信号等敏感信息做脱敏替换。

---

## 快速开始（Windows 10 / 11 安装版）

适合直接使用的普通用户，无需配置 Python 环境，安装包已内置全部依赖和本地中文向量模型。

### 1. 安装

1. 前往 Releases 页面下载 `栖语-Setup-版本号.exe`（约 200 MB），双击运行。
2. 如果弹出蓝色的「Windows 已保护你的电脑」：点击「**更多信息**」→「**仍要运行**」（安装包未购买商业数字签名，因此会触发 SmartScreen 提示）。
3. 按提示点击「下一步」，默认安装到 `C:\Users\你的用户名\AppData\Local\Programs\DouyinAgent`，**不需要管理员权限**。
4. 安装完成后，桌面会出现「**栖语**」图标。

### 2. 使用流程

双击桌面图标 → 出现「正在启动」提示窗口 → 自动用浏览器打开操作界面，按页面顺序完成即可：

1. **初始配置**：选择大模型服务商并填写 API Key（推荐 DeepSeek，在 [platform.deepseek.com](https://platform.deepseek.com) 注册后创建），也可选择通义千问、智谱、Kimi、豆包、本地 Ollama，或选「其他」接入中转站 / 任意 OpenAI 兼容接口（填好接口地址和 Key 后点「获取模型列表」选择模型）。点击「测试连接」确认无误后保存。
2. **记忆同步**：点「扫码登录」，在弹出的 Edge 窗口里用手机抖音扫码 → 点「刷新会话列表」→ 挑选几个常聊的会话 → 点「采集并建库」。如果你已经有 ChatLab `.jsonl` / `.json` 文件，也可以直接拖入导入。
3. **栖语 AI**：自由提问（如「我和小王上次约去哪里玩？」「我们最近在聊什么？」），回答会附上聊天原话出处；也可以点上方的一键分析卡片或开启「按我的语气回复」。
4. **记忆空间**：查看多维度统计图表、生成和编辑「心象」个人画像，以及导出独立的年度报告 HTML。

> 用完请点击界面左侧栏底部的「**退出程序**」。如果直接关闭浏览器标签页，后台服务仍会保持运行，下次双击桌面图标会直接重新打开界面。

---

## Tauri 桌面端 · 随手帮回与年度故事

**随手帮回**　保持栖语运行，复制要回复的文字，按 `Ctrl+Alt+R`。栖语只在唤起时读取剪贴板，结合本地向量与近期活跃度推荐私聊对象。没有可用的本地索引时按活跃度排序。默认对首位联系人生成三条回复，切换对象会重新生成。可在「设置 → 随手帮回」自定义快捷键（如 `Ctrl+Shift+R`），点击「应用快捷键」生效，也可随时恢复默认。

- 点击候选、按 `1` / `2` / `3`，或用方向键选择后按回车，回复会复制到剪贴板，窗口随即隐藏。请自行粘贴、核对和发送。
- 按 `Esc` 取消，不改写剪贴板。生成沿用现有模型及发送前脱敏设置。使用云端模型时，生成请求会包含本次消息、相关对话样本和画像。取消无法撤回已经发出的请求。

**年度故事**　在「记忆空间 → 拾光」选择年份，查看「我的年度记忆」或选择一位联系人生成「我和 TA 的年度故事」。未指定年份时默认展示最近有记录的一年。故事按完整自然年统计，独立于其他页面的筛选。

默认开启脱敏预览。分享图只保留代号、统计和常用短语，其他原话会被遮盖或显示为消息类型。关闭脱敏可在本机对照原话，此时禁止导出图片。单卡及整页 PNG 保存到数据目录下的 `reports/`，重名时自动追加序号。旧版全员 HTML 报告含原始信息，请勿当作脱敏图片分享。

## 隐私、数据存储与卸载

- **数据目录**：所有个人数据集中存放在 `安装目录\data`（源码运行为项目根目录下的 `data/`，可通过环境变量 `DOUYIN_AGENT_DATA_DIR` 修改）：
  - `config.yaml`：大模型与隐私配置（含 API Key）
  - `app.db`：消息库、切片、FTS5 索引、向量索引与摘要缓存
  - `raw_jsonl/`：导出的 ChatLab 格式原始聊天记录
  - `collector/`：浏览器登录状态（**等同于抖音账号密码，切勿分享给他人**）与采集缓存
  - `my_profile.md`：个人画像
  - `chat_history.json`：栖语 AI记录
  - `reports/`：导出的年度报告 HTML
- **数据流向**：
  - 使用「本地向量模型」时，建库切块与向量化完全在本机完成。
  - 仅在调用云端大模型（问答、分享视频主题归类、生成画像、写年度寄语）时，才会发送脱敏后的必要片段或统计数字；若改用本地 Ollama，则全程数据不出电脑。
- **更新与清空**：
  - 升级新版本直接运行新安装包覆盖安装即可，已有数据会自动保留。
  - 需要清理记录时，可在「记忆空间」底部展开「⚠️ 清空数据」一键删除。
- **卸载**：打开 Windows 设置 →「应用」→ 找到「栖语」→ 卸载，卸载向导会询问是否同时删除本地聊天数据。

---

## 常见问题

| 问题 | 解决办法 |
|---|---|
| 杀毒软件（360、火绒等）拦截 | 选择「允许」或将安装目录加入信任区。程序需要拉起浏览器读取私信页，部分安全软件可能误报 |
| 扫码登录没弹出窗口 / 提示浏览器还开着 | 先关闭之前弹出的 Edge 采集窗口，再重新点击 |
| 扫码登录一直不成功 | 在「记忆同步」展开「扫码登录不了？用 Cookie 登录（备用）」，按步骤从浏览器复制 Cookie 导入 |
| 提示「抖音登录已失效」 | 重新扫码登录或重新导入 Cookie |
| 问答报错、提示余额不足或请求频繁 | 检查大模型平台余额，或在「初始配置 → 高级」里调小「同时请求数」 |
| 采集到一半想停下来 | 点击顶部任务栏里的「取消」，程序会在安全位置停下（最多等待约 1 分钟），已采集完的会话不会丢失 |
| 双击图标后很久没有反应 | 首次启动时杀毒软件会扫描新文件，可能需等待半分钟；若仍异常，请查看 `安装目录\data\logs\ui.log` |

> 采集过程中如果遇到异常，任务日志里的黄色 `💡` 提示会直接说明原因和应对方法。

---

## 自定义回答技能（进阶）

「栖语 AI」页面右上角的「回答技能」决定了 AI 的说话语气与资料使用方式。内置技能位于 `prompts/skills/`，你可以在 `data/skills/` 目录下新建 `.md` 文件添加自定义技能（文件名与内置技能相同时会覆盖内置版本；写入 `enabled: false` 可彻底关闭）：

```markdown
---
name: 简短直白
description: 回答尽量精炼，先给结论
always: true
order: 15
---
## 简短直白
- 尽量控制在三句话以内，重点信息加粗。
```

支持字段：`name`（显示名）、`description`（简介）、`always`（是否每次回答生效）、`triggers`（关键词或正则列表）、`search`（设为 `false` 时命中该技能不检索聊天记录）、`order`（拼接顺序，数字越小越靠前）、`enabled`（开关）。

---

## 开发者指南（从源码运行）

### 环境要求

- Python `3.11` ~ `3.13`
- [uv](https://docs.astral.sh/uv/) 包管理器
- Microsoft Edge（Windows 优先）或 Google Chrome（macOS / Linux 优先）

### 安装与启动

```bash
# 克隆仓库
git clone https://github.com/cin330/douyin_Agent.git
cd douyin_Agent

# 安装依赖（默认配置了清华源，海外环境可用 UV_DEFAULT_INDEX=https://pypi.org/simple 覆盖）
uv sync

# 环境自检（加 --api 可顺带测试 data/config.yaml 中的大模型接口）
uv run python scripts/check_env.py

# 启动图形界面（开发模式，关闭终端即退出）
uv run douyin-agent ui
```

### 常用命令行（CLI）

界面里的每个核心操作都对应一个 CLI 命令：

```bash
uv run douyin-agent login                      # 弹出浏览器扫码登录抖音
uv run douyin-agent cookie-login cookies.txt   # 备用登录：从文件导入 Cookie
uv run douyin-agent conversations              # 列出私信会话
uv run douyin-agent export --names "小王,小李"  # 采集并导出 JSONL 后自动导入（--incremental 增量；含逗号昵称用 --name）
uv run douyin-agent import path/to/chat.jsonl  # 导入已有的 ChatLab JSONL / JSON 文件或目录
uv run douyin-agent voices                     # 补全历史语音的转写文字
uv run douyin-agent build                      # 建库：视频归类 → 切块 → FTS5 + 本地向量化（--rebuild 全部重算）
uv run douyin-agent search "上次去哪玩"         # 仅检索不调大模型（调试用，不产生费用）
uv run douyin-agent ask "上次去哪玩" -c 小王     # 命令行提问并附出处
uv run douyin-agent stats --year 2026          # 输出聊天统计卡片
uv run douyin-agent profile                    # 生成个人画像 data/my_profile.md（--estimate 仅估算开销）
uv run douyin-agent report --year 2026 --open  # 生成年度报告 HTML 并用浏览器打开（--no-ai 跳过寄语）
uv run douyin-agent info                       # 查看已导入的会话和消息统计
uv run douyin-agent set-owner <账号ID>          # 手动指定「我」对应的账号 ID
```

### 代码检查

```bash
uv run ruff check .    # 代码风格与静态检查
```

### 构建 Windows 离线安装包

需要安装 [Inno Setup 6](https://jrsoftware.org/isinfo.php)（`winget install JRSoftware.InnoSetup`）：

```bash
uv run python scripts/build_installer.py          # 输出 dist/栖语-Setup-<版本>.exe
uv run python scripts/build_installer.py --fast   # 快速压缩，适合本地试装调试
```

推送 `v*` 标签（如 `v0.1.4`）时，GitHub Actions（`.github/workflows/release.yml`）会自动运行测试、打包安装包并发布到 GitHub Releases。

---

## 架构与目录结构

```mermaid
flowchart LR
    A["抖音网页私信 / ChatLab 文件"] --> B["采集与导入层<br/>collector / loader / etl"]
    B --> C["本地 SQLite 知识库<br/>app.db（原文 + FTS5 + 向量）"]
    C --> D["混合检索<br/>向量 + 关键词 RRF"]
    C --> E["精确统计与图表<br/>stats / charts / report"]
    C --> F["个人画像<br/>profiler → my_profile.md"]
    D --> G["栖语 AI与回答技能<br/>agent / skills / masking / llm"]
    E --> G
    F --> G
```

```text
douyin_Agent/
├── app.py                  # Streamlit 图形界面入口
├── launcher.pyw            # Windows 安装版无黑框启动器
├── views/                  # 四个功能页面（setup / sync / memory / chat）
├── core/                   # 核心业务逻辑
│   ├── collector/          # 抖音采集子进程封装、Cookie 导入、中文错误翻译与上游适配
│   ├── loader.py / etl.py  # ChatLab 导入、消息清洗与类型识别
│   ├── build.py / chunker.py / index.py / embedder.py / retriever.py  # 建库与混合检索
│   ├── agent.py / skills.py / llm.py / providers.py / masking.py      # 问答、技能、多厂商适配与脱敏
│   ├── stats.py / charts.py / profiler.py / report.py                 # 统计、SVG 图表、画像与年度报告
│   └── cli.py / config.py / db.py / tasks.py / ui.py                  # CLI、配置、数据库与后台任务
├── prompts/                # 系统提示词与内置回答技能（prompts/skills/）
├── scripts/                # 环境自检、检索评测与 Windows 离线安装包构建脚本
├── installer/              # Inno Setup 打包配置与中文语言包
└── docs/                   # 调研笔记与 Windows 开发清单
```

更多设计细节与开发规范请参阅：[PLAN.md](PLAN.md)、[CLAUDE.md](CLAUDE.md)、[docs/windows.md](docs/windows.md) 及 [core/collector/upstream/UPSTREAM.md](core/collector/upstream/UPSTREAM.md)。

---

## 致谢与免责声明

- 私信采集核心基于开源项目 [douyin-chat-export](https://github.com/TeamBreakerr/douyin-chat-export)（MIT License）移植并做轻量化适配。
- 本地中文语义检索基于 [fastembed](https://github.com/qdrant/fastembed) 与 `BAAI/bge-small-zh-v1.5`。
- 图形界面与浏览器自动化分别基于 [Streamlit](https://streamlit.io/) 与 [Playwright](https://playwright.dev/)。

> **免责声明**：本项目仅用于个人抖音私信聊天记录的本地备份、整理与回顾分析。请遵守相关平台服务协议与法律法规，妥善保管本地登录凭据与聊天数据，切勿用于未经授权的数据采集或传播他人隐私。
