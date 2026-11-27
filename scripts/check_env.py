"""Phase 0 环境自检：Python、SQLite FTS5、jieba、向量检索、浏览器、模型 API。

用法：uv run python scripts/check_env.py [--api]
  --api  同时测试 data/config.yaml 里配置的大模型和向量模型（大模型会产生极少量费用）
"""
from __future__ import annotations

import platform
import sqlite3
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

OK, FAIL, WARN = "✅", "❌", "⚠️"

# 输出被重定向或管道接走时，中文 Windows 用 GBK 编码，打印 emoji 会抛 UnicodeEncodeError
for _stream in (sys.stdout, sys.stderr):
    if hasattr(_stream, "reconfigure"):
        _stream.reconfigure(errors="replace")


def check(name, fn):
    try:
        detail = fn()
        print(f"{OK} {name}" + (f"：{detail}" if detail else ""))
        return True
    except Exception as e:  # noqa: BLE001 - 自检脚本需要兜住所有异常
        print(f"{FAIL} {name}：{type(e).__name__}: {e}")
        return False


def py_version():
    v = sys.version_info
    if v < (3, 11):
        raise RuntimeError(f"需要 Python 3.11+，当前 {platform.python_version()}")
    return f"{platform.python_version()} on {platform.system()} {platform.release()}"


def fts5():
    conn = sqlite3.connect(":memory:")
    conn.execute("CREATE VIRTUAL TABLE t USING fts5(x)")
    conn.execute("INSERT INTO t VALUES ('周末 去 爬山')")
    hit = conn.execute("SELECT bm25(t) FROM t WHERE t MATCH '爬山'").fetchone()
    assert hit is not None
    return f"SQLite {sqlite3.sqlite_version}"


def jieba_check():
    import jieba

    jieba.setLogLevel(60)
    return " / ".join(jieba.lcut("周末一起去爬山吗"))


def vector_check():
    from core.db import SCHEMA
    from core.index import KeywordStore, VectorStore

    conn = sqlite3.connect(":memory:")
    conn.executescript(SCHEMA)
    vs = VectorStore(conn)
    vs.upsert(["a", "b"], [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]])
    assert vs.search([0.9, 0.1, 0.0], k=1)[0][0] == "a"
    ks = KeywordStore(conn)
    ks.upsert([("a", "周末一起去爬山吧"), ("b", "明天上班")])
    assert ks.search("去哪爬山", k=1)[0][0] == "a"
    import numpy

    return f"SQLite + numpy {numpy.__version__}"


def browser_check():
    from core.collector.browser import resolve_channel

    ch = resolve_channel("auto")
    return f"可用浏览器通道：{ch or 'Playwright 自带 Chromium'}"


def api_check():
    from core.config import get_paths, load_config
    from core.embedder import get_embedder
    from core.llm import LLMClient

    paths = get_paths()
    cfg = load_config(paths)
    vec = get_embedder(cfg, paths).embed_query("连通性测试")
    reply = LLMClient(cfg).chat([{"role": "user", "content": "只回复两个字：你好"}], max_tokens=10)
    return f"{cfg.embedding.provider} 向量维度 {len(vec)}；{cfg.llm.model} 回复「{reply.strip()}」"


def main():
    print("== 抖音记忆助手 环境自检 ==")
    results = [
        check("Python 版本", py_version),
        check("SQLite FTS5 全文检索", fts5),
        check("jieba 中文分词", jieba_check),
        check("向量 + 关键词检索", vector_check),
        check("浏览器（采集用）", browser_check),
    ]
    if "--api" in sys.argv:
        results.append(check("大模型 / Embedding 接口", api_check))
    else:
        print(f"{WARN} 跳过 API 连通性测试（加 --api 参数开启）")
    print("\n全部通过" if all(results) else "\n有检查未通过，请根据上面的提示处理")
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.exit(main())
