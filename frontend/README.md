# 栖语 · Vue 前端

使用 Vue 3、TypeScript、Vite、Pinia、Vue Router 和原生 CSS。浅色和深色主题共用弥散渐变背景、半透明面板和蓝橙消息图例。概览用 SVG 绘制折线，用 HTML 按钮实现月份选择、热力图和联系人排行。ECharts 仅在打开「互动分析」时加载。

[浅色预览](previews/light.png) · [深色预览](previews/dark.png)

## 记忆空间

- 顶部四个数字汇总当前筛选范围。下方两张彩色卡展示所选月份的收发量及占比，默认选中范围内消息总数最高的月份。选月份只更新读数，不改变联系人排行和热力图的统计范围。
- 悬停可预览，点击或轻触月份可固定选择。用 Tab 进入趋势图后，左右方向键切换月份，Home / End 跳到首尾。切换折线与堆叠柱状图保留当前月份。
- 在 [tokens.css](src/tokens.css) 中统一调整两套主题。`--glass` 和 `--edge` 控制面板与描边，`--sent` 和 `--received` 控制收发卡，`--radius`、`--gap` 和 `--pad` 控制圆角与间距。
- [DotNumber](src/components/DotNumber.vue) 接收非负整数 `value`，用 5 × 7 圆点显示每一位。组件保留可供读屏的文本，仅改变状态发生变化的圆点透明度，遵循系统减少动态效果的偏好。

## 运行

在仓库根目录运行以下命令。本次使用 Node 24 和 pnpm 10，未全局安装 pnpm 时可用 Corepack。

```sh
cd frontend
corepack pnpm install --frozen-lockfile
corepack pnpm dev:demo
```

打开 <http://localhost:1420/>。浏览器以虚构数据演示四个页面，刷新后重置，仅保留主题偏好。演示模式使用固定回答和模拟进度，文件选择只读取文件名。请勿填入真实密钥、Cookie 或聊天数据。报告导出会下载一份示例 HTML。

- Ctrl+B 收起或展开桌面侧栏，Ctrl+K 新建对话。
- 回车发送，Shift+回车换行。Esc 关闭弹窗或抽屉。
- Tab 进入热力图，方向键移动，回车查看该时段原文。

## 桌面端对接

`pnpm --dir frontend dev` 严格监听桌面壳配置的 `http://localhost:5173`。由桌面端启动该命令时，独立预览可用上方的 `dev:demo` 避免竞争端口。两个端口均按运行环境选择桥接实现，端口本身不决定数据来源。若桌面环境只有 Corepack，需确保启动桌面壳的进程也能找到 `pnpm` 命令。

构建目录为 `frontend/dist`，使用哈希路由。栖语的[头像原图](../docs/brand/qiyu-heroine.png)用于桌面端、聊天头像和网页图标。桌面端窗口图标、安装包和快捷方式共用 [app.ico](public/app.ico)，包含 16、24、32、48、64、128、256 像素。另有 [PNG 图标](public/icon-512.png)。现有 Windows Inno Setup 构建脚本复制同一份 ICO。Tauri 打包配置由桌面端维护。

[bridge.ts](src/api/bridge.ts) 集中处理 Tauri 命令、Channel 与窗口拖放。参数和返回类型见 [types.ts](src/api/types.ts)，虚构返回示例见 [demo.ts](src/api/demo.ts)。检测到桌面环境后禁用演示模块。命令暂缺时保留可用数据并给出中文提示。

| 接口 | 约定 |
| --- | --- |
| `get_overview` | 只读。返回消息数、会话数、索引片段数、建库时间和降序年份。首次显示最新一年。详细统计未接通时展示全库概览。 |
| `get_stats`、`get_slot` | 年份为 null 表示全部。星期从周一 0 到周日 6，小时从 0 到 23。月度键形如 2026-01。 |
| `get_config`、`save_config`、`test_llm_connection`、`list_models` | 读取时只返回 hasKey。未提交新密钥时仅同服务地址可沿用原密钥。服务端合并配置时保留未知字段。 |
| `login`、`list_conversations`、`choose_files` | 省略 Cookie 表示扫码。会话使用独立 ID，文件选择和桌面拖放传入本机路径数组。 |
| `start_task`、`cancel_task` | 启动后返回任务 ID。onProgress 推送 0–100 的进度，可附带阶段 phase、计数 done/total、速度 speed 和剩余时间 remaining。取消后等待 cancelled 或其他终态。 |
| `get_profile`、`save_profile`、`get_report`、`export_report` | 画像草稿仅存本次运行的内存。画像生成使用 profile 任务，完成后重读。报告预览接受自包含 HTML，在禁用脚本与外部资源的沙箱中展示。桌面导出由宿主写入本机报告目录。 |
| `list_sessions`、`delete_session`、`ask_stream`、`get_chunk_context` | 会话 ID 由客户端创建。历史保存由宿主负责。ask_stream 返回任务 ID，onEvent 依次推送 meta、delta 和 done 或 error。引用从 1 开始，对应 sources 数组。上下文返回按时间排列的消息，命中行带 hit。 |

时间戳使用秒，字段使用 camelCase。技能选择暂用七个内置技能的中文名称。切换会话后取消原任务并丢弃迟到事件。桌面端负责脱敏、历史迁移、技能文件解析与安全存储。错误信息请使用可直接展示的中文，包含可执行的下一步，避免携带原始凭据或聊天内容。

### Stage 0 与 Stage 2 联调记录

- 首次打开 `#/memory` 时，有数据的库只调用 `get_overview` 和 `get_stats`，空库只调用 `get_overview`。核验只读性时应先完成数据库快照比对，再打开「栖语 AI」或点击「读取历史对话」。这两个入口会触发 `list_sessions`，宿主可能在此时迁移旧历史。
- 切换服务地址且未填写新密钥时，若本机仍保存密钥，前端会在请求模型列表或测试连接前拦截。选择移除密钥后需确认保存，提交 `hasKey: false`。宿主也应在实际发起请求前核对保存密钥对应的服务地址，防止并发修改配置后误用凭据。
- 同步提交独立 ID 数组，搜索和全选均以完整名称匹配。没有联系人限制的问答省略 `contacts`。对话技能为空表示使用默认设置。联系人卡片的回复时长按宿主返回的中位数展示，0 表示数据不足或舍入为零，界面显示短横线。
- 现有 20 条命令尚未约定自定义技能列表、本地模型下载状态、凭据管理器状态及清库操作。前端未自行调用未约定的命令。桌面端与跨端验证可复用 [桌面接口测试](src/api/desktop.test.ts) 中的请求和事件样例。

## 验证范围

在 `frontend/` 目录执行，Corepack 会使用该目录中声明的 pnpm 版本。

```sh
corepack pnpm type-check
corepack pnpm test:unit
corepack pnpm build
```

2026-12-16 的独立前端快照通过类型检查、28 项测试和生产构建。测试覆盖 Tauri 模拟 IPC、空库、服务地址切换与后台任务进度。Chrome 预览覆盖主题、四个页面、六个统计标签、任务取消、流式问答、引用展开与报告下载。真实 Tauri 通信、数据库只读性、Windows 安装、模型推理、真实采集、历史迁移与持久化仍待桌面端联调。
