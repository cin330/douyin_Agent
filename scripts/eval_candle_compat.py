"""Candle 真实模型（BAAI/bge-small-zh-v1.5）兼容性、检索质量与多规模性能评测脚本。

严格在独立临时目录运行，绝不读写用户真实 data/app.db，不修改 src-tauri/ 或 frontend/。

能力覆盖：
  1. 向量数值一致性：Python fastembed（ONNX）vs Rust Candle（safetensors）余弦相似度与最大绝对误差；
  2. 检索质量回归（支持 --eval-suite smoke [10题] / full [25题]）：
     - python_baseline（Python 文档向量 + Python 查询向量）
     - candle_query_on_python_vectors（旧库 Python 向量 + Rust Candle 查询，验证零重建升级）
     - candle_pure（纯 Rust Candle 文档 + 查询）
     校验 Recall@8 下降 < 1 个百分点；
  3. 可复现多规模性能基准（固定随机种子，支持 64 / 512 / 3900 块，支持 uniform 与 mixed [32/64/128/256/512 tokens]）：
     - 同进程加载模型一次 → 预热 2 轮 → 正式测试 5 轮，输出 median / min / max；
     - 分别统计 tokenize / padding / inference / normalize / db_write 耗时与峰值 RSS 内存；
     - 同时输出 chunks/s、effective_tokens/s、effective_tokens、padded_tokens 与 padding_ratio；
     - Rust 侧优先采用 docs/candle-bench-protocol.md 约定的 `--input-file` + `--bench` 文件输入协议，
       绕过 Windows CreateProcessW 32,767 字符命令行长度上限（旧版 CLI 未接入时对 <=64 块自动兼容回退）。
"""
from __future__ import annotations

import argparse
import json
import os
import platform
import random
import shutil
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import numpy as np
import yaml

ROOT = Path(__file__).resolve().parent.parent
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from core import build as build_mod  # noqa: E402
from core import db, loader  # noqa: E402
from core.config import Paths, load_config, save_config  # noqa: E402
from core.embedder import LocalEmbedder  # noqa: E402
from core.index import VectorStore  # noqa: E402
from scripts.eval_retrieval import _normalize_targets, evaluate_results, run_eval  # noqa: E402
from scripts.gen_fake_data import (  # noqa: E402
    BASE_TS_2024,
    eval_questions,
    eval_questions_full,
    write_extended_fixtures,
    write_raw_fixtures,
)

DEFAULT_SEED = 20261216

PARITY_TEXTS = [
    "这周末去不去香山看日出？听说红叶刚冒头。",
    "我们约过去哪里看日出爬山",
    "最近准备软考架构师考试复习，案例分析题总觉得时间不够用。",
    "下个月去云南大理环洱海骑行吗？我已经把民宿攻略整理好了。",
    "凌晨一点还在调 Rust 代码，终于把向量检索延迟压到 1 毫秒以内了！",
    "城西新开了家潮汕牛肉火锅，吊龙和匙柄特别新鲜，周五晚上约一波？",
    "[分享视频] 三分钟学会手冲耶加雪菲 #咖啡 #手冲 @咖啡实验员",
    "哈哈哈哈这只橘猫表情太有戏了！对了你上周推荐的《设计心理学》我快看完了。",
    "Hello world 2025! 测试中英混排与数字 123456 还有标点符号。",
    "谁分享过橘猫的视频",
]

# 真实聊天分布桶：(目标 token 数, 权重)
MIXED_BUCKETS: list[tuple[int, float]] = [
    (32, 0.25),
    (64, 0.30),
    (128, 0.25),
    (256, 0.12),
    (512, 0.08),
]

_CHAT_SENTENCES = [
    "这周末去香山看日出吧，早上六点在地铁口碰头，我带保温杯和三明治。",
    "刚把近五年的架构师真题刷了两遍，案例分析还是要多掐表练习。",
    "城西新开的潮汕牛肉火锅特别新鲜，吊龙和匙柄配沙茶酱很绝。",
    "下个月去云南大理环洱海骑行，民宿和租车攻略我都整理成文档了。",
    "今天调完本地数据库和向量索引，切换年份统计比以前顺滑太多了。",
    "清明节准备带富士微单和定焦镜头去西湖边拍早樱，记得多带块电池。",
    "国庆去草原天路露营，天幕和蛋卷桌放后备箱，晚上用卡式炉煮火锅。",
    "刚烤完巴斯克芝士蛋糕，表面焦糖色刚好，配桂花乌龙茶特别解腻。",
    "周六下午来家里玩卡坦岛和璀璨宝石桌游，顺路带盒芒果千层。",
    "体检报告提醒久坐容易颈椎劳损，打算换升降桌每天站立办公一小时。",
]


def _peak_rss_mb() -> float | None:
    try:
        import resource

        usage = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        # Linux 上 ru_maxrss 单位是 KB，macOS 是 bytes
        divisor = (1024 * 1024) if sys.platform == "darwin" else 1024
        return round(usage / divisor, 2)
    except Exception:  # noqa: BLE001
        return None


def _write_distractors(raw_dir: Path, count: int = 80) -> None:
    """补充干扰会话（与评测题无关的日常主题），确保 Top-8 检索具备真实区分度。"""
    distractor_topics = [
        "今天早高峰地铁又延误了十分钟差点迟到",
        "双十一买的新键盘手感很清脆打字很舒服",
        "周末把阳台的绿萝和龟背竹换了新花盆",
        "刚看完一部科幻电影特效和配乐都很震撼",
        "晚上试着做了一道番茄炖牛腩味道还不错",
        "听说下周降温要记得把羽绒服拿出来晒晒",
        "今天整理电脑硬盘清出了二十多个G的空间",
        "朋友推荐了一家新开的爵士乐清吧环境安静",
        "去牙科洗了牙医生说平时刷牙力度要轻一点",
        "下午在图书馆自习效率比在家里高太多了",
    ]
    records: list[dict] = [
        {
            "_type": "header",
            "chatlab": {"version": "0.0.2"},
            "meta": {
                "platform": "douyin",
                "type": "private",
                "convId": "fake_conv_distractor",
                "name": "小周",
                "ownerId": "fake_me_001",
            },
        },
        {"_type": "member", "platformId": "fake_me_001", "accountName": "测试本人"},
        {"_type": "member", "platformId": "fake_xiaozhou", "accountName": "小周"},
    ]
    ts = BASE_TS_2024 + 86400 * 60
    for i in range(count):
        ts += 3000 if (i > 0 and i % 2 == 0) else 60
        is_me = i % 2 == 0
        records.append(
            {
                "_type": "message",
                "platformMessageId": f"dist_{i:04d}",
                "sender": "fake_me_001" if is_me else "fake_xiaozhou",
                "accountName": "测试本人" if is_me else "小周",
                "timestamp": ts,
                "type": 0,
                "content": f"{distractor_topics[i % len(distractor_topics)]}（日常记录 #{i + 1}）",
            }
        )
    (raw_dir / "private_distractor.jsonl").write_text(
        "\n".join(json.dumps(r, ensure_ascii=False) for r in records) + "\n",
        encoding="utf-8",
    )


def _setup_model_links(data_dir: Path, fastembed_cache: Path, candle_dir: Path) -> None:
    models_dir = data_dir / "models"
    models_dir.mkdir(parents=True, exist_ok=True)
    if fastembed_cache.exists():
        for entry in fastembed_cache.iterdir():
            dst = models_dir / entry.name
            if not dst.exists() and entry.name != "candle":
                os.symlink(entry.resolve(), dst)
    paths = Paths(data_dir).ensure()
    cfg = load_config(paths)
    cfg.privacy.include_groups = False
    save_config(cfg, paths)
    raw = yaml.safe_load(paths.config.read_text(encoding="utf-8")) or {}
    raw.setdefault("embedding", {})["model_dir"] = str(candle_dir.resolve())
    paths.config.write_text(yaml.safe_dump(raw, allow_unicode=True, sort_keys=False), encoding="utf-8")


def generate_bench_corpus(
    count: int,
    *,
    distribution: str,
    seed: int,
) -> list[dict]:
    """用固定随机种子生成可复现的压测样本（支持 uniform 等长对照 与 mixed 32/64/128/256/512 tokens）。"""
    rng = random.Random(seed)
    items: list[dict] = []
    if distribution == "uniform":
        base = (
            "[与「小林」的私聊 | 2024-05-10 20:00 ~ 20:06]\n"
            "20:00 小林：这周末去不去香山看日出？听说红叶刚冒头。\n"
            "20:03 我：去呀！周六早上六点在地铁口碰头，我带保温杯和三明治。\n"
            "20:05 小林：[语音] 我顺便把微单相机和三脚架带上，拍延时一定好看。"
        )
        for i in range(count):
            items.append({"id": f"u_{i:05d}", "target_tokens": 110, "text": f"{base}（样本#{i}）"})
        return items

    buckets = [b for b, _ in MIXED_BUCKETS]
    weights = [w for _, w in MIXED_BUCKETS]
    for i in range(count):
        target = rng.choices(buckets, weights=weights, k=1)[0]
        # 中文 BERT WordPiece 约 1 汉字 ≈ 1 token，按目标 token 数精确拼装真实长度聊天块
        header = f"[与「测试好友{i % 12}」的私聊 | 2025-03-{(i % 28) + 1:02d} 20:00]\n"
        lines = [header]
        cur_len = len(header)
        turn = 0
        while cur_len < max(16, target - 6):
            speaker = "我" if turn % 2 == 0 else f"好友{i % 12}"
            sent = _CHAT_SENTENCES[(i + turn) % len(_CHAT_SENTENCES)]
            line = f"20:{turn % 60:02d} {speaker}：{sent}\n"
            lines.append(line)
            cur_len += len(line)
            turn += 1
        text = "".join(lines).strip()
        if len(text) > target - 4:
            text = text[: max(16, target - 4)]
        items.append({"id": f"m_{i:05d}", "target_tokens": target, "text": text})
    return items


def _cli_supports_bench_protocol(rs_bin: Path) -> bool:
    proc = subprocess.run(
        [str(rs_bin), "embed", "--help"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    out = (proc.stdout or "") + (proc.stderr or "")
    return "--input-file" in out and "--bench" in out


def _rust_embed_vectors(rs_bin: Path, data_dir: Path, texts: list[str], use_file_proto: bool) -> np.ndarray:
    env = {**os.environ, "DOUYIN_AGENT_DATA_DIR": str(data_dir)}
    if use_file_proto:
        with tempfile.NamedTemporaryFile("w", suffix=".jsonl", encoding="utf-8", delete=False) as tf:
            for i, text in enumerate(texts):
                tf.write(json.dumps({"id": f"p_{i:04d}", "text": text}, ensure_ascii=False) + "\n")
            in_path = Path(tf.name)
        try:
            proc = subprocess.run(
                [str(rs_bin), "embed", "--input-file", str(in_path)],
                env=env,
                capture_output=True,
                text=True,
                encoding="utf-8",
                check=True,
            )
        finally:
            in_path.unlink(missing_ok=True)
    else:
        proc = subprocess.run(
            [str(rs_bin), "embed", *texts],
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=True,
        )
    payload = json.loads(proc.stdout)
    return np.asarray(payload["vectors"], dtype=np.float32)


def _rust_eval_search(rs_bin: Path, data_dir: Path, items: list[dict], k: int) -> dict:
    env = {**os.environ, "DOUYIN_AGENT_DATA_DIR": str(data_dir)}
    details: list[dict] = []
    latencies: list[float] = []
    for idx, item in enumerate(items, 1):
        cmd = [str(rs_bin), "search", item["q"], "-k", str(k), "--json"]
        if item.get("contact"):
            cmd.extend(["-c", item["contact"]])
        t0 = time.perf_counter()
        proc = subprocess.run(cmd, env=env, capture_output=True, text=True, encoding="utf-8", check=True)
        latencies.append((time.perf_counter() - t0) * 1000)
        hits = sorted(json.loads(proc.stdout), key=lambda h: -float(h.get("score", 0.0)))
        ranked_texts = [h["text"] for h in hits]
        targets = _normalize_targets(item)
        metrics = evaluate_results(ranked_texts, targets)
        details.append(
            {
                "id": item.get("id") or f"q{idx:02d}",
                "q": item["q"],
                "top_chunk_ids": [h["chunk_id"] for h in hits],
                **metrics,
            }
        )

    total = len(details)
    return {
        "k": k,
        "total": total,
        "hit_at_k": round(sum(1 for d in details if d["hit"]) / total, 6) if total else 0.0,
        "recall_at_k": round(sum(d["recall"] for d in details) / total, 6) if total else 0.0,
        "mrr": round(sum(d["rr"] for d in details) / total, 6) if total else 0.0,
        "avg_cli_search_ms": round(sum(latencies) / len(latencies), 2) if latencies else 0.0,
        "details": details,
    }


def bench_python_fastembed(
    py_emb: LocalEmbedder,
    items: list[dict],
    *,
    batch_size: int,
    warmup: int,
    runs: int,
    work_dir: Path,
) -> dict:
    """同进程加载 fastembed 一次 → 预热 warmup 轮 → 正式 runs 轮，分阶段统计耗时、Token 与峰值内存。"""
    t_load0 = time.perf_counter()
    onnx_model = py_emb.model.model
    model_load_ms = (time.perf_counter() - t_load0) * 1000
    tokenizer = onnx_model.tokenizer
    session = onnx_model.model
    input_names = {i.name for i in session.get_inputs()}

    texts = [it["text"] for it in items]
    ids = [it["id"] for it in items]
    n = len(texts)

    def run_once(write_db: bool) -> dict:
        t_tok0 = time.perf_counter()
        # 按文本长度排序分批（与生产行为一致），先分词拿真实长度
        order = sorted(range(n), key=lambda i: len(texts[i]))
        effective_tokens = 0
        padded_tokens = 0
        tokenize_s = 0.0
        padding_s = 0.0
        infer_s = 0.0
        norm_s = 0.0
        all_vecs = np.empty((n, 512), dtype=np.float32)

        for start in range(0, n, batch_size):
            batch_idx = order[start : start + batch_size]
            batch_texts = [texts[j] for j in batch_idx]

            t0 = time.perf_counter()
            encoded = tokenizer.encode_batch(batch_texts)
            tokenize_s += time.perf_counter() - t0

            t1 = time.perf_counter()
            input_ids = np.asarray([e.ids for e in encoded], dtype=np.int64)
            attention_mask = np.asarray([e.attention_mask for e in encoded], dtype=np.int64)
            token_type_ids = np.asarray([e.type_ids for e in encoded], dtype=np.int64)
            effective_tokens += int(attention_mask.sum())
            padded_tokens += int(attention_mask.size)
            feeds: dict[str, np.ndarray] = {"input_ids": input_ids, "attention_mask": attention_mask}
            if "token_type_ids" in input_names:
                feeds["token_type_ids"] = token_type_ids
            padding_s += time.perf_counter() - t1

            t2 = time.perf_counter()
            hidden = session.run(None, feeds)[0]
            cls = hidden[:, 0, :].astype(np.float32, copy=False)
            infer_s += time.perf_counter() - t2

            t3 = time.perf_counter()
            norms = np.linalg.norm(cls, axis=-1, keepdims=True)
            normed = cls / np.where(norms == 0, 1.0, norms)
            all_vecs[batch_idx] = normed
            norm_s += time.perf_counter() - t3

        db_write_s = 0.0
        if write_db:
            t4 = time.perf_counter()
            bench_paths = Paths(work_dir / "py_vec_write").ensure()
            with db.session(bench_paths) as conn:
                store = VectorStore(conn)
                store.clear()
                store.upsert(ids, all_vecs)
            db_write_s = time.perf_counter() - t4

        total_s = time.perf_counter() - t_tok0
        return {
            "total_ms": total_s * 1000,
            "tokenize_ms": tokenize_s * 1000,
            "padding_ms": padding_s * 1000,
            "inference_ms": infer_s * 1000,
            "normalize_ms": norm_s * 1000,
            "db_write_ms": db_write_s * 1000,
            "effective_tokens": effective_tokens,
            "padded_tokens": padded_tokens,
        }

    for _ in range(warmup):
        run_once(write_db=False)

    records = [run_once(write_db=True) for _ in range(runs)]
    totals = [r["total_ms"] for r in records]
    med_total = statistics.median(totals)
    eff_tok = records[0]["effective_tokens"]
    pad_tok = records[0]["padded_tokens"]

    return {
        "engine": "python-fastembed-onnx",
        "chunks": n,
        "batch_size": batch_size,
        "model_load_ms": round(model_load_ms, 2),
        "warmup_runs": warmup,
        "formal_runs": runs,
        "tokens": {
            "effective": eff_tok,
            "padded": pad_tok,
            "padding_ratio": round(pad_tok / max(eff_tok, 1), 4),
        },
        "runs_ms": [round(x, 2) for x in totals],
        "summary_ms": {
            "median": round(med_total, 2),
            "min": round(min(totals), 2),
            "max": round(max(totals), 2),
        },
        "stage_median_ms": {
            "tokenize": round(statistics.median(r["tokenize_ms"] for r in records), 2),
            "padding": round(statistics.median(r["padding_ms"] for r in records), 2),
            "inference": round(statistics.median(r["inference_ms"] for r in records), 2),
            "normalize": round(statistics.median(r["normalize_ms"] for r in records), 2),
            "db_write": round(statistics.median(r["db_write_ms"] for r in records), 2),
        },
        "throughput": {
            "chunks_per_sec": round(n / max(med_total / 1000.0, 1e-6), 2),
            "effective_tokens_per_sec": round(eff_tok / max(med_total / 1000.0, 1e-6), 2),
        },
        "peak_rss_mb": _peak_rss_mb(),
    }


def bench_rust_candle(
    rs_bin: Path,
    rs_dir: Path,
    items: list[dict],
    *,
    batch_size: int,
    warmup: int,
    runs: int,
    supports_proto: bool,
    work_dir: Path,
) -> dict:
    """调用 Rust Candle 基准：优先走 docs/candle-bench-protocol.md 的 --input-file --bench 协议。"""
    n = len(items)
    env = {**os.environ, "DOUYIN_AGENT_DATA_DIR": str(rs_dir)}

    if supports_proto:
        jsonl_path = work_dir / f"bench_{n}.jsonl"
        jsonl_path.write_text(
            "\n".join(json.dumps({"id": it["id"], "text": it["text"]}, ensure_ascii=False) for it in items) + "\n",
            encoding="utf-8",
        )
        db_path = work_dir / f"rs_vec_write_{n}.db"
        proc = subprocess.run(
            [
                str(rs_bin),
                "embed",
                "--input-file",
                str(jsonl_path),
                "--batch-size",
                str(batch_size),
                "--warmup",
                str(warmup),
                "--runs",
                str(runs),
                "--bench",
                "--write-db",
                str(db_path),
            ],
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=True,
        )
        return json.loads(proc.stdout)

    # 旧版 CLI 尚未接入 --input-file --bench 协议时的安全回退（避免超 Windows 32,767 字符上限）
    total_chars = sum(len(it["text"]) for it in items)
    if n > 64 or total_chars > 24000:
        return {
            "engine": "rust-candle",
            "chunks": n,
            "protocol_status": "awaiting_rust_cli_input_file_bench",
            "note": (
                "当前 douyin-agent-rs 尚未实现 docs/candle-bench-protocol.md 约定的 "
                "--input-file 与 --bench 参数；为避免命令行超长与跨进程计时失真，跳过大规模 Rust 压测。"
            ),
        }

    texts = [it["text"] for it in items]
    legacy_runs: list[float] = []
    for _ in range(max(1, min(runs, 3))):
        proc = subprocess.run(
            [str(rs_bin), "embed", *texts],
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=True,
        )
        legacy_runs.append(float(json.loads(proc.stdout)["elapsed_ms"]))
    med_ms = statistics.median(legacy_runs)
    return {
        "engine": "rust-candle-legacy-cli",
        "protocol_status": "legacy_argv_fallback",
        "chunks": n,
        "runs_ms": [round(x, 2) for x in legacy_runs],
        "summary_ms": {
            "median": round(med_ms, 2),
            "min": round(min(legacy_runs), 2),
            "max": round(max(legacy_runs), 2),
        },
        "throughput": {
            "chunks_per_sec": round(n / max(med_ms / 1000.0, 1e-6), 2),
        },
        "note": "含进程冷加载与向量 JSON 序列化；接入 --input-file --bench 后自动切换为同进程精确分阶段统计。",
    }


def main() -> int:
    for _stream in (sys.stdout, sys.stderr):
        if hasattr(_stream, "reconfigure"):
            _stream.reconfigure(errors="replace")

    parser = argparse.ArgumentParser(description="Candle 向量兼容性、检索质量与多规模性能基准工具")
    parser.add_argument(
        "--rust-bin",
        type=Path,
        default=ROOT / "src-tauri" / "target" / "release" / "douyin-agent-rs",
        help="douyin-agent-rs Release 二进制路径",
    )
    parser.add_argument(
        "--candle-dir",
        type=Path,
        default=ROOT / "data" / "models" / "candle" / "BAAI--bge-small-zh-v1.5",
        help="Candle 模型目录",
    )
    parser.add_argument("--fastembed-cache", type=Path, default=ROOT / "data" / "models")
    parser.add_argument("--k", type=int, default=8)
    parser.add_argument(
        "--eval-suite",
        choices=("smoke", "full"),
        default="full",
        help="检索质量评测集：smoke（10 题冒烟）或 full（25 题完整集）",
    )
    parser.add_argument(
        "--scales",
        type=int,
        nargs="+",
        default=[64],
        help="压测规模列表，例如 --scales 64 512 3900",
    )
    parser.add_argument(
        "--distribution",
        choices=("mixed", "uniform", "both"),
        default="mixed",
        help="压测文本长度分布：mixed（32/64/128/256/512 tokens）、uniform（等长对照）或 both",
    )
    parser.add_argument("--batch-size", type=int, default=16)
    parser.add_argument("--warmup", type=int, default=2, help="同进程预热轮数")
    parser.add_argument("--runs", type=int, default=5, help="正式计时轮数（取中位数）")
    parser.add_argument("--seed", type=int, default=DEFAULT_SEED, help="固定随机种子，确保跨版本可复现")
    parser.add_argument("--skip-retrieval", action="store_true", help="跳过检索质量回归，仅跑多规模性能压测")
    parser.add_argument("--json-out", type=Path, default=None)
    args = parser.parse_args()

    rs_bin = args.rust_bin.resolve()
    if not rs_bin.exists():
        print(f"❌ 找不到 Rust CLI：{rs_bin}")
        return 1

    candle_dir = args.candle_dir.resolve()
    for fname in ("config.json", "tokenizer.json", "model.safetensors"):
        if not (candle_dir / fname).exists():
            print(f"❌ 缺少 Candle 模型文件：{candle_dir / fname}，请先运行 scripts/prepare_candle_model.py")
            return 1

    supports_proto = _cli_supports_bench_protocol(rs_bin)
    candle_size_mb = round(
        sum((candle_dir / f).stat().st_size for f in ("config.json", "tokenizer.json", "model.safetensors"))
        / (1024 * 1024),
        2,
    )

    with tempfile.TemporaryDirectory(prefix="dy_candle_eval_") as td:
        root = Path(td)
        raw_dir = root / "raw"
        py_dir = root / "py_data"
        rs_dir = root / "rs_data"
        bench_dir = root / "bench_work"
        bench_dir.mkdir(parents=True, exist_ok=True)

        _setup_model_links(py_dir, args.fastembed_cache, candle_dir)
        _setup_model_links(rs_dir, args.fastembed_cache, candle_dir)

        py_paths = Paths(py_dir).ensure()
        py_cfg = load_config(py_paths)
        py_emb = LocalEmbedder(py_cfg, py_paths)

        # === 1. 向量数值一致性校验 ===
        py_vecs = py_emb.embed_documents(PARITY_TEXTS)
        rs_vecs = _rust_embed_vectors(rs_bin, py_dir, PARITY_TEXTS, supports_proto)
        cosines = [float(np.dot(a, b)) for a, b in zip(py_vecs, rs_vecs, strict=True)]
        max_abs_diff = float(np.max(np.abs(py_vecs - rs_vecs)))
        rs_norms = [float(np.linalg.norm(v)) for v in rs_vecs]

        # === 2. 检索质量回归（smoke 10 题 / full 25 题）===
        retrieval_section: dict | None = None
        compat_drop = 0.0
        pure_drop = 0.0
        py_chunk_count = 0
        py_model_meta = f"local:{py_cfg.embedding.local_model}"

        if not args.skip_retrieval:
            write_raw_fixtures(raw_dir)
            if args.eval_suite == "full":
                write_extended_fixtures(raw_dir)
            _write_distractors(raw_dir, count=80)

            loader.import_paths([raw_dir], paths=py_paths, cfg=py_cfg, copy=False)
            build_mod.build(paths=py_paths, cfg=py_cfg, rebuild=True, classify_videos=False, embedder=py_emb)

            with sqlite3.connect(py_paths.db) as c:
                py_chunk_count = c.execute("SELECT COUNT(*) FROM chunks").fetchone()[0]
                py_model_meta = c.execute("SELECT value FROM meta WHERE key='embedding_model'").fetchone()[0]

            items = eval_questions_full() if args.eval_suite == "full" else eval_questions()
            eval_py = run_eval(items, paths=py_paths, k=args.k, offline_embedder=False)

            compat_dir = root / "compat_data"
            _setup_model_links(compat_dir, args.fastembed_cache, candle_dir)
            shutil.copy2(py_paths.db, compat_dir / "app.db")
            eval_compat = _rust_eval_search(rs_bin, compat_dir, items, k=args.k)

            rs_env = {**os.environ, "DOUYIN_AGENT_DATA_DIR": str(rs_dir)}
            subprocess.run([str(rs_bin), "import", "--no-copy", str(raw_dir)], env=rs_env, capture_output=True, check=True)
            subprocess.run([str(rs_bin), "build", "--rebuild", "--no-videos"], env=rs_env, capture_output=True, check=True)
            eval_rs = _rust_eval_search(rs_bin, rs_dir, items, k=args.k)

            compat_drop = eval_py["recall_at_k"] - eval_compat["recall_at_k"]
            pure_drop = eval_py["recall_at_k"] - eval_rs["recall_at_k"]
            retrieval_section = {
                "suite": args.eval_suite,
                "k": args.k,
                "questions": len(items),
                "dataset_chunks": py_chunk_count,
                "python_baseline": {
                    "hit_at_k": eval_py["hit_at_k"],
                    "recall_at_k": eval_py["recall_at_k"],
                    "mrr": eval_py["mrr"],
                },
                "candle_query_on_python_vectors": {
                    "hit_at_k": eval_compat["hit_at_k"],
                    "recall_at_k": eval_compat["recall_at_k"],
                    "mrr": eval_compat["mrr"],
                    "recall_drop_vs_py": round(compat_drop, 6),
                },
                "candle_pure": {
                    "hit_at_k": eval_rs["hit_at_k"],
                    "recall_at_k": eval_rs["recall_at_k"],
                    "mrr": eval_rs["mrr"],
                    "recall_drop_vs_py": round(pure_drop, 6),
                },
            }

        # === 3. 多规模 × 多分布性能压测 ===
        dists = ["uniform", "mixed"] if args.distribution == "both" else [args.distribution]
        benchmarks: list[dict] = []
        for dist in dists:
            for scale in args.scales:
                corpus = generate_bench_corpus(scale, distribution=dist, seed=args.seed)
                sub_work = bench_dir / f"{dist}_{scale}"
                sub_work.mkdir(parents=True, exist_ok=True)
                py_res = bench_python_fastembed(
                    py_emb,
                    corpus,
                    batch_size=args.batch_size,
                    warmup=args.warmup,
                    runs=args.runs,
                    work_dir=sub_work,
                )
                rs_res = bench_rust_candle(
                    rs_bin,
                    rs_dir,
                    corpus,
                    batch_size=args.batch_size,
                    warmup=args.warmup,
                    runs=args.runs,
                    supports_proto=supports_proto,
                    work_dir=sub_work,
                )
                benchmarks.append(
                    {
                        "distribution": dist,
                        "scale": scale,
                        "seed": args.seed,
                        "python": py_res,
                        "rust": rs_res,
                    }
                )

    passed = min(cosines) >= 0.999 and compat_drop <= 0.01 and pure_drop <= 0.01
    report = {
        "environment": {
            "os": platform.platform(),
            "python": platform.python_version(),
            "cpu_count": os.cpu_count(),
            "rust_cli_supports_bench_protocol": supports_proto,
        },
        "model": {
            "name": "BAAI/bge-small-zh-v1.5",
            "candle_size_mb": candle_size_mb,
            "dim": int(rs_vecs.shape[1]),
            "meta_embedding_model": py_model_meta,
        },
        "vector_parity": {
            "samples": len(PARITY_TEXTS),
            "cosine_min": round(min(cosines), 6),
            "cosine_mean": round(sum(cosines) / len(cosines), 6),
            "cosine_max": round(max(cosines), 6),
            "max_abs_diff": round(max_abs_diff, 6),
            "candle_norm_min": round(min(rs_norms), 6),
            "candle_norm_max": round(max(rs_norms), 6),
        },
        "retrieval_eval": retrieval_section,
        "benchmarks": benchmarks,
        "passed": passed,
    }

    print(json.dumps(report, ensure_ascii=False, indent=2))
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
    return 0 if passed else 2


if __name__ == "__main__":
    sys.exit(main())
