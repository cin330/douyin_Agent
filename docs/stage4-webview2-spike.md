# Stage 4 · 采集器去 Python 化预研与 Spike 验证方案

> 本文档对应 [plan.md](../plan.md) Stage 4（主流程稳定后推进）。目标是在不破坏现有 ChatLab v0.0.2 契约与回退能力的前提下，评估并验证移除 Python + Playwright Sidecar 的可行性，将 Windows 安装包体积进一步压缩至 `~30–40 MB` 级（或不含预置模型时更低）。

---

## 1. 背景与收益量化

根据 2026-12-16 Windows `--portable` 实测数据：
- 当前精简采集 Sidecar（独立 Python 3.12.14 + `playwright` 等 13 包）未压缩占 **`167.12 MB`**，ZIP 压缩后约 **`61.17 MB`**（其中 `playwright` Node 驱动与运行库占最大头）。
- Tauri v2 桌面端在 Windows 上已自带 WebView2（Chromium/Edge 内核）。若能直接利用独立 WebView2 采集窗口完成登录与私信拉取，并将 Protobuf 解码与 AES-GCM 合并转发解密迁入 Rust，即可彻底移除 Python 运行时与 Playwright 依赖。

---

## 2. 两条候选路径对比

| 维度 | 路径 2（优先 Spike）：Tauri 独立 WebView2 采集窗口 | 路径 1（备选）：Rust CDP（`chromiumoxide`）直连系统 Edge |
| --- | --- | --- |
| 依赖 | 零额外二进制（复用 Tauri WebView2） | 需本机已装 Edge 且拉起独立 `--remote-debugging-port` 实例 |
| 指纹与风控风险 | **核心待验证项**：WebView2 默认 UA / `navigator.webdriver` / 扩展环境是否触发抖音风控（验证码、401/403/429、空列表） | 接近真实 Edge 浏览器，与当前 Playwright `channel="msedge"` 一致性最高 |
| 登录态隔离 | 独立 `WebviewWindowBuilder::data_directory(data/collector/webview2_profile)` | 独立 `--user-data-dir=data/collector/browser_profile` |
| `httpOnly` Cookie 读写 | 需通过 Windows `ICoreWebView2_2::CookieManager` 原生 COM 接口读写 `sessionid` | 原生 CDP `Network.getAllCookies` / `Network.setCookie` |
| 页面请求拦截 | `WebResourceRequested` + 注入 `initialization_script` 拦截 `fetch`/`XHR` 获取私聊 `short_id` | 原生 CDP `Network` / `Fetch` 域监听 |
| 调试与维护成本 | 跨窗口 IPC + Windows COM 绑定需封装测试 | 与现有 Playwright 逻辑结构最接近，便于逐行对照迁移 |

---

## 3. 路径 2（独立 WebView2 窗口）Spike 验证清单

在单独实验分支中创建最小可运行 Spike（不影响 `core/collector/` 回退路径），按顺序验证以下 6 项：

1. **隔离数据目录与持久化登录**
   - 创建隐藏/可显式唤出的辅助窗口 `label = "collector"`，绑定 `data_directory = <data>/collector/webview2_profile`；
   - 加载 `https://www.douyin.com/`，人工扫码登录成功后关闭应用再重启，确认登录态持久化未失效。
2. **`httpOnly` Cookie 判定与备用导入**
   - 通过 `webview.with_webview(...)` 获取 `ICoreWebView2_2::get_CookieManager`，实现：
     - 检测 `.douyin.com` 下非空 `sessionid`（登录成功判定）；
     - 将用户粘贴的 Cookie（复用 `douyin_core::collector::parse_cookies`）写入 WebView2 CookieManager，替代现有 `cookie-login`。
3. **风控与私信页加载探测（关键 Go/No-Go 关卡）**
   - 导航至抖音私信页，对比真实 Edge 与 WebView2 的以下表现：
     - 会话列表是否完整渲染、滚动加载是否正常；
     - 是否频繁弹出滑块/图形验证码或返回 `401 / 403 / 429`；
     - 注入轻量脚本后是否成功捕获 SDK 发出的 `imapi.douyin.com` 已签名私聊请求（获取 `short_id`）。
4. **Rust 侧 Protobuf 解码与合并转发解密**
   - 对照 `core/collector/upstream/` 中的消息结构，在 `douyin-core` 中以纯 Rust（`prost` 或轻量手写 wire decoder + `aes-gcm`）还原：
     - 普通文字、表情、图片占位、语音转写文本、回复引用、分享视频卡片（含 `aweType 11054` `item_id` 与直播分享）；
     - 合并转发消息的 AES-GCM 解密；
     - AI 宠物过滤（`aweType 716` / `douyinBot`）与 `ownerId` 识别规则。
5. **取消恢复与历史完整性**
   - 采集流中响应 `CancellationToken`，停止继续翻页并保留已拉取会话，验证中断后不丢已有历史、可增量续跑。
6. **ChatLab v0.0.2 JSONL 黄金对拍**
   - 用同一组测试会话（或脱敏后的抓包回放夹具）分别经旧版 Python Sidecar 与新版 Rust 采集器导出 ChatLab v0.0.2 JSONL；
   - 比对 `header.meta`、`member`、`message`、`douyinShare`、含逗号群名与时间戳，要求核心字段 100% 一致。

---

## 4. Go / No-Go 决策门槛

- **选用路径 2（WebView2）**：满足全部 6 项验证，连续 3 天增量/全量拉取无异常风控拦截，且与 Python Sidecar JSONL 对拍 0 差异。
- **切换路径 1（Rust CDP `chromiumoxide`）**：若 WebView2 出现明显风控（如必现验证码、私信接口持续 403/429 或无法稳定拦截 `short_id`），立即中止路径 2，转入 `chromiumoxide` 直连系统 Edge 对比验证。
- **暂缓去 Python 化**：若两条路径在短期内均存在维护风险，继续保留已验证通过的精简便携 Python Sidecar（ZIP `61.17 MB`），优先保证普通 Windows 用户的稳定采集体验。

---

## 5. 回退保留策略

即便 Stage 4 落地并默认切换为纯 Rust 采集器，也建议：
1. 在首个去 Python 化版本保留 ChatLab v0.0.2 导入入口与 `DOUYIN_COLLECTOR_PYTHON` 覆盖开关（方便高阶用户外接自定义采集器）；
2. 将实测风控表现、抓包回放对拍结果与包体下降数据记录到 `docs/performance-report.md` 后再移除 `scripts/build_collector_sidecar.py` 的默认打包步骤。
