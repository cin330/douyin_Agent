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
4. `extractor/web_scraper.py` 提速（2026-11-27，测试见 `tests/test_upstream_patches.py`）：
   - `wait_for_login`：先直接读 cookie，已登录就不打开抖音首页（首页有视频流，加载慢）。
   - `_acquire_short_id`：私聊 short_id 缓存到 `short_ids.json`（新增 `_load_short_ids` / `_save_short_id` / `_probe_short_id`）。
     有缓存时先拉一页验证，消息都属于该会话就直接用，省掉「清缓存 → 重载页面 → 重新点会话 → 等请求」；失效则删掉缓存走原流程。
   - `_api_fetch_all_messages`：增量模式且已有消息时每批 2 页（原来 20 页），没有新消息时只拉 4 页就停（原来 40 页）。
   - `extract_all` / `_extract_conversation`：打印 `[计时]` 分步耗时。
5. `extractor/web_scraper.py`：`_filter_conversations` 的 `name_filter` 也接受昵称列表（原来只接受逗号分隔的字符串，
   群聊名「成员A, 成员B」会被拆开）。本项目的 worker 一律传列表。
6. `extractor/web_scraper.py` 限速和被拒处理（2026-12-02，PLAN 6.1）：
   - `extract_all`：会话之间随机等 1～3 秒（原来 0.5～1.5 秒）；捕获 `CollectorBlocked` 后不再采后面的会话。
   - 注入的 JS `fetchBatch`：一批结束时最后几页是 HTTP 错误，就带回 `error` / `httpStatus`（原来悄悄 break，
     Python 端只看到「返回空结果」；增量模式每批 2 页，到不了原来「连续 3 次」的判断）。
     `parseResponse` 没有 body 时带回响应头的 status_code(f3) / error_desc(f4)，`fetchBatch` 据此返回 `imStatus`。
   - `_api_fetch_all_messages`：批与批之间稍等；出错停止时置 `self._fetch_aborted`；HTTP 401/403/429
     （`BLOCKED_HTTP_STATUS`）时存好本批后抛 `CollectorBlocked`。
   - `_restore_conv_messages_if_empty`：全量抓取中途停止（`_fetch_aborted`）时把旧消息合并回去
     （原来只在一条都没拿到时还原，拿到一部分就会丢掉更早的历史）。
   - 抖音被拒时到底返回什么（HTTP 状态码还是 IM status_code）还没用真实账号见过，日志里会打印出来。
7. `extractor/web_scraper.py`：`backfill_voice_transcriptions` 的 `name_filter` 也接受昵称列表（本项目 `douyin-agent voices` 调用它补全历史语音的转写）。
8. `extractor/web_scraper.py`：`_extract_and_save_user_info` 把 `curLoginUserInfo`（当前登录账号）的 uid 写进 `owner.json`，
   worker 导出时据此确定「我」。上游的 `exporter._detect_owner` 在 `participant_uids` 为空时取「出现在最多会话里的发送者」，
   只采一个私聊时两人一样多，会把对方当成「我」（2026-12-02 实际遇到）；worker 改用自己的 `resolve_owner`，见第 5 节说明。
9. `extractor/web_scraper.py` 再提速（2026-12-02，测试见 `tests/test_upstream_patches.py`）：
   - `WebChatScraper` 新增 `download_voices`（默认 False），`_download_voice_files` 据此跳过。本项目只用抖音自带的转写文字，
     转写走接口、不读本地音频，导出也不引用语音文件；原来每条语音同步下载一次（约 0.3 秒）。
   - `_load_all_conversations(wanted=...)`：`extract_all` 传入要采的昵称（新增 `_wanted_names` / `_all_wanted_seen`，
     `_filter_conversations` 复用前者），都出现在列表里就不再往下滚；有一个没找到时照旧读完整个列表。

## 同步上游更新

```bash
git clone https://github.com/TeamBreakerr/douyin-chat-export /tmp/dce
diff -r /tmp/dce/extractor core/collector/upstream/extractor
```
对比后把上游改动合进来，再重新应用上面的补丁，然后跑 `tests/test_upstream_patches.py`。
