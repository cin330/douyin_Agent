# Phase 0 验证记录

## 1. 上游 douyin-chat-export 源码分析（已完成）

来源：<https://github.com/TeamBreakerr/douyin-chat-export>，commit `9e39afa980945737270ee88f8e33da470742cd9b`（2026-11-04），MIT 许可。

| 问题 | 结论 | 对本项目的影响 |
|---|---|---|
| 采集原理 | Playwright 打开持久化浏览器 → 在页面里注入 JS 调用 `imapi.douyin.com/v1/message/get_by_conversation`，手写 protobuf 编解码 | 采集**必须有浏览器**，Cookie 导入也只是把 Cookie 写进浏览器 profile |
| 签名 | 不自己生成 a_bogus / X-Bogus，借用页面会话；一对一私聊靠截获 SDK 自己发出的已签名请求拿 `short_id` | 抖音前端一改就可能失效 → 采集与分析必须解耦 |
| 登录判定 | 浏览器 cookie 里出现非空 `sessionid`（httpOnly，`document.cookie` 读不到） | 扫码为主，Cookie 导入为备用 |
| 硬编码路径 | `web_scraper.py` 里 6 处、`voice_transcriber.py` 1 处写死了 `<repo>/data` | 移植时统一改成 `common.paths.DATA_DIR`，并允许用环境变量覆盖 |
| 浏览器通道 | `launch_persistent_context` 没传 `channel`，只能用 Playwright 自带 Chromium | 移植时加 `channel`，Windows 用系统 Edge |
| 存储 | SQLite `chat.db`：users / conversations / messages / voice_transcriptions | 采集后由本项目的导出适配器转成 ChatLab JSONL |
| 时间戳 | `messages.timestamp` 为 **秒**（`server_id >> 32`） | 加载器仍按数量级兼容 秒/毫秒/微秒 |
| 「我」是谁 | ChatLab 头部 `meta.ownerId`；上游通过 `participant_uids[0]` 或「出现在最多会话中的发送者」推断 | 没有 ownerId 时让用户在界面里手动选 |
| 私聊的会话 ID | ChatLab 头部**只有群聊**有 `groupId`，私聊没有会话 ID，名称是「与X的对话」 | 本项目导出时额外写入 `meta.convId`；导入第三方文件时用对方的 platformId 推导 |
| 图片 | 导出默认把图片 base64 嵌进 JSONL，文件会非常大 | 本项目导出时用 `embed_images=False`，只留 `[图片]` 占位 |
| 语音 | 用抖音**自带的语音识别**结果（`voice_transcriptions` 表），不依赖本地 ASR 模型 | 转写文字随采集自动拿到，Phase 1 就能用 |
| 群聊过滤 | `--filter` 按昵称精确匹配，逗号分隔多个 | 会话昵称里带逗号时会匹配失败（已知限制） |
| 依赖 | playwright、httpx、cryptography、certifi、truststore；pillow-heif 只在下载图片时用 | 不下载图片，所以不装 pillow-heif |
| Windows 不兼容点 | `login.py` 的 Docker 同步用 `rm -rf` / `cp -a`；`start.sh` | 不移植这部分，登录逻辑重写 |

## 2. 本机（Linux 开发机）环境检查

运行 `uv run python scripts/check_env.py` 的结果见第 4 节。

## 3. 待完成（需要你本人操作）

- [x] **扫码登录 + 导出私聊**（2026-11-26，Linux + Chrome）：`douyin-agent login` → `conversations` → `export --names`，见第 6 节
- [x] 确认 JSONL：`meta.ownerId` 有值、各类消息占比、分享消息格式，见第 6 节
- [ ] **Windows 真机 / 虚拟机验证**（暂缓，以后再做）：在 Windows 上运行 `一键启动.bat`，
  确认 Edge 能启动、扫码登录成功、能导出至少一个私聊；把所有报错记到本文件第 5 节

## 4. 检查结果

Linux 开发机（Fedora 44，2026-11-26）：

```text
✅ Python 版本：3.12.16（uv 自动下载）
✅ SQLite FTS5 全文检索：SQLite 3.54.1
✅ jieba 中文分词：周末 / 一起 / 去 / 爬山 / 吗
✅ ChromaDB 向量库：chromadb 1.5.9（后来已换成 SQLite + numpy，见下文）
✅ 浏览器（采集用）：可用浏览器通道：chrome
```

**发现的问题：依赖体积约 1GB**（`.venv` 解压后）。大头：pyarrow 166M（streamlit 带的）、
playwright 164M（自带 Node 驱动）、kubernetes 75M + onnxruntime 73M + rust 绑定 57M（都是 chromadb 带的）。
**已处理（2026-11-26）**：向量库换成 SQLite + numpy（-277MB）；用 uv `override-dependencies`
去掉 Streamlit 带的 pyarrow / pandas / pydeck / altair（约 -270MB）。运行时依赖 916MB → 366MB。
验证：用覆盖了所有计划组件的冒烟页面跑 Streamlit AppTest，并实际启动服务访问，均无报错。
代价和规则见 PLAN.md 3.1。

## 5. Windows 报错记录

环境：Windows 11 Pro，uv 0.12，Python 3.12.14（uv 自带），系统 Edge。2026-11-27 实测：155 个测试通过，
`check_env.py` 全部通过（浏览器通道 `msedge`），用户在界面里走通了 登录 → 采集 → 建库 → 问答。

| 现象 | 原因 | 处理 |
|---|---|---|
| `check_env.py` 输出被管道或重定向接走时崩溃：`UnicodeEncodeError: 'gbk' codec can't encode character '✅'` | 中文 Windows 上，非控制台输出用 GBK 编码，打印不了 emoji（直接在控制台运行没问题） | 和 `cli.py` 一样 `reconfigure(errors="replace")`。后台任务和采集子进程本来就设了 `PYTHONUTF8=1`，不受影响 |
| 第一次建库时打印一大段英文警告：huggingface_hub 的 cache 不能用符号链接、建议设置 HF_TOKEN | Windows 默认不允许普通用户建符号链接；不影响使用，只是多占一点磁盘 | `embedder.py` 加载模型前设置 `HF_HUB_DISABLE_SYMLINKS_WARNING=1`、`HF_HUB_VERBOSITY=error` |

首次下载向量模型（hf-mirror）约 20 秒。

**「我」认反、出现第三个说话人（2026-12-02，Windows 上第一次只采了 1 个私聊）**
- 上游 chat.db 里会话的 `participant_uids` 是空的，上游退回「出现在最多会话里的发送者」：只有一个会话时两人一样多，
  挑中了对方，导出的 `ownerId` 是对方 → 问答和画像里「我」和对方说的话整个对调。
- 私聊里还有第三个发送者：**抖音 AI 宠物**（aweType 716，`ai_business_ext.petai_style` 为「温柔体贴」「犀利毒舌」等，
  另有少量 804、520 等卡片），占这个会话约 17% 的消息，是 AI 生成的话，却被当成真人参与者。
- 处理：采集时记下当前登录账号（`owner.json`）；worker 的 `resolve_owner` 依次用登录账号 → 私聊会话 ID
  `0:1:<uid>:<uid>` 里双方的交集 → 「昵称等于会话名的是对方」；私聊里双方以外的发送者、群聊里带 AI 宠物标记的消息
  导出成系统消息（`douyinBot: true`），导入时丢弃；重新导入时删掉以前导入的这类消息。
  已采集的数据点界面「重新建库」（或 `douyin-agent export --no-collect` 后 `build`）即可纠正，不用重新采集，
  但个人画像要重新生成。

## 6. 真实数据测试（2026-11-26）

用户账号扫码登录（Linux 开发机，Chrome 通道），会话列表 45 个，采集了 4 个私聊，共 17,595 条原始消息（联系人昵称属于隐私，这里用 A～D 代替）：

| 会话 | 原始 | 入库 | 主要构成 |
|---|---|---|---|
| 会话 A | 11,855 | 11,380 | 文字 8185、表情 2265、分享 702、语音 18 |
| 会话 B | 2,626 | 2,570 | 分享 2039、表情 358、文字 152 |
| 会话 C | 2,358 | 2,253 | 分享 855、文字 791、表情 563 |
| 会话 D | 806 | 786 | 分享 341、文字 214、表情 206、语音 4 |

**结论**
- 登录、会话列表、采集、导出、导入全链路可用；`meta.ownerId` 有值，「我」识别正确。
- 语音 22 条，抖音自带转写 22 条全部成功。
- **分享视频占比很高**（有的会话 80% 是分享），共 3093 个不同视频：有标题 2216（72%）、有作者 2267、有 #话题 1782。
  约 28% 的视频没有标题，方案 A（读标题）判断不了，需要方案 B（查视频详情）补充。

**发现并已修复的问题**
1. 新分享卡片（aweType 11054，视频 / 图文 / 动图）用 `item_id`（下划线）而不是 `itemId`，作者名在
   `im_dynamic_patch.raw_data.top_bottom_content_right.content`，上游没处理 → 采集器导出时改写成标准格式，
   并附带结构化的 `douyinShare` 字段（含封面地址）。没解析出视频 ID 的分享从 199 条降到 40 条
   （剩下的是直播、商品、游戏卡包，本来就没有视频 ID）。
2. 直播分享（`room_id`、`room_owner_name`、`room_description`）被上游写成「[分享内容]」→ 改写成 `[分享直播] 描述 | @主播`。
3. 部分贴纸名本身是一串数字（如 `[1234567890123456789]`）→ 清洗成 `[表情]`。
4. 重复导入原来直接跳过已有消息，规则改进后旧数据不会更新 → 改为内容有变化就更新。

**未解决**
- ~~会话昵称含逗号时 `--names` 的逗号分隔会出错~~ → Phase 5 已修：会话名逐个传参（`--name`）。
- `[表情]`（贴纸名无法解码）有 1547 条，只能知道「发了表情」，不知道是什么表情。
