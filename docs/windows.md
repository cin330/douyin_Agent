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
`uv run douyin-agent ui` →「初始配置」填 Key →「导出与同步」扫码登录（会弹出 Edge）→ 采集 → 建库。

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
- [x] 刷新会话列表 → 采集 1 个会话 → 建库 → 在「智能对话」提问，答案带出处
- [x] 后台任务期间不会弹出黑色命令行窗口（`core/tasks.py` 用了 `CREATE_NO_WINDOW`）
- [x] 遇到的报错都记到 `docs/spike-notes.md` 第 5 节

## 5. 接下来的两个阶段

**Phase 5：采集器完善 + Windows 适配**（采集主流程已在 Phase 1 之后提前完成）
- [ ] 方案 B：按视频 ID 查视频详情，给没有标题的分享视频（真实数据里约 28%）补主题
- [ ] 会话名带逗号时采集失败（`--names` 按逗号分隔）
- [ ] 补全没有转写的语音（上游有 `--transcribe-voices`）
- [ ] Cookie 导入作为备用登录方式
- [ ] 采集限速、常见错误翻译成中文提示（登录失效、页面改版）
- [x] 上面第 4 节的 Windows 实测

**Phase 6：一键启动 + 打包 + 新手试用**：见 PLAN.md 第 7 节 Phase 6。
