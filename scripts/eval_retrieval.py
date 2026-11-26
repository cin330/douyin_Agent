"""检索评测（PLAN Phase 2 验收）：统计 hit@k —— 正确片段有没有出现在检索结果的前 k 个里。

用法：
  1. 复制 docs/eval-questions.example.yaml 到 data/eval/questions.yaml（data/ 不会提交），写 20～30 个你自己的问题
  2. uv run python scripts/eval_retrieval.py [--k 8]
只做检索，不调用大模型，不花钱。每次改了切块或检索参数都跑一遍，用数字判断变好还是变差。
"""
from __future__ import annotations

import argparse
import sys
from pathlib import Path

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from core import db  # noqa: E402
from core.config import get_paths, load_config  # noqa: E402
from core.embedder import get_embedder  # noqa: E402
from core.retriever import resolve_contacts, search  # noqa: E402


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--k", type=int, default=8)
    parser.add_argument("--file", type=Path, default=None)
    args = parser.parse_args()

    paths = get_paths()
    cfg = load_config(paths)
    qfile = args.file or paths.eval / "questions.yaml"
    if not qfile.exists():
        print(f"找不到 {qfile}。先复制 docs/eval-questions.example.yaml 过去，改成你自己的问题。")
        return 1
    with open(qfile, encoding="utf-8") as f:
        items = yaml.safe_load(f) or []

    emb = get_embedder(cfg, paths)
    hits = 0
    with db.session(paths) as conn:
        for item in items:
            conv_ids = resolve_contacts(conn, [item["contact"]]) if item.get("contact") else None
            results = search(conn, emb, item["q"], cfg.retrieval, conv_ids, k=args.k)
            expect = item.get("expect") or []
            rank = next((i for i, h in enumerate(sorted(results, key=lambda h: -h.score), 1)
                         if all(word in h.text for word in expect)), None)
            hits += rank is not None
            print(f"{'✅' if rank else '❌'} {item['q']}" + (f"（第 {rank} 名）" if rank else f"  期望包含：{expect}"))
    total = len(items)
    print(f"\nhit@{args.k} = {hits}/{total} = {hits / total:.0%}" if total else "没有题目")
    return 0


if __name__ == "__main__":
    sys.exit(main())
