"""检索质量评测：统计 Hit@K、Recall@K（默认 Recall@8）与 MRR，支持跨引擎基线对比。

用法：
  1. 复制 docs/eval-questions.example.yaml 到 data/eval/questions.yaml（或使用虚构样本目录）
  2. uv run python scripts/eval_retrieval.py --k 8 [--data-dir <目录>] [--json-out baseline.json]
  3. 对比基线：uv run python scripts/eval_retrieval.py --k 8 --compare baseline.json --max-recall-drop 0.01

兼容旧题集格式（仅有 expect）；若题目补充 relevant（多组相关片段关键词），则按组统计 Recall@K。
只做检索，不调用大模型，不产生费用。
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from core import db  # noqa: E402
from core.config import Paths, get_paths, load_config  # noqa: E402
from core.embedder import get_embedder  # noqa: E402
from core.retriever import resolve_contacts, search  # noqa: E402


def _normalize_targets(item: dict) -> list[list[str]]:
    """把题目的 relevant（或旧版 expect）统一成 list[list[str]]，每组代表一个相关片段匹配规则。"""
    raw_rel = item.get("relevant")
    if isinstance(raw_rel, list) and raw_rel:
        groups: list[list[str]] = []
        for entry in raw_rel:
            if isinstance(entry, str) and entry.strip():
                groups.append([entry.strip()])
            elif isinstance(entry, list):
                terms = [str(w).strip() for w in entry if str(w).strip()]
                if terms:
                    groups.append(terms)
        if groups:
            return groups
    expect = [str(w).strip() for w in (item.get("expect") or []) if str(w).strip()]
    return [expect] if expect else []


def evaluate_results(ranked_texts: list[str], targets: list[list[str]]) -> dict:
    """给定按得分降序排列的 Top-K 文本与相关片段标注，返回 hit / recall / rr / first_rank。"""
    if not targets:
        return {"hit": False, "recall": 0.0, "rr": 0.0, "first_rank": None, "matched_targets": 0, "total_targets": 0}

    matched_targets = 0
    first_rank: int | None = None
    for terms in targets:
        found_rank = next(
            (idx for idx, text in enumerate(ranked_texts, 1) if all(w in text for w in terms)),
            None,
        )
        if found_rank is not None:
            matched_targets += 1
            if first_rank is None or found_rank < first_rank:
                first_rank = found_rank

    total = len(targets)
    recall = matched_targets / total
    rr = (1.0 / first_rank) if first_rank is not None else 0.0
    return {
        "hit": first_rank is not None,
        "recall": recall,
        "rr": rr,
        "first_rank": first_rank,
        "matched_targets": matched_targets,
        "total_targets": total,
    }


def run_eval(
    items: list[dict],
    *,
    paths: Paths,
    k: int = 8,
    offline_embedder: bool = False,
) -> dict:
    cfg = load_config(paths)
    if offline_embedder:
        from scripts.gen_fake_data import DeterministicEmbedder

        emb = DeterministicEmbedder()
    else:
        emb = get_embedder(cfg, paths)

    details: list[dict] = []
    with db.session(paths) as conn:
        for idx, item in enumerate(items, 1):
            conv_ids = resolve_contacts(conn, [item["contact"]]) if item.get("contact") else None
            results = search(conn, emb, item["q"], cfg.retrieval, conv_ids, k=k)
            ranked = sorted(results, key=lambda h: -h.score)
            ranked_texts = [h.text for h in ranked]
            targets = _normalize_targets(item)
            metrics = evaluate_results(ranked_texts, targets)
            details.append(
                {
                    "id": item.get("id") or f"q{idx:02d}",
                    "q": item["q"],
                    "contact": item.get("contact"),
                    "top_chunk_ids": [h.chunk_id for h in ranked],
                    **metrics,
                }
            )

    total = len(details)
    hit_at_k = sum(1 for d in details if d["hit"]) / total if total else 0.0
    recall_at_k = sum(d["recall"] for d in details) / total if total else 0.0
    mrr = sum(d["rr"] for d in details) / total if total else 0.0
    return {
        "k": k,
        "embedder": getattr(emb, "model_id", cfg.embedding.model),
        "total": total,
        "hit_at_k": round(hit_at_k, 6),
        "recall_at_k": round(recall_at_k, 6),
        "mrr": round(mrr, 6),
        "details": details,
    }


def main() -> int:
    for _stream in (sys.stdout, sys.stderr):
        if hasattr(_stream, "reconfigure"):
            _stream.reconfigure(errors="replace")

    parser = argparse.ArgumentParser(description="检索质量评测（Hit@K / Recall@K / MRR）")
    parser.add_argument("--k", type=int, default=8, help="评测截断名次，默认 8（Recall@8）")
    parser.add_argument("--file", type=Path, default=None, help="评测题目 YAML 路径")
    parser.add_argument("--data-dir", type=Path, default=None, help="指定独立数据目录（优先于默认 data/）")
    parser.add_argument("--offline-embedder", action="store_true", help="使用零网络确定性向量器进行离线验证")
    parser.add_argument("--json-out", type=Path, default=None, help="将结构化评测结果导出为 JSON")
    parser.add_argument("--compare", type=Path, default=None, help="与历史基线 JSON 对比")
    parser.add_argument(
        "--max-recall-drop",
        type=float,
        default=0.01,
        help="允许的最大 Recall@K 下降幅度（默认 0.01，即 1 个百分点）",
    )
    args = parser.parse_args()

    paths = Paths(args.data_dir) if args.data_dir else get_paths()
    qfile = args.file or paths.eval / "questions.yaml"
    if not qfile.exists():
        print(f"找不到 {qfile}。先复制 docs/eval-questions.example.yaml 过去，或用 scripts/gen_fake_data.py 生成虚构样本。")
        return 1

    with open(qfile, encoding="utf-8") as f:
        items = yaml.safe_load(f) or []

    report = run_eval(items, paths=paths, k=args.k, offline_embedder=args.offline_embedder)
    for d in report["details"]:
        mark = "✅" if d["hit"] else "❌"
        rank_info = f"第 {d['first_rank']} 名" if d["first_rank"] else "未命中"
        print(
            f"{mark} [{d['id']}] {d['q']}  ({rank_info}, "
            f"Recall@{args.k}={d['matched_targets']}/{d['total_targets']}, RR={d['rr']:.3f})"
        )

    print(
        f"\n汇总（embedder={report['embedder']}，共 {report['total']} 题）：\n"
        f"  Hit@{args.k}    = {report['hit_at_k']:.2%}\n"
        f"  Recall@{args.k} = {report['recall_at_k']:.2%}\n"
        f"  MRR       = {report['mrr']:.4f}"
    )

    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"已写入评测结果：{args.json_out}")

    if args.compare:
        baseline = json.loads(args.compare.read_text(encoding="utf-8"))
        base_recall = float(baseline.get("recall_at_k", 0.0))
        base_mrr = float(baseline.get("mrr", 0.0))
        recall_diff = report["recall_at_k"] - base_recall
        mrr_diff = report["mrr"] - base_mrr
        print(
            f"\n基线对比（基线={baseline.get('embedder', 'unknown')}）：\n"
            f"  Recall@{args.k} 变化 = {recall_diff:+.2%}（允许下限 {-args.max_recall_drop:.2%}）\n"
            f"  MRR       变化 = {mrr_diff:+.4f}"
        )
        if recall_diff < -args.max_recall_drop:
            print("❌ Recall@K 退化超过阈值，未通过验收。")
            return 2
        print("✅ 检索质量达到验收目标。")

    return 0


if __name__ == "__main__":
    sys.exit(main())
