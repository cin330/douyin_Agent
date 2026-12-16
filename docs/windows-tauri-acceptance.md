# Windows 10/11 洁净环境验收手册（Tauri v2 + NSIS · Stage 3）

> 本文档对应 [plan.md](../plan.md) Stage 3 与 [项目交接文档](handover.md) 第 4 节，面向 **新版 Tauri v2 + Vue 3 + Rust Candle + 精简便携 Python Sidecar** 安装包验收。旧版 Python + Streamlit 验收记录仍保留在 [windows.md](windows.md)。

---

## 1. Windows 侧已验证基线（2026-12-16 实测）

| 项目 | 实测结果 | 备注 |
| --- | --- | --- |
| 精简便携采集 Sidecar（`--portable`） | 未压缩 **167.12 MB**（代码 `0.24 MB` + 独立 Python 3.12.14 与 13 包 `166.85 MB`），ZIP 压缩 **61.17 MB** | 低于 Linux venv 的 `271.41 MB`；NSIS LZMA 实包预计更小 |
| Sidecar 中文+空格路径搬家冒烟 | `IMPORTS_OK`（`playwright` / `httpx` / `cryptography` / `certifi` / `truststore` / `core.collector.worker`） | 剥离宿主机 `PYTHON*` 环境变量后通过 `-E -s -X utf8` 启动 |
| Windows Python 离线脚本（`cp1252`） | `gen_fake_data.py`、`eval_retrieval.py`、`build_collector_sidecar.py` 全部退出码 `0` | 10 题离线评测 Hit@8 / Recall@8 `100%` / MRR `1.0000` |
| Vue 3 前端（Windows Node 22 + pnpm 10.34.4） | `type-check`、`test:unit`（30/30）、`build` 全部通过 | 修复了 Windows Vitest `file:///avatar.jpg` 路径解析问题 |

---

## 2. 获取待验收 NSIS 安装包

联调验收期间**不要推送 `v*` 标签**（会触发正式 Release）。请按以下方式获取安装包：

1. 在 GitHub Actions 中确认 [ci.yml](../.github/workflows/ci.yml) 的 `ubuntu-latest` 与 `windows-latest` 全部通过；
2. 手动运行 [release.yml](../.github/workflows/release.yml)（`workflow_dispatch`，`build_legacy_python=false`）；
3. 从工作流 Artifacts 下载 `DouyinAgent-Tauri-NSIS` 中的 `*-setup.exe`。

---

## 3. 洁净 Windows 10/11 虚拟机逐项验收流程

> **隐私红线**：全程使用独立虚构数据目录与模拟/测试配置，绝不在截图、日志或问题单中记录真实聊天、账号、Cookie 或 API Key。

### 步骤 A：准备虚构旧版数据目录（验证原地升级与只读保护）

```powershell
powershell -ExecutionPolicy Bypass -File scripts\verify_windows_install.ps1 `
  -Phase PrepareLegacy `
  -DataDir "$env:TEMP\抖音 验收旧库"
```

脚本会自动完成：
- 生成 WAL 模式 `app.db`、`config.yaml`（附带未知自定义字段 `custom_legacy_marker`）、`my_profile.md`、`chat_history.json`；
- 用 SQLite Online Backup API 制作升级前一致性副本（`*.pre_upgrade_backup`）并记录内容 SHA-256。

### 步骤 B：中文 + 空格路径安装与包体核查

1. 双击 `*-setup.exe`，将安装路径修改为含中文与空格的目录，例如：
   `%LOCALAPPDATA%\抖音记忆助手 验收测试`
2. 确认：
   - 无需管理员权限（`installMode: currentUser`）；
   - 安装过程无 VC++ DLL 缺失报错；
   - 若虚拟机未安装 WebView2 运行时，记录 `downloadBootstrapper` 联网引导耗时（需联网）。
3. 运行自动化资源与 Sidecar 校验，同时记录各组件体积：

```powershell
powershell -ExecutionPolicy Bypass -File scripts\verify_windows_install.ps1 `
  -Phase InspectInstall `
  -InstallDir "$env:LOCALAPPDATA\抖音记忆助手 验收测试" `
  -InstallerExe "C:\path\to\抖音记忆助手_0.2.0_x64-setup.exe"
```

### 步骤 C：只读打开旧库与冷启动/内存测量

1. 在同一终端设置 `$env:DOUYIN_AGENT_DATA_DIR = "$env:TEMP\抖音 验收旧库"` 后启动安装目录下的主程序 `.exe`；
2. 确认**无黑色命令行窗口弹出**，记录冷启动到首屏「我的记忆库」可操作耗时（目标 `< 0.5 s`）及任务管理器空闲内存；
3. 先停留在「我的记忆库」切换年份（2024 / 2025 / 全部年份），不要点击「读取历史对话」；
4. 关闭主程序，运行只读校验脚本，确认旧库内容哈希 **0 变化**：

```powershell
powershell -ExecutionPolicy Bypass -File scripts\verify_windows_install.ps1 `
  -Phase VerifyReadOnly `
  -DataDir "$env:TEMP\抖音 验收旧库"
```

### 步骤 D：全链路交互与桌面原生能力验收

重新启动主程序（仍指向虚构目录或将其拷贝至 `<InstallDir>\data\` 测试原地目录识别）：

- [ ] **单实例防多开**：主程序运行期间再次双击桌面快捷方式，确认直接唤醒已有窗口而非拉起第二个实例；
- [ ] **旧版会话迁移**：进入「智能对话」，点击读取历史对话，确认旧 `chat_history.json` 正确迁入并生成 `.json.bak` 备份；重启应用后不重复导入；清空会话后再重启不回填；
- [ ] **同步与导入**：拖放/选择虚构 `.jsonl` 导入，观察分阶段进度条（消息导入 → 关键词索引 → 语义向量 → 全部就绪）、速度与剩余时间，测试迷你条收起与中途取消 + 断点续跑；
- [ ] **关窗最小化到托盘与系统通知**：后台建库运行中点击窗口关闭按钮，确认隐藏到系统托盘并弹出中文提示；任务完成/失败后收到 Windows 系统通知，托盘左键可重新唤出主窗口；
- [ ] **配置与凭据**：在「模型设置」保存一次隐私开关，核对 `config.yaml` 中 `custom_legacy_marker` 仍完好保留；确认移除已保存密钥需二次确认；
- [ ] **流式对话与引用溯源**：发起提问，验证 `[1]` 引用胶囊可打开右侧原文抽屉并向上/向下展开前后 20 条原文；中途点停止或切换会话后不卡死在等待态；
- [ ] **画像与年度报告**：预览并保存手动编辑的「AI 眼中的你」，切换并导出离线 HTML 年度报告。

### 步骤 E：卸载保留用户数据验证

1. 将虚构数据复制到 `<InstallDir>\data\`（确认其中包含 `app.db` 与 `config.yaml`）；
2. 通过 Windows「应用和功能」或安装目录卸载程序卸载「抖音记忆助手」；
3. 运行卸载校验脚本，确认 `<InstallDir>\data\` 完好无损：

```powershell
powershell -ExecutionPolicy Bypass -File scripts\verify_windows_install.ps1 `
  -Phase VerifyUninstall `
  -InstallDir "$env:LOCALAPPDATA\抖音记忆助手 验收测试"
```

---

## 4. 异常回退流程（若升级验收失败）

1. 立即退出新版应用，停止对目标数据目录的一切写入；
2. 保留失败现场目录（便于排查日志 `data/logs/` 与 `meta` 表状态）；
3. 将 `*.pre_upgrade_backup` 中的 `app.db`、`config.yaml`、`chat_history.json` 恢复到新目录，并切回旧版 `0.1.4` 确认可正常打开。

---

## 5. 实机验收结果记录（2026-12-16 Windows 11 x64 实测，Run `49791976448` / 提交 `a5c290e`）

| 指标 | 实测结果 | 测试机器 / 系统版本 |
| --- | --- | --- |
| Windows Tauri 主程序体积（`douyin-agent-desktop.exe`） | **`25.39 MB`** | Windows 11 x64（2026-12-16） |
| Windows 独立 CLI 体积（`douyin-agent-rs-windows-x86_64.exe`） | **`14.75 MB`** | Windows 11 x64（黄金对拍 100% 通过） |
| 预置 Candle 模型体积（`models/candle/`） | **`91.81 MB`** | Windows 11 x64 |
| 精简采集 Sidecar 体积（安装后 / 压缩） | **`168.44 MB` / `61.17 MB` (ZIP)** | Windows 11 x64（中文空格路径隔离冒烟通过） |
| 完整 Windows NSIS 安装包大小（`抖音记忆助手_0.2.0_x64-setup.exe`） | **`91.95 MB`**（安装后目录总占用 `285.74 MB`） | Windows 11 x64（较旧版 ~230 MB 降 60%） |
| 冷启动到主窗口就绪 | **`1,038 ms`**（首次 WebView2 冷启动，无黑框/无缺 DLL） | Windows 11 x64 |
| 桌面端主进程空闲内存（工作集） | **`87.82 MB`** | Windows 11 x64 |
| 自动化验收项结论 | 中文+空格安装、Sidecar 隔离冒烟、单实例防多开、旧 WAL 库只读 0 哈希变化、`config.yaml` 未知字段保留、卸载保留 `data/` **全部通过** | 仅剩无 WebView2 洁净机联网引导与 UI 交互人工目视复验 |
