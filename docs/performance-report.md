# 抖音记忆助手 Rust 内核性能与质量回归报告

> 报告日期：2026-12-16
>
> 所有压测与质量回归均在**独立临时目录 + 纯虚构 ChatLab 样本**上执行，未读取、未修改、未暴露任何真实 `data/` 用户聊天记录。

---

## 1. 测试环境与基线约束

| 项目 | 实测环境配置 |
|---|---|
| 操作系统 / 内核 | Fedora Linux 44（`Linux 7.1.5-201.fc44.x86_64`，`glibc 2.43`） |
| CPU | 13th Gen Intel Core i9-13900HX（24 物理核 / 32 逻辑线程） |
| 内存 | 15 GiB RAM |
| Python 基线 | Python `3.12.16` + `fastembed`（ONNX Runtime CPU FP32） |
| Rust 工具链与构建模式 | `rustc 1.100.1`，`cargo build --release -p douyin-cli`（纯 Rust `candle-core 0.8` + `gemm 0.18` AVX2/SIMD + `rayon 1.10`） |
| 本地向量模型 | `BAAI/bge-small-zh-v1.5`（512 维，CLS 池化，L2 归一化，无查询前缀，512 token 截断） |
| 随机种子与压测协议 | `seed = 20261216`，遵循 [docs/candle-bench-protocol.md](candle-bench-protocol.md)（同进程加载一次 → 预热 `2` 轮 → 正式 `5` 轮取中位数，含批量写 SQLite `chunk_vectors`） |

---

## 2. 结论摘要

| 考核维度 | 目标 | 实测结果 | 判定 |
|---|---|---|---|
| **旧库零重建兼容性** | 余弦相似度接近 1.0，Recall@8 下降 `< 1%` | 10 组文本向量余弦最小值 **`0.999999`**（最大绝对误差 `0.000285`）；25 题完整集 **Recall@8 `98.0%`（下降 `0.0%`） / MRR `0.9800`** | ✅ 达标 |
| **3,900 块本地向量化速度** | 合格 `≥ 50 块/s`（`≤ 78 s`）<br>理想 `≥ 100 块/s`（`≤ 39 s`） | - 压测协议 `mixed 3900`：**`194.86 块/s`**（`20.01 s`），反超 Python ONNX（`187.07 块/s` / `20.85 s`）<br>- 压测协议 `uniform 3900`：**`183.93 块/s`**（`21.20 s`），反超 Python ONNX（`172.40 块/s` / `22.62 s`）<br>- 真实端到端 `douyin-agent-rs build`（3,906 块含切块 + FTS5 + 向量化 + 入库）：**`29.19 s`** | ✅ 超越理想目标 |
| **建库峰值常驻内存** | 受控且不因多线程飙升 | 3,900 块混合长度 12 线程压测峰值 **`795.48 MB`**（与 Python ONNX 的 `794.20 MB` 持平，较 v1 32 线程版的 `4,342.76 MB` 降低 **5.5×**） | ✅ 达标 |
| **多规模 ETL / 切块 / 统计** | 显著快于 Python | 1 万条消息统计提速 **15.53×**（`1190 ms → 76.7 ms`），3 万条消息统计提速 **10.16×**（`2324 ms → 228.9 ms`）；年份切换提速 **7.5–7.6×** | ✅ 达标 |
| **单次混合检索延迟（3,906 块）** | 亚百毫秒流畅交互 | 热态单次检索中位数 **`15.1–20.2 ms`**（较 Python ONNX 的 `16.9–32.2 ms` 快 **1.42×**）；冷态首查 `458–615 ms`（较 Python `1,477 ms` 快 **2.4–3.2×**） | ✅ 达标 |
| **Python ↔ Rust 黄金对拍** | 100% 逐字段一致 | `parity_check.py run-rust` 全部表、SHA-1 块 ID、流式脱敏还原、统计指标 100% 一致；Stage 0 只读旧库内容哈希 0 变化 | ✅ 达标 |

---

## 3. Candle 本地向量化优化演进与 6 组多规模压测

### 3.1 优化演进（从 8.5 块/s 到 194.9 块/s）

1. **初始基线（Candle 0.8 默认 `BertModel`）**：单线程批量推理，3D matmul 逐样本循环 + 每层 4 次 transpose/contiguous 拷贝，64 块 `uniform` 仅 `8.51 块/s`，`mixed` 仅 `6.00 块/s`（推算 3,900 块超过 7 分钟）。
2. **v1 优化（`FastCandleBert` + `gemm` + 32 线程 Rayon）**：
   - 使用 `candle-core` 直接读取 `model.safetensors`，移除冗余的 `candle-nn` / `candle-transformers` 依赖；
   - 预融合 Q/K/V 权重矩阵，预合并 `token_type_embeddings[0]` 到 `position_embeddings`；
   - 零拷贝 strided `gemm::gemm` 计算多头注意力，仅覆盖有效 token 区间 `0..eff_len`；
   - 末层数学等价 CLS-only 裁剪（仅对 `token 0` 计算最后一层 Attention 输出、FFN 与 LayerNorm，精度零损失）；
   - 3,900 块 `mixed` 吞吐飙升至 `254.77 块/s`（`15.31 s`），但暴露两个问题：32 线程并发处理长序列时峰值内存飙升至 **`4,342.76 MB`**，且 `mixed 64` 受单条 512-token 长样本拖尾影响仅 **`22.59 块/s`**（`2,832.87 ms`）。
3. **v2 生产版本（当前代码：Token 预算分桶 + LPT 调度 + 12 线程复用池）**：
   - 按精确 token 长度排序后采用 `MAX_TOKENS_PER_BATCH = 2048` 的动态 token 预算分桶，将 `mixed 64` 的 `padding_ratio` 从 `1.7556` 压到 **`1.2261`**，彻底消除长样本拖尾；
   - 按每批估算计算量从大到小（LPT）分发给 12 线程复用 Rayon 线程池；
   - SQLite `VectorStore::upsert` 统一包裹在 `SAVEPOINT` 事务中，3,900 块批量落盘压至 **`35.8–36.9 ms`**；
   - **结果**：`mixed 64` 提速 **3.71×**（`22.59 → 83.81 块/s`），`mixed 3900` 峰值内存直降 **5.46×**（`4,342.76 → 795.48 MB`），同时 3,900 块吞吐仍稳定在 **`183.9–194.9 块/s`**，全面反超 Python `fastembed` ONNX。

### 3.2 完整 6 组多规模对照表（`eval_candle_compat.py --eval-suite full --scales 64 512 3900 --distribution both`）

| 场景（分布 × 规模） | 引擎 | 中位耗时 | 吞吐（块/s） | 有效 token/s | `padding_ratio` | 分词 / 推理 / 入库（ms） | 峰值 RSS | 模型冷加载 |
|---|---|---:|---:|---:|---:|---|---:|---:|
| `uniform × 64` | Python ONNX | `370.48 ms` | `172.75` | `21,075` | `1.0000` | `6.15 / 360.97 / 1.98` | `492.90 MB` | — |
| `uniform × 64` | **Rust Candle v2** | `782.82 ms` | `81.76` | `9,974` | `1.0000` | `1.56 / 777.08 / 1.19` | **`454.34 MB`** | `174.19 ms` |
| `uniform × 512` | Python ONNX | `2,965.71 ms` | `172.64` | `21,077` | `1.0008` | `52.63 / 2,889.48 / 8.10` | `496.90 MB` | — |
| `uniform × 512` | **Rust Candle v2** | `3,157.53 ms` | `162.15` | `19,796` | `1.0001` | `6.34 / 3,108.62 / 4.35` | `709.88 MB` | `193.41 ms` |
| `uniform × 3900` | Python ONNX | `22,621.18 ms` | `172.40` | `21,172` | `1.0005` | `393.70 / 22,039.04 / 60.27` | `517.93 MB` | — |
| `uniform × 3900` | **Rust Candle v2** | **`21,203.97 ms`** | **`183.93`** | **`22,587`** | **`1.0000`** | `39.12 / 21,048.68 / 36.93` | `851.79 MB` | `170.76 ms` |
| `mixed × 64` | Python ONNX | `496.65 ms` | `128.86` | `11,469` | `1.7556` | `4.95 / 486.18 / 2.09` | `762.42 MB` | — |
| `mixed × 64` | **Rust Candle v2** | `763.66 ms` | `83.81` | `7,459` | **`1.2261`** | `2.23 / 759.99 / 1.54` | **`383.80 MB`** | `178.26 ms` |
| `mixed × 512` | Python ONNX | `2,857.52 ms` | `179.18` | `19,581` | `1.0489` | `46.08 / 2,789.17 / 8.06` | `773.67 MB` | — |
| `mixed × 512` | **Rust Candle v2** | `2,962.03 ms` | `172.85` | `18,890` | **`1.0220`** | `6.03 / 2,943.96 / 4.41` | **`686.04 MB`** | `176.36 ms` |
| `mixed × 3900` | Python ONNX | `20,847.39 ms` | `187.07` | `20,276` | `1.0097` | `337.39 / 20,305.34 / 60.78` | `794.20 MB` | — |
| `mixed × 3900` | **Rust Candle v2** | **`20,014.85 ms`** | **`194.86`** | **`21,119`** | **`1.0019`** | `50.79 / 19,919.55 / 35.81` | `795.48 MB` | `175.43 ms` |

> **说明**：64 块小规模下 Rust 采用批级并行（4~6 个小批次无法喂满 12 线程），因此单批吞吐 `~82–84 块/s`（绝对耗时 `< 0.8 s`），到 512 块与 3,900 块真实建库规模时完全吃满并行度，反超 Python ONNX。

---

## 4. 检索质量回归与旧向量兼容性

使用 `scripts/eval_candle_compat.py --eval-suite full` 在 54 块带干扰数据集、25 道评测题上实测：

| 评测组合 | Hit@8 | Recall@8 | 较 Python 基线变化 | MRR | 备注 |
|---|---:|---:|---:|---:|---|
| Python 基线（ONNX 查 ONNX） | `100.0%` | `98.0%` | — | `0.9800` | 对照基准 |
| **跨引擎（Candle 查 Python 旧向量）** | **`100.0%`** | **`98.0%`** | **`0.0%`** | **`0.9800`** | **老用户升级零重建兼容** |
| 纯 Rust Candle（Candle 查 Candle） | `100.0%` | `98.0%` | `0.0%` | `0.9800` | 全新用户建库与检索 |

- **向量数值一致性**（10 组真实语义文本）：`cosine_min = 0.999999`、`cosine_mean = 0.999999`、`max_abs_diff = 0.000285`、`L2 norm = [1.0, 1.0]`，`meta.embedding_model = "local:BAAI/bge-small-zh-v1.5"` 与旧版完全一致。

---

## 5. 多规模 ETL、切块、统计与混合检索压测

### 5.1 10,000 条与 30,000 条消息导入 / 切块 / 统计对照（`scripts/parity_check.py bench`）

| 样本规模 | 阶段 | Python 3.12 | Rust Release | 加速比 |
|---|---|---:|---:|---:|
| **10,021 条消息 / 3,340 块** | 导入（JSONL → SQLite） | `186.67 ms` | `148.58 ms`（CLI 含进程启动） | **1.26×** |
| | 切块（对话聚合 + SHA-1） | `130.79 ms` | `74.68 ms`（进程内） | **1.75×** |
| | 全量精确统计 | `1,190.40 ms` | `76.67 ms`（进程内） | **15.53×** |
| | 统计页年份切换（5 次均值） | `352.90 ms` | `46.22 ms`（进程内首次计算） | **7.64×** |
| **30,021 条消息 / 10,006 块** | 导入（JSONL → SQLite） | `551.44 ms` | `338.88 ms`（CLI 含进程启动） | **1.63×** |
| | 切块（对话聚合 + SHA-1） | `383.26 ms` | `104.91 ms`（进程内） | **3.65×** |
| | 全量精确统计 | `2,324.46 ms` | `228.89 ms`（进程内） | **10.16×** |
| | 统计页年份切换（5 次均值） | `942.22 ms` | `125.28 ms`（进程内首次计算） | **7.52×** |

### 5.2 端到端 3,906 块全量建库与单次混合检索延迟

在隔离临时目录生成 11,721 条虚构消息（切分为 **3,906 个聊天块**），先用 `douyin-agent-rs` 完整跑通 `import` + `build --no-videos`，再对同一份 3,906 向量 + FTS5 索引库执行 3 组查询 × 10 次热态检索：

- **Rust 端到端实测**：`import` **`195.4 ms`**；`build --no-videos`（切块 + `jieba-rs` 分词 + FTS5 建索引 + 3,906 块 Candle 向量化按 256 块分批断点提交 + 统计卡片）全程 **`29.19 s`**（其中向量化阶段 `28 s`）。
- **单次混合检索延迟对比（向量点积 + FTS5 + RRF + 真实查询向量化，top_k = 8）**：

| 查询样例 | Python 首查（冷） | Python 热态中位 | Rust 首查（冷） | Rust 热态中位 | 热态加速比 |
|---|---:|---:|---:|---:|---:|
| `周末去哪里露营或者滑雪` | `1,477.15 ms` | `32.20 ms` | `615.32 ms` | **`20.24 ms`** | **1.59×** |
| `之前推荐的拉面店和咖啡馆` | —（已热） | `26.03 ms` | `457.66 ms` | **`17.46 ms`** | **1.49×** |
| `电影院看科幻片` | —（已热） | `16.86 ms` | `529.68 ms` | **`15.14 ms`** | **1.11×** |
| **3 题均值 / 进程峰值 RSS** | `1,477.15 ms` / `294.44 MB` | `25.03 ms` | `534.22 ms` / `293.76 MB` | **`17.61 ms`** | **1.42×** |

---

## 6. 产物组成、打包验证与 CI/CD 状态

### 6.1 已实测组件体积（Windows NSIS 正式构建 + Linux 对比）

| 组件 | 实测体积 | 校验状态 |
|---|---|---|
| Windows Tauri 桌面主程序（`douyin-agent-desktop.exe`，Release） | **`25.39 MB`** | ✅ Run `49791976448` 出包，Windows 11 中文+空格路径实测通过 |
| Windows 独立 CLI（`douyin-agent-rs-windows-x86_64.exe`，Release） | **`14.75 MB`**（`15,464,960 bytes`） | ✅ Windows 11 本机 Python↔Rust 100% 黄金对拍通过 |
| Linux 核心 CLI（`douyin-agent-rs`，Linux Release） | **`19.70 MB`**（`20,658,176 bytes`） | ✅ 编译 0 警告，CI 测试全通过 |
| 预置 Candle 本地模型（`BAAI/bge-small-zh-v1.5` FP32 `safetensors` + `tokenizer.json` + `config.json`） | **`91.81 MB`** | ✅ 已完整内嵌至安装包 `models/candle/`，离线校验通过 |
| 精简便携 Python 采集 Sidecar（Windows `--portable`，独立 Python 3.12.14 + 13 包） | 安装后未压缩 **`168.44 MB`**（独立构建 `167.12 MB`，ZIP `61.17 MB`；Linux venv `271.41 MB`） | ✅ 中文+空格安装目录内隔离冒烟通过（`SIDECAR_SMOKE_OK`） |
| **Windows Tauri v2 NSIS 离线安装包（`抖音记忆助手_0.2.0_x64-setup.exe`）** | **`91.95 MB`**（`96,417,000 bytes`；安装后目录总占用 `285.74 MB`） | ✅ 较旧版 ~230 MB 降低 **60%**；安装/单实例/只读升级/卸载保留 `data/` 全通过 |

### 6.2 自动化质量门禁与 GitHub Actions 工作流

- **[.github/workflows/ci.yml](../.github/workflows/ci.yml)**：3 个并行 Job 覆盖 Ubuntu + Windows 双平台：
  1. `python-and-privacy`：`ruff check`、CLI 冒烟、`privacy_check.py`、离线虚构集 `eval_retrieval.py`、`build_collector_sidecar.py --dry-run`；
  2. `frontend`：`pnpm type-check`、`test:unit`、`build`；
  3. `rust-and-parity`：安装 Linux `libwebkit2gtk-4.1-dev`、构建前端产物、`cargo test --workspace`（含 `desktop` 特性）、构建 Release `douyin-agent-rs`、执行 Python ↔ Rust 黄金对拍。
- **[.github/workflows/release.yml](../.github/workflows/release.yml)**：打 `v*` 标签或手动触发时在 `windows-latest` 自动准备 Candle 模型 + `--portable` 精简采集 Sidecar + 构建 Vue 与 Rust 测试 + `tauri-apps/tauri-action@v0` 输出 NSIS 安装包（保留 `build_legacy_python` 回退开关）。
- **[.github/workflows/benchmark.yml](../.github/workflows/benchmark.yml)**：支持在 Ubuntu / Windows runner 上手动触发完整 `64 / 512 / 3900` 块压测与 25 题检索质量回归并上传 `bench-report.json`。

### 6.3 本机最终回归结果（全部通过）

- `cargo test --workspace --no-default-features --manifest-path src-tauri/Cargo.toml`：**20 / 20 通过，0 警告**（`douyin-core` 17 单测 + 2 端到端集成测试 + `douyin-agent-desktop` 1 IPC 契约测试）
- `uv run python scripts/parity_check.py run-rust --rust-bin src-tauri/target/release/douyin-agent-rs`：**100% 通过**
- `uv run ruff check .`：**All checks passed**
- `uv run python scripts/privacy_check.py`：**0 违规**

---

## 7. Windows 11 实机验收结果与剩余手工复验项

已在 Windows 11 x64 实机上使用 GitHub Actions Run `49791976448`（提交 `a5c290e`）产出的 `抖音记忆助手_0.2.0_x64-setup.exe` 与 `douyin-agent-rs-windows-x86_64.exe` 完成自动化实机验证：

1. ✅ **Tauri `desktop` 特性与 NSIS 真实出包**：双平台 CI（Run `49791977530`）5/5 全绿；NSIS 离线安装包实测 **`91.95 MB`**，安装至含中文与空格路径后嵌套目录（`prompts/skills/`、`models/candle/`、`collector-sidecar/python/`）完整保留，便携 Sidecar 隔离冒烟通过。
2. ✅ **Windows 桌面冷启动与空闲内存**：主程序首次冷启动至主窗口句柄就绪 **`1,038 ms`**（无黑框、无 VC++ DLL 缺失报错），主进程空闲工作集 **`87.82 MB`**；重复启动二次实例自动退出并唤醒单实例（`SINGLE_INSTANCE_OK=True`）。
3. ✅ **旧库只读与卸载保留数据**：对虚构 WAL 旧库首次打开后内容 SHA-256 哈希 **0 变化**、`config.yaml` 自定义未知字段保留完好；执行 NSIS `uninstall.exe /S` 卸载后 `<安装目录>\data\` 完整保留。
4. ⏳ **剩余需人工操作复验项**：无 WebView2 运行时的洁净虚拟机联网引导测试，以及真实/虚构环境下的 UI 交互目视复验（扫码登录、后台任务关窗最小化到托盘与 Windows 系统通知）。
