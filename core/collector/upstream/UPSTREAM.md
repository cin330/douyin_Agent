# 上游代码说明

本目录的代码来自 [douyin-chat-export](https://github.com/TeamBreakerr/douyin-chat-export)（MIT 许可，见 LICENSE），
以**最小改动**方式引入，方便以后对比上游更新。

- 来源 commit：`9e39afa980945737270ee88f8e33da470742cd9b`（2026-11-04）
- 引入日期：2026-11-26

## 引入的文件

| 文件 | 作用 |
|---|---|
| `common/paths.py` `common/db.py` `common/tls.py` | 路径、上游 SQLite（chat.db）、TLS |
| `extractor/web_scraper.py` | Playwright 打开抖音私信页，在页面内调用 IM 接口拉消息（核心） |
| `extractor/models.py` | chat.db 写入 |
| `extractor/exporter.py` | chat.db → ChatLab 消息（本项目只用其中的 `build_chatlab_message` 等函数） |
| `extractor/forwarded.py` `backend/forwarded.py` | 合并转发消息的解析 |
| `extractor/voice_transcriber.py` | 语音消息的抖音自带转写 |

未引入：Docker、控制面板、Vue 前端、定时任务、Server 酱推送、视频解密（cenc / video_downloader）、`login.py`（含 Docker 同步，Windows 不可用，由 `core/collector/worker.py` 重写）。

## 本项目的改动（搜索 `[douyin_Agent 补丁]` 可定位）

1. `common/paths.py`：`DATA_DIR` 可由环境变量 `DOUYIN_COLLECTOR_DATA_DIR` 指定（本项目指向 `data/collector/`）。
2. `extractor/web_scraper.py`：6 处写死的 `<repo>/data` 改为 `paths.DATA_DIR`。
3. `extractor/web_scraper.py`：`launch_persistent_context` 增加 `channel` 参数，取环境变量 `DOUYIN_BROWSER_CHANNEL`（Windows 用系统 Edge）。

## 同步上游更新

```bash
git clone https://github.com/TeamBreakerr/douyin-chat-export /tmp/dce
diff -r /tmp/dce/extractor core/collector/upstream/extractor
```
对比后把上游改动合进来，再重新应用上面 3 处补丁。
