# 在 Windows 上继续开发（Phase 5、6）

GitHub Actions 已经在 `windows-latest` 上跑过全部测试（155 个通过），代码层面的 Windows 兼容（编码、路径）是好的。
这份文档是换到 Windows 电脑后的准备清单，以及在 Windows 上要先验证的事项。

## 1. 安装工具（一次性）

| 工具 | 怎么装 | 说明 |
|---|---|---|
| Git for Windows | <https://git-scm.com/download/win> | 自带 Git Credential Manager，第一次拉取私有仓库会弹出 GitHub 登录 |
| uv | PowerShell：`powershell -ExecutionPolicy ByPass -c "irm https://astral.sh/uv/install.ps1 \| iex"`，或 `winget install --id=astral-sh.uv -e` | 装完重开终端 |
| Python 3.12（可选） | <https://www.python.org/downloads/> | uv 第一次会从 GitHub 下载 Python；网络慢时先装官方 3.12，uv 会直接用它 |
| Microsoft Edge | Win10/11 自带 | 采集用，不需要另外下载 Chromium |
| Claude Code（如果继续用） | 官方安装方式 | 在项目目录运行，会自动读取 `CLAUDE.md` |

## 2. 取代码并自检

```powershell
# 项目路径不要有中文和空格
cd D:\code
git clone https://github.com/cin330/douyin_Agent.git
cd douyin_Agent
uv sync
uv run pytest -q                           # 应该全部通过
uv run python scripts/check_env.py --api   # 浏览器通道应显示 msedge；--api 需要先填好 Key
```

## 3. 数据怎么办（`data/` 不在 git 里）

**方案 A：在 Windows 上重新采集（推荐）**。这本身就是 Phase 5 要验证的事：
`uv run douyin-agent ui` →「初始配置」填 Key →「记忆同步」扫码登录（会弹出 Edge）→ 采集 → 建库。

**方案 B：把 Linux 上的数据搬过去**，省掉重新给视频归类、生成画像的时间和费用。先关闭界面和所有 `douyin-agent` 命令，再复制：

| 复制 | 不要复制 |
|---|---|
| `data/app.db`（消息、知识库、视频主题、画像缓存都在里面） | `data/collector/browser_profile/`：Linux 上 Chrome 的登录态，在 Windows 的 Edge 上用不了，要重新扫码 |
| `data/raw_jsonl/`（导出的原始文件，重新建库要用） | `data/collector/browser_channel.txt`：让程序在 Windows 上重新选择 Edge |
| `data/my_profile.md`（个人画像，含你的手动补充） | `data/backup/`：历史清理前的备份，含敏感内容 |
| `data/reports/`（可选） | `data/models/`：第一次用时会自动下载 |
| `data/collector/chat.db`（可选，只在需要重新导出时用） | `data/config.yaml`：里面有 API Key，在 Windows 界面里重新填一遍更安全 |

用 U 盘或局域网拷贝，**不要通过网盘、聊天软件或 git 传**，里面全是聊天记录。

## 4. 到 Windows 后先验证（Phase 0 延后的项目）

（2026-11-27 在 Windows 11 上全部通过，问题和修复见 `docs/spike-notes.md` 第 5 节。）

- [x] `check_env.py` 全部通过，浏览器通道是 `msedge`
- [x] `douyin-agent ui` 能打开界面，首次启动会自动打开浏览器
- [x] 扫码登录：弹出 Edge、扫码成功
- [x] 刷新会话列表 → 采集 1 个会话 → 建库 → 在「栖语 AI」提问，答案带出处
- [x] 后台任务期间不会弹出黑色命令行窗口（`core/tasks.py` 用了 `CREATE_NO_WINDOW`）
- [x] 遇到的报错都记到 `docs/spike-notes.md` 第 5 节

## 5. 接下来的两个阶段

**Phase 5：采集器完善 + Windows 适配**（采集主流程已在 Phase 1 之后提前完成）
- [ ] 方案 B：按视频 ID 查视频详情，给没有标题的分享视频（真实数据里约 28%）补主题
- [x] 会话名带逗号时采集失败：worker 改成逐个传 `--name=昵称`，界面里带逗号的群聊也能选了
- [x] 补全没有转写的语音：`douyin-agent voices`（界面「④ 知识库维护 → 补全语音转写」），调用上游的历史语音回填，
  有新转写才重新导出、导入。真实数据里 22 条语音采集时已全部转写，这个功能是给失败的情况兜底，**待真实账号验证**
- [x] Cookie 导入作为备用登录方式：界面「① 登录抖音 → 扫码登录不了？」或 `douyin-agent cookie-login 文件`，
  支持 Cookie 字符串、扩展导出的 JSON、cookies.txt。已用系统 Edge 验证写入后重启浏览器仍在（假 Cookie，没连抖音），
  **用真实 Cookie 采集待验证**
- [x] 采集限速、常见错误翻译成中文提示：`core/collector/errors.py` 把浏览器被占用、找不到 Edge、断网、登录失效、
  验证码、页面改版、会话没找到等翻译成「💡」提示，界面醒目显示；会话之间 1～3 秒、批之间稍等；
  抖音接口返回 401/403/429 时停止采集，已采的照常导入。**被拒时抖音实际返回什么，待真实账号确认**
- [ ] 采集提速（用户反馈慢）：已登录不开首页、私聊 short_id 缓存、增量采集没有新消息时 4 页就停、`[计时]` 分步耗时。
  代码和假数据测试已完成，**待真实账号验证**（见 `core/collector/upstream/UPSTREAM.md` 第 4 条）。
  2026-12-02 第一次全量采集一个 5319 条的私聊共 175 秒（拉消息 74 秒：每次请求 50 条、只能一页接一页；建库 67 秒）。
  第二轮：不下载语音音频、找到要采的会话就不再滚动会话列表（UPSTREAM 第 9 条）；向量化前按长度排序
  （同样的数据从 11～28 秒降到 5～6 秒，向量不变）；视频归类并发 4→8、按并发平均分批；建库结果里写出各阶段耗时。
  不做（用户决定，2026-12-02）：每次请求 50 条改成 100 条、同时发多个请求，避免账号风控风险
- [x] 上面第 4 节的 Windows 实测

**Phase 6：一键启动 + 打包 + 新手试用**：见 PLAN.md 第 7 节 Phase 6。
