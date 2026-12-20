# Phase 8 · 本地应用锁、定时增量同步、系统治理与自定义数据存放位置 交付验收文档

> **对应规划**：`upgrade-roadmap-v3.md` 第 3 节（Phase 8）+ 用户追加需求「自定义数据存放位置」
> **交付分支**：`cin330/7`

---

## 1. 核心交付清单

### 1.1 自定义数据存放位置与安全迁移（`douyin-core/src/config.rs` + `SetupView.vue`）
- **引导指针与优先级**：
  - 引导文件 `data_location.json` 存放于用户本地配置目录（Windows `%LOCALAPPDATA%\DouyinAgent\data_location.json`、macOS `~/Library/Application Support/DouyinAgent/data_location.json`、Linux `~/.config/DouyinAgent/data_location.json`）；
  - `Paths::resolve()` 解析顺序：`DOUYIN_AGENT_DATA_DIR` 环境变量（最高优先级，保障 CLI 与对拍测试隔离） → 用户自定义引导路径 → 默认 `<root>/data`。
- **安全迁移与热切换**：
  - 支持在「模型设置 › 数据存放位置」通过原生目录选择器挑选目标文件夹，并勾选是否将现有数据一并迁移；
  - 迁移前严格校验非空、绝对路径、禁止 `..` 路径穿越、禁止将当前目录迁入自身子目录或父目录，并执行写入权限探针；
  - `app.db` 通过 SQLite Online Backup API（`db::backup_to`）做 WAL 一致性快照；迁移前读取系统凭据管理器托管密钥，迁移后按新目录重新托管，避免换目录后 API Key 丢失；
  - `AppState` 支持运行时热切换 `Paths` 并卸载旧向量模型缓存，无需强制重启即可生效；随时支持「恢复默认目录」。

### 1.2 本地应用锁、Windows Hello 与 MCP 全链路联锁（`douyin-core/src/security.rs` + `mcp.rs` + `AppLockScreen.vue`）
- **密码哈希与凭据隔离**：
  - 纯 Rust RFC 2898 `PBKDF2-HMAC-SHA256`（16 字节随机盐、120,000 次迭代、常时间比较），保存于 `<data>/security/app_lock.json`；
  - 支持首次设置、修改密码、关闭应用锁、空闲自动锁定（仅手动 / 5 / 15 / 30 分钟）、`Ctrl+Shift+L` 与托盘菜单「立即锁定」。
- **Windows Hello 可选解锁**：
  - Windows 平台接入 WinRT `UserConsentVerifier`，验证取消或设备未配置时友好提示并无缝回退至应用密码。
- **「忘记密码」安全重置**：
  - 需明确二次勾选确认；重置时清空已保存的模型 API Key（系统凭据管理器 + YAML）与采集器浏览器登录态/Cookie（`<data>/collector/`），**完整保留 `app.db` 聊天记录、心象与报告**。
- **全链路隐私护盾**：
  - 应用锁锁定时：桌面端所有数据/同步/问答/配置/随手帮回 IPC 命令一律拒绝访问（仅放行解锁与重置相关命令）；
  - 同步写入 `<data>/security/lock.state`，本地只读 MCP Server 在每次 `tools/call` 入口检测锁定状态并立即拒绝任何只读查询。

### 1.3 关闭窗口行为与开机自启（`lib.rs` + `security.rs`）
- `AppConfig.desktop` 新增 `close_action: "ask" | "tray" | "exit"` 与 `launch_on_startup: bool`（全字段 `#[serde(default)]` + `update_section` 持久化）；
- 后台有活跃同步/建库/心象任务时仍优先隐藏到系统托盘保护数据；空闲时按 `close_action` 行为执行（`ask` 弹出「最小化到托盘 / 直接退出 / 记住我的选择」弹窗）；
- Windows 开机自启写入当前用户级 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`（`QiyuDesktop`），无需管理员权限。

### 1.4 定时增量同步 & 失败单条重试（`douyin-core/src/scheduler.rs` + `db.rs` + `SyncView.vue`）
- `db.rs` 纯增量 `CREATE TABLE IF NOT EXISTS` 新增 `sync_schedules`、`sync_runs`、`sync_attempts` 三张表（不影响既有表结构与 Python ↔ Rust 黄金对拍）；
- 桌面端常驻后台每分钟巡检到期计划（仅在解锁且无活跃后台任务时触发），执行增量采集 → 导入 → 可选增量建库并发送完成通知；
- 每次同步按会话独立隔离执行并落库记录；部分会话失败时不影响其余会话，「记忆同步 › 同步记录」支持**「仅重试失败会话」**与逐条**「单条重试」**，绝不重复拉取已成功会话。

### 1.5 存储空间透视、统一网络代理、一键诊断探针与安全更新（`net.rs` + `system.rs` + `updater.rs` + `release.yml`）
- **存储空间透视与清理**：统计 6 大类磁盘占用（`app.db`、`media/`、`models/`、`collector/`、`reports/`、`logs/`），一键清理可再生缓存（日志、更新残留、采集导出中转、`*.tmp`），严禁触碰数据库、配置、媒体与浏览器登录态；
- **统一网络代理（`AppConfig.network`）**：支持 `system` / `direct` / `custom`（白名单校验 `http://` / `https://` / `socks5://` / `socks5h://`），全面接入 LLM、Fast LLM、Reranker、Embedding（含 HF 模型下载）与检查更新；
- **一键诊断自检探针（5 项）**：① 数据目录读写与 `app.db` `PRAGMA quick_check`；② 本地 Candle 模型存在性与 FP32/INT8 精度状态；③ 采集 Sidecar Python 与运行库 DLL 预检；④ 代理合法性与主 LLM 连通性；⑤ 随手帮回全局快捷键状态，逐项返回 `ok / warn / error` 与修复指引；
- **检查更新增强**：`.github/workflows/release.yml` 自动生成并上传 `SHA256SUMS.txt`；`updater.rs` 支持解析 `SHA256SUMS.txt`、HTTPS 镜像源列表测速回退至 GitHub 官方直连、应用内流式下载进度条、SHA-256 严格核验（篡改自动丢弃并切下一源）及校验完成后安全拉起安装程序。

---

## 2. 自动化验证记录

- **前端检查与构建**：`vue-tsc --noEmit`、`vitest run`（含 `desktop.test.ts` 与 `governance.test.ts`）、`vite build`。
- **隐私红线与 Python 静态检查**：`uv run python scripts/privacy_check.py`、`uv run ruff check .`。
- **Rust / Tauri / 跨语言对拍（GitHub Actions CI）**：覆盖 Ubuntu 与 Windows 平台的 `douyin-core` 单元测试（`config` 自定义目录迁移、`security` PBKDF2/忘记密码/MCP 联锁、`scheduler` 调度与失败过滤、`net` 代理白名单、`system` 存储清理与 5 项探针、`updater` SHA-256 与镜像回退）、`ipc_contract_tests` 端到端契约测试及 Python ↔ Rust 黄金对拍。
