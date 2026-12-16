"""Python ↔ Rust 黄金一致性对拍（Parity Test）、只读校验与性能基准脚本。

子命令：
  1. snapshot-python  用旧版 Python 引擎在独立临时目录跑导入（含重复导入幂等校验）、
                      切块、统计与脱敏，导出黄金快照 JSON，并生成 WAL 一致性副本。
  2. compare-dbs      以只读方式比对 Python 与 Rust 各自生成的 app.db（conversations /
                      messages / shared_videos / chunks / mask_map），逐字段报告差异。
  3. check-readonly   用 SQLite 备份接口制作一致性快照并计算内容哈希，验证新版首次打开
                      旧库时未做任何写入或清空。
  4. bench            在独立临时目录生成规模化虚构样本（默认 10,000 条消息），测量导入、
                      切块、统计与年份切换耗时，输出机器环境与实测数据。
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from core import chunker, db, loader, stats  # noqa: E402
from core.config import Paths, load_config  # noqa: E402
from core.masking import Masker, StreamUnmasker  # noqa: E402
from scripts.gen_fake_data import write_raw_fixtures  # noqa: E402

MASKING_SAMPLES = [
    "手机号 13800138000 和 +86-13912345678，邮箱 demo.user@example.com",
    "链接 https://example.invalid/trip/2025?a=1 还有微信号 vx: demo_wechat_99",
    "重复出现 13800138000 应该复用同一个占位符，且 demo.user@example.com 也一样",
]


def backup_sqlite(src: Path, dst: Path) -> None:
    """使用 SQLite 官方 backup API 制作 WAL 一致性副本，避免直接拷贝漏掉 -wal/-shm。"""
    dst.parent.mkdir(parents=True, exist_ok=True)
    if dst.exists():
        dst.unlink()
    src_conn = sqlite3.connect(f"file:{src}?mode=ro", uri=True)
    dst_conn = sqlite3.connect(dst)
    try:
        src_conn.backup(dst_conn)
    finally:
        dst_conn.close()
        src_conn.close()


def dump_db_tables(db_path: Path) -> dict:
    """以只读方式提取核心业务表（确定排序），用于跨语言逐字段比对或只读完整性哈希。"""
    conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    conn.row_factory = sqlite3.Row
    try:
        def fetch(sql: str) -> list[dict]:
            return [dict(r) for r in conn.execute(sql).fetchall()]

        return {
            "conversations": fetch(
                "SELECT id, name, type, owner_id, owner_from_file, msg_count, first_ts, last_ts "
                "FROM conversations ORDER BY id"
            ),
            "members": fetch(
                "SELECT conv_id, platform_id, name FROM members ORDER BY conv_id, platform_id"
            ),
            "messages": fetch(
                "SELECT id, conv_id, sender_id, sender_name, is_me, ts, type, kind, content, item_id "
                "FROM messages ORDER BY conv_id, ts, id"
            ),
            "shared_videos": fetch(
                "SELECT item_id, title, author, hashtags, first_seen FROM shared_videos ORDER BY item_id"
            ),
            "chunks": fetch(
                "SELECT id, conv_id, contact, is_group, start_ts, end_ts, msg_count, text "
                "FROM chunks ORDER BY id"
            ),
            "mask_map": fetch(
                "SELECT placeholder, original, kind FROM mask_map ORDER BY kind, placeholder"
            ),
            "meta": fetch(
                "SELECT key, value FROM meta ORDER BY key"
            ),
        }
    finally:
        conn.close()


def db_content_hash(db_path: Path) -> str:
    """对数据库内容制作一致性快照后计算 SHA-256，不受 WAL 文件物理页布局影响。"""
    with tempfile.TemporaryDirectory(prefix="dy_ro_snap_") as td:
        snap = Path(td) / "snapshot.db"
        backup_sqlite(db_path, snap)
        payload = dump_db_tables(snap)
        # 额外计入向量表行数与字节哈希，防止向量被悄悄清空或改写
        conn = sqlite3.connect(f"file:{snap}?mode=ro", uri=True)
        try:
            vec_hasher = hashlib.sha256()
            vec_count = 0
            for cid, blob in conn.execute("SELECT chunk_id, vec FROM chunk_vectors ORDER BY chunk_id"):
                vec_count += 1
                vec_hasher.update(cid.encode("utf-8"))
                vec_hasher.update(blob)
            payload["chunk_vectors_digest"] = {"count": vec_count, "sha256": vec_hasher.hexdigest()}
        finally:
            conn.close()
    raw = json.dumps(payload, ensure_ascii=False, sort_keys=True).encode("utf-8")
    return hashlib.sha256(raw).hexdigest()


def cmd_snapshot_python(args: argparse.Namespace) -> int:
    work_dir = args.work_dir or Path(tempfile.mkdtemp(prefix="dy_py_parity_"))
    paths = Paths(work_dir).ensure()
    cfg = load_config(paths)

    raw_dir = args.raw_dir
    if raw_dir is None:
        raw_dir = paths.raw_jsonl
        write_raw_fixtures(raw_dir)

    # 1. 首次导入
    reports_1, owner_1 = loader.import_paths([raw_dir], paths=paths, cfg=cfg, copy=False)
    with db.session(paths) as conn:
        count_after_first = conn.execute("SELECT COUNT(*) FROM messages").fetchone()[0]

    # 2. 重复导入同一目录，断言消息数绝不增加
    reports_2, owner_2 = loader.import_paths([raw_dir], paths=paths, cfg=cfg, copy=False)
    with db.session(paths) as conn:
        count_after_second = conn.execute("SELECT COUNT(*) FROM messages").fetchone()[0]
        if count_after_first != count_after_second:
            print(f"❌ 重复导入幂等失败：首次 {count_after_first} 条，二次 {count_after_second} 条")
            return 1
        if any(r.added != 0 for r in reports_2):
            print("❌ 重复导入时出现非零 added 计数")
            return 1

        # 3. 切块（写入 chunks 表，便于和 Rust 逐块对比内容与哈希 ID）
        chunks = list(chunker.build_chunks(conn, cfg.chunk, include_groups=False))
        conn.execute("DELETE FROM chunks")
        conn.executemany(
            "INSERT INTO chunks(id, conv_id, contact, is_group, start_ts, end_ts, msg_count, text) "
            "VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            [(c.id, c.conv_id, c.contact, int(c.is_group), c.start_ts, c.end_ts, c.msg_count, c.text) for c in chunks],
        )

        # 4. 脱敏与流式分片还原验证
        masker = Masker(conn)
        masked_outputs: list[dict] = []
        for text in MASKING_SAMPLES:
            masked = masker.mask(text)
            # 按每 2 个字符切分模拟 SSE 分片，验证跨分片占位符还原完全无损
            su = StreamUnmasker(masker)
            restored = "".join(su.feed(masked[i : i + 2]) for i in range(0, len(masked), 2)) + su.flush()
            if restored != text:
                print(f"❌ 流式脱敏还原不一致：\n  原文：{text}\n  还原：{restored}")
                return 1
            masked_outputs.append({"original": text, "masked": masked})
        masker.save()

        # 5. 精确统计
        stats_bundle = {
            "all_private": stats.compute(conn, include_groups=False),
            "year_2024": stats.compute(conn, year=2024, include_groups=False),
            "year_2025": stats.compute(conn, year=2025, include_groups=False),
            "all_with_groups": stats.compute(conn, include_groups=True),
        }

    # 导出 WAL 一致性快照并序列化黄金数据
    backup_path = paths.db.with_name("app_backup.db")
    backup_sqlite(paths.db, backup_path)
    tables = dump_db_tables(backup_path)
    golden = {
        "owner": owner_1,
        "owner_repeat": owner_2,
        "idempotent_messages": count_after_first,
        "import_first": [
            {
                "source": r.source,
                "conv_id": r.conv_id,
                "added": r.added,
                "duplicates": r.duplicates,
                "dropped": r.dropped,
                "bad_lines": r.bad_lines,
                "no_timestamp": r.no_timestamp,
            }
            for r in reports_1
        ],
        "tables": tables,
        "masking": masked_outputs,
        "stats": stats_bundle,
        "db_hash": db_content_hash(paths.db),
    }

    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(golden, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"✅ 已生成 Python 黄金快照：{args.out}（messages={count_after_first}, chunks={len(chunks)}）")
    else:
        print(
            json.dumps(
                {
                    "work_dir": str(work_dir),
                    "db": str(paths.db),
                    "messages": count_after_first,
                    "chunks": len(chunks),
                    "db_hash": golden["db_hash"],
                },
                ensure_ascii=False,
                indent=2,
            )
        )
    return 0


def _normalize_row(table: str, row: dict) -> dict:
    """对 JSON 字符串列做语义归一化（如 Python json.dumps 含空格 vs serde_json 紧凑格式）。"""
    if table == "shared_videos" and isinstance(row.get("hashtags"), str):
        try:
            row = {**row, "hashtags": json.loads(row["hashtags"])}
        except ValueError:
            pass
    return row


def _diff_records(name: str, py_rows: list[dict], rs_rows: list[dict], *, max_diffs: int = 10) -> list[str]:
    diffs: list[str] = []
    if len(py_rows) != len(rs_rows):
        diffs.append(f"[{name}] 行数不一致：Python={len(py_rows)} vs Rust={len(rs_rows)}")
    for idx, (a, b) in enumerate(zip(py_rows, rs_rows, strict=False)):
        na, nb = _normalize_row(name, a), _normalize_row(name, b)
        if na != nb:
            diffs.append(f"[{name}] 第 {idx} 行不一致：\n  Python: {na}\n  Rust:   {nb}")
            if len(diffs) >= max_diffs:
                break
    return diffs


def cmd_compare_dbs(args: argparse.Namespace) -> int:
    py_data = dump_db_tables(args.py_db)
    rs_data = dump_db_tables(args.rs_db)

    tables_to_check = args.tables or ["conversations", "members", "messages", "shared_videos", "chunks", "mask_map"]
    all_diffs: list[str] = []
    for tbl in tables_to_check:
        diffs = _diff_records(tbl, py_data[tbl], rs_data[tbl])
        if diffs:
            all_diffs.extend(diffs)
        else:
            print(f"✅ {tbl}: {len(py_data[tbl])} 行逐字段完全一致")

    if args.py_stats and args.rs_stats:
        py_st = json.loads(args.py_stats.read_text(encoding="utf-8"))
        rs_st = json.loads(args.rs_stats.read_text(encoding="utf-8"))
        if py_st != rs_st:
            all_diffs.append("[stats] 统计 JSON 不一致（请核对 totals / monthly / heatmap / contacts 字段）")
        else:
            print("✅ stats JSON 完全一致")

    if all_diffs:
        print("\n❌ 发现跨语言差异：")
        for line in all_diffs:
            print(line)
        return 1

    print("\n✅ Python ↔ Rust 对拍全部一致！")
    return 0


def cmd_check_readonly(args: argparse.Namespace) -> int:
    digest = db_content_hash(args.db)
    if args.expect_hash:
        if digest != args.expect_hash:
            print(f"❌ 数据库内容已发生变化！\n  期望: {args.expect_hash}\n  实际: {digest}")
            return 1
        print(f"✅ 只读完整性校验通过（内容哈希未变化：{digest[:16]}...）")
        return 0
    print(digest)
    return 0


def _compare_stats_strict(label: str, py_s: dict, rs_s: dict) -> list[str]:
    """比对 Python 与 Rust 统计结果：所有精确数字与结构严格一致，同频排行忽略并列次序。"""
    diffs: list[str] = []
    exact_keys = [
        "range",
        "totals",
        "monthly",
        "heatmap",
        "contacts",
        "share_topics",
        "active_days",
        "longest_streak",
        "busiest_day",
        "latest_night",
    ]
    for key in exact_keys:
        if py_s.get(key) != rs_s.get(key):
            diffs.append(f"[stats:{label}.{key}] 不一致：\n  PY: {py_s.get(key)}\n  RS: {rs_s.get(key)}")
    for key in ("emoji_top", "share_authors_top"):
        py_map = {item[0]: item[1] for item in py_s.get(key, [])}
        rs_map = {item[0]: item[1] for item in rs_s.get(key, [])}
        if py_map != rs_map:
            diffs.append(f"[stats:{label}.{key}] 频次映射不一致：\n  PY: {py_map}\n  RS: {rs_map}")
    return diffs


def cmd_run_rust(args: argparse.Namespace) -> int:
    """一键执行 Stage 0 只读验收 + Stage 1 Python ↔ Rust 全量黄金对拍。"""
    rs_bin = args.rust_bin.resolve()
    if not rs_bin.exists():
        print(f"❌ 找不到 Rust CLI 可执行文件：{rs_bin}")
        return 1

    with tempfile.TemporaryDirectory(prefix="dy_full_parity_") as td:
        root = Path(td)
        raw_dir = root / "raw"
        py_dir = root / "py"
        rs_dir = root / "rs"
        mask_file = root / "mask_samples.json"
        golden_file = root / "py_golden.json"

        write_raw_fixtures(raw_dir)
        mask_file.write_text(json.dumps(MASKING_SAMPLES, ensure_ascii=False), encoding="utf-8")

        # 1. Python 基线快照（含重复导入幂等、切块、流式脱敏、统计）
        rc = cmd_snapshot_python(
            argparse.Namespace(raw_dir=raw_dir, work_dir=py_dir, out=golden_file)
        )
        if rc != 0:
            return rc
        py_golden = json.loads(golden_file.read_text(encoding="utf-8"))

        # 2. Stage 0 只读校验：让 Rust overview 直接读取 Python 的 WAL app.db，校验哈希零变化
        ro_hash_before = db_content_hash(py_dir / "app.db")
        ro_env = {**os.environ, "DOUYIN_AGENT_DATA_DIR": str(py_dir)}
        ov_proc = subprocess.run(
            [str(rs_bin), "overview", "--json"],
            env=ro_env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=True,
        )
        ov = json.loads(ov_proc.stdout)
        ro_hash_after = db_content_hash(py_dir / "app.db")
        if ro_hash_before != ro_hash_after:
            print("❌ Stage 0 只读校验失败：Rust overview 修改了旧版数据库！")
            return 1
        print(f"✅ Stage 0 只读校验通过：overview={ov}，旧库内容哈希 0 变化")

        # 3. Rust 首次导入 + 二次重复导入幂等校验
        rs_env = {**os.environ, "DOUYIN_AGENT_DATA_DIR": str(rs_dir)}
        subprocess.run(
            [str(rs_bin), "import", "--no-copy", "--json", str(raw_dir)],
            env=rs_env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=True,
        )
        imp2 = subprocess.run(
            [str(rs_bin), "import", "--no-copy", "--json", str(raw_dir)],
            env=rs_env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=True,
        )
        imp2_json = json.loads(imp2.stdout)
        if any(r["added"] != 0 for r in imp2_json["reports"]):
            print(f"❌ Rust 重复导入幂等失败：{imp2_json}")
            return 1
        print("✅ Rust 重复导入幂等校验通过（二次导入 added 全部为 0）")

        # 4. Rust 切块 + 脱敏 + 流式分片还原
        prep_proc = subprocess.run(
            [str(rs_bin), "parity-prep", "--mask-file", str(mask_file)],
            env=rs_env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=True,
        )
        rs_prep = json.loads(prep_proc.stdout)

        # 5. 比对核心数据库表
        py_tables = dump_db_tables(py_dir / "app.db")
        rs_tables = dump_db_tables(rs_dir / "app.db")
        all_diffs: list[str] = []
        for tbl in ("conversations", "members", "messages", "shared_videos", "mask_map"):
            diffs = _diff_records(tbl, py_tables[tbl], rs_tables[tbl])
            if diffs:
                all_diffs.extend(diffs)
            else:
                print(f"✅ {tbl}: {len(py_tables[tbl])} 行逐字段完全一致")

        # 6. 比对切块（含 SHA-1 块 ID、起止时间、消息数、渲染文本）
        rs_chunks = sorted(
            [
                {
                    "id": c["id"],
                    "conv_id": c["conv_id"],
                    "contact": c["contact"],
                    "is_group": int(bool(c["is_group"])),
                    "start_ts": c["start_ts"],
                    "end_ts": c["end_ts"],
                    "msg_count": c["msg_count"],
                    "text": c["text"],
                }
                for c in rs_prep["chunks"]
            ],
            key=lambda x: x["id"],
        )
        chunk_diffs = _diff_records("chunks", py_tables["chunks"], rs_chunks)
        if chunk_diffs:
            all_diffs.extend(chunk_diffs)
        else:
            print(f"✅ chunks: {len(rs_chunks)} 块（含 SHA-1 块 ID 与文本）逐字段完全一致")

        # 7. 比对脱敏输出
        if py_golden["masking"] != rs_prep["masking"]:
            all_diffs.append(
                f"[masking] 脱敏输出不一致：\n  PY: {py_golden['masking']}\n  RS: {rs_prep['masking']}"
            )
        else:
            print(f"✅ masking: {len(rs_prep['masking'])} 条样例脱敏占位符与流式还原完全一致")

        # 8. 比对精确统计（全部 / 2024 / 2025）
        for label, extra in (
            ("all_private", []),
            ("year_2024", ["--year", "2024"]),
            ("year_2025", ["--year", "2025"]),
        ):
            st_proc = subprocess.run(
                [str(rs_bin), "stats", *extra, "--json"],
                env=rs_env,
                capture_output=True,
                text=True,
                encoding="utf-8",
                check=True,
            )
            rs_st = json.loads(st_proc.stdout)
            st_diffs = _compare_stats_strict(label, py_golden["stats"][label], rs_st)
            if st_diffs:
                all_diffs.extend(st_diffs)
            else:
                print(f"✅ stats[{label}]: 全部精确指标、月度、热力图、联系人排行与主题完全一致")

        if all_diffs:
            print("\n❌ 发现 Python ↔ Rust 差异：")
            for d in all_diffs:
                print(d)
            return 1

    print("\n🎉 Stage 0 只读校验 + Stage 1 Python ↔ Rust 全量黄金对拍 100% 通过！")
    return 0


def cmd_bench(args: argparse.Namespace) -> int:
    with tempfile.TemporaryDirectory(prefix="dy_bench_") as td:
        root = Path(td)
        raw_dir = root / "raw"
        py_dir = root / "py"
        write_raw_fixtures(raw_dir, scale=args.scale)

        paths = Paths(py_dir).ensure()
        cfg = load_config(paths)

        t0 = time.perf_counter()
        loader.import_paths([raw_dir], paths=paths, cfg=cfg, copy=False)
        import_ms = (time.perf_counter() - t0) * 1000

        with db.session(paths) as conn:
            msg_count = conn.execute("SELECT COUNT(*) FROM messages").fetchone()[0]

            t1 = time.perf_counter()
            chunks = list(chunker.build_chunks(conn, cfg.chunk, include_groups=False))
            chunk_ms = (time.perf_counter() - t1) * 1000

            t2 = time.perf_counter()
            stats.compute(conn, include_groups=False)
            stats_all_ms = (time.perf_counter() - t2) * 1000

            year_runs: list[float] = []
            for yr in (2024, 2025, 2024, 2025, 2024):
                ts = time.perf_counter()
                stats.compute(conn, year=yr, include_groups=False)
                year_runs.append((time.perf_counter() - ts) * 1000)
            year_switch_avg_ms = sum(year_runs) / len(year_runs)

        result: dict = {
            "environment": {
                "os": platform.platform(),
                "python": platform.python_version(),
                "cpu_count": os.cpu_count(),
            },
            "scale": {
                "requested_bench_messages": args.scale,
                "total_messages": msg_count,
                "total_chunks": len(chunks),
            },
            "python_ms": {
                "import": round(import_ms, 2),
                "chunking": round(chunk_ms, 2),
                "stats_all": round(stats_all_ms, 2),
                "stats_year_switch_avg": round(year_switch_avg_ms, 2),
            },
        }

        if args.rust_bin:
            rs_bin = args.rust_bin.resolve()
            rs_dir = root / "rs"
            rs_env = {**os.environ, "DOUYIN_AGENT_DATA_DIR": str(rs_dir)}

            rt0 = time.perf_counter()
            subprocess.run(
                [str(rs_bin), "import", "--no-copy", "--json", str(raw_dir)],
                env=rs_env,
                capture_output=True,
                check=True,
            )
            rs_import_ms = (time.perf_counter() - rt0) * 1000

            prep_proc = subprocess.run(
                [str(rs_bin), "parity-prep", "--bench-stats"],
                env=rs_env,
                capture_output=True,
                text=True,
                encoding="utf-8",
                check=True,
            )
            prep_data = json.loads(prep_proc.stdout)
            rs_chunk_ms = float(prep_data["chunk_ms"])
            rs_stats_all_ms = float(prep_data["stats_all_ms"])
            rs_year_avg_ms = float(prep_data["stats_year_switch_avg_ms"])

            result["rust_release_ms"] = {
                "import_cli": round(rs_import_ms, 2),
                "chunking_in_process": round(rs_chunk_ms, 2),
                "stats_all_in_process": round(rs_stats_all_ms, 2),
                "stats_year_switch_avg_in_process": round(rs_year_avg_ms, 2),
            }
            result["speedup"] = {
                "import": round(import_ms / max(rs_import_ms, 0.01), 2),
                "chunking": round(chunk_ms / max(rs_chunk_ms, 0.01), 2),
                "stats_all": round(stats_all_ms / max(rs_stats_all_ms, 0.01), 2),
                "stats_year_switch": round(year_switch_avg_ms / max(rs_year_avg_ms, 0.01), 2),
            }

    print(json.dumps(result, ensure_ascii=False, indent=2))
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding="utf-8")
    return 0


def main() -> int:
    for _stream in (sys.stdout, sys.stderr):
        if hasattr(_stream, "reconfigure"):
            _stream.reconfigure(errors="replace")

    parser = argparse.ArgumentParser(description="Python ↔ Rust 对拍、只读校验与性能基准工具")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_snap = sub.add_parser("snapshot-python", help="生成 Python 黄金对拍快照并校验重复导入幂等")
    p_snap.add_argument("--raw-dir", type=Path, default=None, help="输入 ChatLab 样本目录（省略则自动生成虚构样本）")
    p_snap.add_argument("--work-dir", type=Path, default=None, help="工作目录（默认独立临时目录）")
    p_snap.add_argument("--out", type=Path, default=None, help="黄金快照 JSON 输出路径")
    p_snap.set_defaults(func=cmd_snapshot_python)

    p_cmp = sub.add_parser("compare-dbs", help="逐字段比对 Python 与 Rust 生成的 app.db")
    p_cmp.add_argument("--py-db", type=Path, required=True)
    p_cmp.add_argument("--rs-db", type=Path, required=True)
    p_cmp.add_argument("--py-stats", type=Path, default=None)
    p_cmp.add_argument("--rs-stats", type=Path, default=None)
    p_cmp.add_argument("--tables", nargs="*", default=None)
    p_cmp.set_defaults(func=cmd_compare_dbs)

    p_ro = sub.add_parser("check-readonly", help="计算或比对数据库一致性内容哈希，验证只读无写入")
    p_ro.add_argument("--db", type=Path, required=True)
    p_ro.add_argument("--expect-hash", type=str, default=None)
    p_ro.set_defaults(func=cmd_check_readonly)

    p_run = sub.add_parser("run-rust", help="一键运行 Stage 0 只读校验 + Stage 1 Python ↔ Rust 全量对拍")
    p_run.add_argument(
        "--rust-bin",
        type=Path,
        default=ROOT / "src-tauri" / "target" / "release" / "douyin-agent-rs",
        help="douyin-agent-rs 可执行文件路径",
    )
    p_run.set_defaults(func=cmd_run_rust)

    p_bench = sub.add_parser("bench", help="运行规模化基准测试（默认 10,000 条消息，可选对比 Rust CLI）")
    p_bench.add_argument("--scale", type=int, default=10000)
    p_bench.add_argument("--rust-bin", type=Path, default=None, help="可选：同时对比 douyin-agent-rs 耗时")
    p_bench.add_argument("--json-out", type=Path, default=None)
    p_bench.set_defaults(func=cmd_bench)

    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
