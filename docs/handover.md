# 抖音记忆助手项目交接 · 2026-12-16

**下一步先用虚构旧库验证 Tauri 窗口，再用干净的 Windows 10/11 验收安装包。** 当前是 0.2.0 开发快照。前端可以独立演示，Rust 核心已通过非桌面测试，Windows 安装与原地升级仍待实测。本次推送不发布版本。

## 1. 接手入口

| 工作范围 | 代码与约定 |
| --- | --- |
| Vue 界面 | [前端说明与预览](../frontend/README.md) · [四个页面](../frontend/src/views) · [Pinia 状态](../frontend/src/stores)。浅粉、深黑主题，图表沿用蓝橙。 |
| 桌面通信 | [bridge.ts](../frontend/src/api/bridge.ts) 集中调用 20 个命令，[types.ts](../frontend/src/api/types.ts) 定义字段。[Tauri 入口](../src-tauri/src/lib.rs) 注册命令、托盘与单实例。改协议时同步检查两端的接口测试。 |
| 本地引擎 | [douyin-core](../src-tauri/crates/douyin-core/src) 负责 SQLite、FTS5、Candle、检索、问答和统计。[douyin-cli](../src-tauri/crates/douyin-cli/src/main.rs) 提供自动化验证入口。 |
| 采集与回退 | [Python 采集器](../core/collector) 通过独立进程输出 ChatLab JSONL。[旧版入口](../app.py) 保留用于对照。当前仍依赖 Python 采集，不要删除 Sidecar。 |
| 验证与发布 | [自动化工作流](../.github/workflows) · [评测脚本](../scripts) · [阶段计划](../plan.md) · [协作和隐私规则](../agent.md)。旧 Python 测试已从本次快照移除，可在 [此前的提交](https://github.com/cin330/douyin_Agent/tree/a75a5ba1af88a1a45cc1cc9a6fc4af8f24123082/tests) 查阅原断言。 |

## 2. 从干净检出开始

以下脚本分别从仓库根目录启动。前端本次使用 Node 24、Corepack 和 pnpm 10.34.4。Python 使用 uv 与 3.12，Rust 使用稳定版工具链。首次安装依赖需要网络或已填充的缓存。

### 浏览器演示

```sh
cd frontend
corepack pnpm install --frozen-lockfile
corepack pnpm type-check
corepack pnpm test:unit
corepack pnpm build
corepack pnpm dev:demo
```

打开 <http://localhost:1420/>。在浏览器中使用固定样本，刷新后重置会话。不要输入真实密钥或 Cookie。桌面开发使用 5173 端口，是否启用真实 IPC 由 Tauri 运行环境决定。

### 离线验证与旧库对拍

以下使用 Bash。Windows Git Bash 下 CLI 路径追加 `.exe`。临时目录只放虚构样本，测试结束后可清理。请在设置数据目录的同一个终端中执行后续命令。

```bash
set -e
uv sync --locked
export DOUYIN_AGENT_DATA_DIR="$(mktemp -d)/fixture"
uv run ruff check .
uv run python scripts/privacy_check.py
uv run python scripts/gen_fake_data.py --out "$DOUYIN_AGENT_DATA_DIR"
uv run python scripts/eval_retrieval.py --k 8 --data-dir "$DOUYIN_AGENT_DATA_DIR" --offline-embedder
cargo test --locked --workspace --no-default-features --manifest-path src-tauri/Cargo.toml
cargo build --locked -p douyin-cli --manifest-path src-tauri/Cargo.toml
uv run python scripts/parity_check.py run-rust --rust-bin src-tauri/target/debug/douyin-agent-rs
```

对拍脚本自建临时目录，校验只读打开前后哈希、重复导入、消息、块 ID、脱敏和统计。虚构库使用确定性哈希向量，仅适合测试。要测真实模型请使用另一份临时目录和 [Candle 压测协议](candle-bench-protocol.md)，不要在旧库上切换模型或强制重建。

### 桌面联调

先完成前端构建，安装 Tauri CLI v2 与平台开发依赖，确保终端能直接执行 `pnpm`。Linux 需 GTK 3 与 WebKit2GTK 4.1 开发包。沿用上面的虚构数据目录，确认路径后执行。

```sh
echo "${DOUYIN_AGENT_DATA_DIR:?请先设置独立的虚构数据目录}"
cargo test --locked --workspace --manifest-path src-tauri/Cargo.toml
cargo tauri dev
```

首次只打开记忆库，检查概览与统计。完成只读前后比对再进入对话页，因为读取会话可能迁移旧历史。旧版 Python 可在另一份独立虚构目录运行 `uv run douyin-agent ui`。两端不要同时写入同一数据库。

## 3. 本次验证结果

| 检查 | 结果与适用范围 |
| --- | --- |
| Vue | 类型检查、28 项单测、生产构建通过。模拟 IPC 不覆盖原生窗口。 |
| Rust | Linux 隔离副本中关闭 desktop 特性，21 项通过，含核心单测 17 项、集成测试 2 项、进度测试 1 项、IPC 契约 1 项。IPC 测试单独禁用系统凭据写入。 |
| 两处编译修复 | 采集取消使用已有的取消截止时间判断，视频标题与话题遵循脱敏开关，覆盖本地和远程模型。另用临时模拟子进程和本地模拟模型验证了正常退出、取消、开关两种状态。这两项临时验证未加入仓库。 |
| Python 与对拍 | Ruff、CLI 帮助、隐私扫描、Sidecar 打包演练、10 题离线检索与 Python ↔ Rust 调试版逐字段对拍通过。打包演练未安装 Windows 运行时。 |
| 模型性能 | [此前的 Linux 报告](performance-report.md)记录混合长度 3,900 块向量化 20.01 秒、3,906 块端到端建库 29.19 秒、25 题 Recall@8 为 98%。本次未重跑完整压测，不能据此推断 Windows 实机速度。 |

## 4. 待验收清单

1. **首次同步**。在空缓存、空数据库下验证登录与刷新。[会话列表](../src-tauri/src/commands/sync.rs)当前读取缓存和数据库，核对是否实际调用采集器的 `list`。验证含逗号群名、增量导出、取消后历史完整性与续跑。
2. **旧版迁移**。用 SQLite 在线备份接口制作一致性副本，避免遗漏 WAL。检查旧安装目录识别、配置未知字段、向量数量、历史来源与技能。重点覆盖 [历史迁移](../src-tauri/crates/douyin-core/src/chatlog.rs) 读取失败、损坏 JSON、备份失败及再次启动。当前部分失败路径仍会写入已迁移标记。验证失败时先停用写入，保留失败现场，在新目录恢复升级前副本并切回旧版。
3. **任务与问答**。从导入到统计、关键词、向量完成逐阶段核对进度和可用性。验证取消、切换会话、断流、数据库失败和重启。特别检查 [流式命令](../src-tauri/src/commands/chat.rs) 是否对每次请求只发送一次结束或错误事件，防止界面一直等待。
4. **桌面与安装**。查看 [CI](../.github/workflows/ci.yml) 的 Ubuntu、Windows 结果。先手动运行[安装包工作流](../.github/workflows/release.yml)获取 NSIS 产物，验证中文和空格路径、单实例、托盘、通知、模型、采集子进程、旧版升级和卸载保留数据。记录安装包体积、首屏耗时和内存。当前 WebView2 配置为 `downloadBootstrapper`，缺少运行时时需要联网。推送 `v*` 标签会触发发布，联调期间不要打发布标签。
5. **后续接口**。自定义技能列表、本地模型下载状态、凭据托管状态与数据清理尚需双方确认协议。采集器替换、量化与其他平台分发另行评估。

**隐私边界**　默认仅用虚构数据与模拟服务。真实账号采集、真实数据副本和外部模型调用需要单独授权。仓库不包含本机数据库、登录态、真实密钥、模型权重或构建产物。不要把这些内容写进问题报告、截图、测试日志或 Git。
