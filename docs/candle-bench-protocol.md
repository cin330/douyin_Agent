# Candle 批量向量化压测协议（AGY ① ↔ AGY ② 契约）

本文档约定 `douyin-agent-rs embed` 的文件/标准输入批量接口与压测输出格式，用于：
1. 绕过 Windows `CreateProcessW` 32,767 字符命令行长度上限，支持 64 / 512 / 3,900 块压测；
2. 在同一进程内完成「加载模型一次 → 预热 2 轮 → 正式测试 5 轮」，输出中位数、最小值、最大值与各阶段耗时；
3. 与 [scripts/eval_candle_compat.py](../scripts/eval_candle_compat.py) 无缝对接，避免大量向量的 JSON 序列化污染耗时统计。

---

## 1. CLI 接口约定

在现有 `douyin-agent-rs embed [TEXTS...]` 基础上新增以下可选参数（保持旧位置参数完全兼容）：

```bash
douyin-agent-rs embed \
  --input-file /path/to/bench.jsonl \   # 每行 JSON: {"id": "c0001", "text": "..."}；传 "-" 表示从 stdin 读取
  --batch-size 16 \                     # 可选，覆盖 config.yaml 中的 embedding.batch_size
  --warmup 2 \                          # 预热轮数，默认 0（压测模式传 2）
  --runs 5 \                            # 正式计时轮数，默认 1（压测模式传 5）
  --bench \                             # 压测模式：只输出耗时/吞吐/分阶段统计，不序列化 vectors 数组
  --write-db /path/to/tmp.db            # 可选：额外测量将最终向量批量写入 SQLite chunk_vectors 的耗时
```

### 输入格式（`--input-file` / stdin）
UTF-8 编码 JSONL，每行一条：
```json
{"id": "bench_0001", "text": "[与「小林」的私聊 | 2024-05-10 20:00 ~ 20:06]\n20:00 小林：..."}
```

---

## 2. 压测模式输出 JSON Schema（`--bench`）

`stdout` 输出单个 JSON 对象（进度或调试信息仅输出到 `stderr`）：

```json
{
  "model_id": "local:BAAI/bge-small-zh-v1.5",
  "engine": "candle",
  "candle_version": "0.9.1",
  "dim": 512,
  "chunks": 3900,
  "batch_size": 16,
  "rayon_threads": 8,
  "model_load_ms": 215.4,
  "warmup_runs": 2,
  "formal_runs": 5,
  "tokens": {
    "effective": 412800,
    "padded": 438200,
    "padding_ratio": 1.0615
  },
  "runs_ms": [39120.5, 38450.2, 38710.0, 38605.8, 38900.1],
  "summary_ms": {
    "median": 38710.0,
    "min": 38450.2,
    "max": 39120.5
  },
  "stage_median_ms": {
    "tokenize": 420.3,
    "padding": 85.1,
    "inference": 38120.4,
    "normalize": 48.2,
    "db_write": 36.0
  },
  "throughput": {
    "chunks_per_sec": 100.75,
    "effective_tokens_per_sec": 10663.91
  },
  "peak_rss_mb": 412.6
}
```

### 字段说明
- `padding_ratio` = `padded / max(effective, 1)`，越接近 `1.0` 说明分桶越紧凑、无效计算越少。
- `stage_median_ms` 各阶段时间均按 5 轮正式运行取中位数；若未传 `--write-db`，`db_write` 可为 `0.0` 或 `null`。
- `peak_rss_mb`：进程峰值常驻内存（Linux 可读 `/proc/self/status` `VmHWM` 或 `getrusage.ru_maxrss`，Windows 可用 `GetProcessMemoryInfo` `PeakWorkingSetSize`）。
- 正式向量一致性校验时（不带 `--bench`），支持 `--input-file` 并保留原 `{"model_id", "elapsed_ms", "dim", "vectors"}` 返回结构。
