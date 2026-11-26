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

- [ ] **扫码登录 + 导出 2～3 个私聊**（需要你的抖音账号扫码）。Phase 5 完成后可直接运行：
  `uv run douyin-agent login` → `uv run douyin-agent export --select`
- [ ] 打开导出的 JSONL，确认：`meta.ownerId` 是否有值、各类消息占比、分享消息格式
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

（暂无）
