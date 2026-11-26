"""命令行入口：douyin-agent <命令>。界面里的每个操作背后都是这里的一个命令。"""
from __future__ import annotations

import sys
from pathlib import Path
from typing import Annotated

import typer

from core import db
from core.config import get_paths, load_config, save_config

app = typer.Typer(help="抖音记忆助手", no_args_is_help=True, add_completion=False)


@app.callback()
def _setup() -> None:
    # Windows 控制台默认 GBK，打印 emoji 会抛 UnicodeEncodeError
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(errors="replace")


@app.command("import")
def import_cmd(
    targets: Annotated[list[Path], typer.Argument(help="ChatLab 格式的 .jsonl / .json 文件，或包含它们的文件夹")],
    copy: Annotated[bool, typer.Option(help="把文件复制一份到 data/raw_jsonl/")] = True,
) -> None:
    """导入聊天记录（可重复导入，已有的消息会自动跳过）。"""
    from core.loader import import_paths

    missing = [str(t) for t in targets if not t.exists()]
    if missing:
        typer.echo(f"找不到文件：{', '.join(missing)}", err=True)
        raise typer.Exit(1)
    reports, owner = import_paths(targets, copy=copy)
    if not reports:
        typer.echo("没有找到 .jsonl / .json 文件")
        raise typer.Exit(1)
    for r in reports:
        typer.echo(r.summary())
    if owner is None:
        typer.echo("\n⚠️ 无法判断哪个账号是「你」。请用 `douyin-agent info` 查看发送者，再用 `douyin-agent set-owner <ID>` 指定。")
    if any(r.error for r in reports):
        raise typer.Exit(1)


@app.command()
def info() -> None:
    """查看已导入的会话和消息统计。"""
    with db.session() as conn:
        convs = conn.execute(
            "SELECT id, name, type, owner_id, msg_count, first_ts, last_ts FROM conversations ORDER BY msg_count DESC"
        ).fetchall()
        if not convs:
            typer.echo("还没有导入任何聊天记录。先运行：douyin-agent import <文件>")
            return
        kinds = conn.execute("SELECT kind, COUNT(*) FROM messages GROUP BY kind ORDER BY 2 DESC").fetchall()
        voice_text = conn.execute(
            "SELECT COUNT(*) FROM messages WHERE kind = 'voice' AND content != '[语音]'"
        ).fetchone()[0]
        typer.echo(f"共 {len(convs)} 个会话，{sum(c['msg_count'] for c in convs)} 条消息\n")
        for c in convs:
            span = f"{_date(c['first_ts'])} ~ {_date(c['last_ts'])}" if c["first_ts"] else "-"
            label = "群聊" if c["type"] == "group" else "私聊"
            typer.echo(f"  [{label}] {c['name']}：{c['msg_count']} 条，{span}")
        from core.loader import KIND_NAMES

        typer.echo("\n按类别：" + "、".join(f"{KIND_NAMES.get(k, k)} {n}" for k, n in kinds))
        voice_total = next((n for k, n in kinds if k == "voice"), 0)
        if voice_total:
            typer.echo(f"语音有转写文字：{voice_text}/{voice_total}")
        videos, tagged = conn.execute(
            "SELECT COUNT(*), SUM(hashtags != '[]') FROM shared_videos"
        ).fetchone()
        if videos:
            typer.echo(f"分享视频：{videos} 个不同视频，其中 {tagged or 0} 个标题里带 #话题")
        unknown = [c["name"] for c in convs if not c["owner_id"]]
        if unknown:
            typer.echo(f"\n⚠️ 这些会话还不知道哪个账号是「你」：{'、'.join(unknown)}")
            senders = conn.execute(
                "SELECT sender_id, MAX(sender_name), COUNT(*) FROM messages GROUP BY sender_id ORDER BY 3 DESC LIMIT 10"
            ).fetchall()
            typer.echo("发送者（ID / 昵称 / 消息数）：")
            for s in senders:
                typer.echo(f"  {s[0]}  {s[1]}  {s[2]}")


@app.command("set-owner")
def set_owner(owner_id: Annotated[str, typer.Argument(help="你自己的账号 ID（info 里列出的发送者 ID）")]) -> None:
    """手动指定哪个账号是「你」。"""
    from core.loader import resolve_owner

    paths = get_paths()
    cfg = load_config(paths)
    cfg.owner_id = owner_id
    save_config(cfg, paths)
    with db.session(paths) as conn:
        # 文件里明确标明的 ownerId 保留；推断出来的全部按手动指定的重算
        conn.execute("UPDATE conversations SET owner_id = NULL WHERE owner_from_file = 0")
        resolve_owner(conn, owner_id)
        mine = conn.execute("SELECT COUNT(*) FROM messages WHERE is_me = 1").fetchone()[0]
    typer.echo(f"已设置。你发出的消息共 {mine} 条。")


def _print_event(evt: dict) -> None:
    if evt.get("event") == "error":
        typer.echo(f"❌ {evt.get('message')}", err=True)


@app.command()
def login(timeout: Annotated[int, typer.Option(help="最多等待扫码的秒数")] = 300) -> None:
    """弹出浏览器，用抖音 App 扫码登录。登录状态保存在 data/collector/，只需登录一次。"""
    from core.collector.runner import run_worker

    raise typer.Exit(run_worker(["login", "--timeout", str(timeout)], on_line=typer.echo, on_event=_print_event))


@app.command()
def conversations() -> None:
    """列出抖音私信里的会话（需要先登录），用于选择要导出哪些。"""
    from core.collector.runner import conversations_file, run_worker

    items: list[dict] = []

    def on_event(evt: dict) -> None:
        if evt.get("event") == "conversations":
            items.extend(evt["items"])
        _print_event(evt)

    code = run_worker(["list", "--out", str(conversations_file(get_paths().ensure()))], on_line=typer.echo,
                      on_event=on_event)
    if items:
        typer.echo(f"\n共 {len(items)} 个会话：")
        for i, c in enumerate(items, 1):
            typer.echo(f"  {i:>3}. {c['nickname']}  （{c['time']}）")
        typer.echo('\n导出示例：douyin-agent export --names "昵称1,昵称2"')
    raise typer.Exit(code)


@app.command()
def export(
    names: Annotated[str, typer.Option(help="要导出的会话昵称，逗号分隔（用 conversations 查看）")],
    incremental: Annotated[bool, typer.Option(help="只拉取新消息")] = False,
    auto_import: Annotated[bool, typer.Option("--import/--no-import", help="导出后自动导入知识库")] = True,
) -> None:
    """采集指定会话 → 导出 ChatLab JSONL 到 data/raw_jsonl/ → 自动导入。"""
    from core.collector.runner import run_worker
    from core.loader import import_paths

    paths = get_paths().ensure()
    args = ["extract", "--names", names] + (["--incremental"] if incremental else [])
    code = run_worker(args, on_line=typer.echo, on_event=_print_event, paths=paths)
    if code:
        raise typer.Exit(code)
    files: list[Path] = []

    def on_event(evt: dict) -> None:
        if evt.get("event") == "exported":
            files.append(Path(evt["file"]))
        _print_event(evt)

    code = run_worker(["export", "--out-dir", str(paths.raw_jsonl), "--names", names], on_line=typer.echo,
                      on_event=on_event, paths=paths)
    if code or not auto_import:
        raise typer.Exit(code)
    typer.echo("\n== 导入知识库 ==")
    reports, owner = import_paths(files, paths, copy=False)
    for r in reports:
        typer.echo(r.summary())


def _parse_day(value: str | None, end: bool = False) -> int | None:
    import datetime

    if not value:
        return None
    try:
        day = datetime.datetime.strptime(value, "%Y-%m-%d")
    except ValueError:
        typer.echo(f"日期格式应为 2024-03-01，收到：{value}", err=True)
        raise typer.Exit(2) from None
    return int((day + datetime.timedelta(days=1 if end else 0)).timestamp()) - (1 if end else 0)


ContactOpt = Annotated[list[str] | None, typer.Option("--contact", "-c", help="只查这个联系人（可多次指定）")]
SinceOpt = Annotated[str | None, typer.Option(help="开始日期，如 2024-01-01")]
UntilOpt = Annotated[str | None, typer.Option(help="结束日期，如 2024-12-31")]


@app.command()
def build(
    rebuild: Annotated[bool, typer.Option(help="清空后全部重算")] = False,
    videos: Annotated[bool, typer.Option("--videos/--no-videos", help="用大模型归类分享视频的主题")] = True,
) -> None:
    """建知识库：分享视频主题归类 → 切块 → 关键词索引 → 向量化（增量，可中断续跑）。"""
    from core.build import build as run_build

    last = {"stage": None}

    def progress(stage: str, done: int, total: int) -> None:
        if stage != last["stage"]:
            typer.echo(f"[{stage}]")
            last["stage"] = stage
        typer.echo(f"  {done}/{total}")

    report = run_build(on_progress=progress, rebuild=rebuild, classify_videos=videos)
    typer.echo(report.summary())


@app.command()
def search(
    query: Annotated[str, typer.Argument(help="要找的内容")],
    contact: ContactOpt = None,
    since: SinceOpt = None,
    until: UntilOpt = None,
    k: Annotated[int, typer.Option(help="返回几个片段")] = 5,
) -> None:
    """只检索、不调用大模型：看看能找到哪些聊天片段（不花钱，用来调试和评测）。"""
    from core.embedder import get_embedder
    from core.retriever import resolve_contacts
    from core.retriever import search as run_search

    paths = get_paths()
    cfg = load_config(paths)
    with db.session(paths) as conn:
        conv_ids = resolve_contacts(conn, contact) if contact else None
        hits = run_search(conn, get_embedder(cfg, paths), query, cfg.retrieval, conv_ids,
                          _parse_day(since), _parse_day(until, end=True), k=k)
    if not hits:
        typer.echo("没有找到相关片段。还没建库的话先运行：douyin-agent build")
    for i, h in enumerate(hits, 1):
        typer.echo(f"\n── [{i}] 相关度 {h.score:.4f} ──\n{h.text}")


@app.command()
def ask(
    question: Annotated[str, typer.Argument(help="你的问题")],
    contact: ContactOpt = None,
    since: SinceOpt = None,
    until: UntilOpt = None,
    sources: Annotated[bool, typer.Option("--sources/--no-sources", help="显示引用的聊天片段")] = True,
) -> None:
    """向你的聊天记录提问。"""
    from core.agent import ask as run_ask
    from core.llm import LLMError

    if not load_config().llm_ready:
        typer.echo("还没配置大模型 API Key：请在 data/config.yaml 的 llm.api_key 填入你的 DeepSeek Key", err=True)
        raise typer.Exit(2)
    answer = run_ask(question, contacts=contact, since=_parse_day(since), until=_parse_day(until, end=True))
    if answer.note:
        typer.echo(f"⚠️ {answer.note}")
    try:
        for piece in answer.stream:
            typer.echo(piece, nl=False)
    except LLMError as e:
        typer.echo(f"\n❌ {e}", err=True)
        raise typer.Exit(1) from None
    typer.echo()
    if sources and answer.sources:
        typer.echo("\n── 出处 ──")
        for i, h in enumerate(answer.sources, 1):
            first = h.text.split("\n", 1)[0]
            typer.echo(f"[{i}] {first}")


YearOpt = Annotated[int | None, typer.Option(help="只统计这一年，如 2026；不填则统计全部")]


@app.command()
def stats(year: YearOpt = None, contact: ContactOpt = None) -> None:
    """聊天统计：消息量、活跃时段、回复速度、谁更主动、表情和分享视频（由代码精确计算）。"""
    from core.retriever import resolve_contacts
    from core.stats import compute, stats_card

    cfg = load_config()
    with db.session() as conn:
        conv_ids = resolve_contacts(conn, contact) if contact else None
        s = compute(conn, year=year, conv_ids=conv_ids, include_groups=cfg.privacy.include_groups)
    typer.echo(stats_card(s, max_contacts=20))
    if s["busiest_day"]:
        b = s["busiest_day"]
        typer.echo(f"- 最忙的一天：{b['date']}，{b['count']} 条（主要和 {b['contact']}）")
    if s["latest_night"]:
        n = s["latest_night"]
        typer.echo(f"- 你最晚的一条消息：{n['date']} {n['time']}，发给 {n['contact']}")


@app.command()
def report(
    year: YearOpt = None,
    ai: Annotated[bool, typer.Option("--ai/--no-ai", help="让 AI 根据统计数字写一段年度寄语")] = True,
    open_browser: Annotated[bool, typer.Option("--open/--no-open", help="生成后用浏览器打开")] = False,
) -> None:
    """生成年度报告（HTML，含图表），保存在 data/reports/。"""
    from core.report import narrative, write
    from core.stats import compute

    paths = get_paths()
    cfg = load_config(paths)
    with db.session(paths) as conn:
        s = compute(conn, year=year, include_groups=cfg.privacy.include_groups)
    if not s["totals"]["messages"]:
        typer.echo("这个时间范围里没有聊天记录")
        raise typer.Exit(1)
    story = None
    if ai and cfg.llm_ready:
        from core.llm import LLMError

        typer.echo("正在让 AI 写年度寄语……")
        try:
            story = narrative(s, cfg)
        except LLMError as e:
            typer.echo(f"⚠️ 年度寄语没写成：{e}（报告的其它部分照常生成）")
    out = write(s, paths, story)
    typer.echo(f"✅ 报告已生成：{out}")
    if open_browser:
        import webbrowser

        webbrowser.open(out.as_uri())


@app.command()
def profile(
    estimate_only: Annotated[bool, typer.Option("--estimate", help="只估算要处理多少内容，不调用大模型")] = False,
) -> None:
    """生成「AI 眼中的你」个人画像（data/my_profile.md），可手动修改；问答时会参考它。"""
    from core.profiler import build_profile, estimate

    plan = estimate()
    typer.echo(plan.summary())
    if estimate_only:
        return
    if not load_config().llm_ready:
        typer.echo("还没配置大模型 API Key：请在 data/config.yaml 的 llm.api_key 填入你的 DeepSeek Key", err=True)
        raise typer.Exit(2)
    from core.llm import LLMError

    def progress(stage: str, done: int, total: int) -> None:
        typer.echo(f"  [{stage}] {done}/{total}")

    try:
        result = build_profile(on_progress=progress)
    except LLMError as e:
        typer.echo(f"❌ {e}", err=True)
        raise typer.Exit(1) from None
    if result["windows_failed"]:
        typer.echo(f"⚠️ 有 {result['windows_failed']} 段没处理成功（{'；'.join(result['errors'])}），再运行一次会自动补上")
    typer.echo(f"✅ 画像已生成：{result['path']}")


def _free_port(start: int = 8501) -> int:
    import socket

    for port in range(start, start + 50):
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            if s.connect_ex(("127.0.0.1", port)) != 0:
                return port
    return start


@app.command()
def ui(
    port: Annotated[int | None, typer.Option(help="端口，不填则从 8501 开始找空闲端口")] = None,
    open_browser: Annotated[bool, typer.Option("--open/--no-open", help="启动后自动打开浏览器")] = True,
) -> None:
    """启动图形界面。"""
    import subprocess

    from core.config import ROOT_DIR

    port = port or _free_port()
    typer.echo(f"界面地址：http://localhost:{port}  （关闭这个窗口即可退出）")
    cmd = [sys.executable, "-m", "streamlit", "run", str(ROOT_DIR / "app.py"), "--server.port", str(port),
           "--server.headless", "false" if open_browser else "true"]
    raise typer.Exit(subprocess.call(cmd, cwd=ROOT_DIR))


def _date(ts: int | None) -> str:
    import datetime

    return datetime.datetime.fromtimestamp(ts).strftime("%Y-%m-%d") if ts else "-"


if __name__ == "__main__":
    app()
