"""采集子进程：python -m core.collector.worker <login|cookie-login|status|list|extract|export|voices> ...

只由 runner.py 启动（它负责设置环境变量），不要在 Streamlit 进程里直接 import：
Playwright 在 Windows 上和 Streamlit 的事件循环会冲突。
输出里以 @@ 开头的行是给调用方解析的 JSON 事件，其余是给人看的日志。
"""
from __future__ import annotations

import argparse
import asyncio
import hashlib
import json
import os
import re
import sys
import time
from pathlib import Path

UPSTREAM_DIR = Path(__file__).resolve().parent / "upstream"
DOUYIN_URL = "https://www.douyin.com/"
# 私聊会话 ID 形如 0:1:<uid>:<uid>，两个 uid 就是聊天双方
_PRIVATE_CONV_RE = re.compile(r"^\d+:\d+:(\d+):(\d+)$")


def event(kind: str, /, **data) -> None:
    print("@@" + json.dumps({"event": kind, **data}, ensure_ascii=False), flush=True)


# ── 取消 ─────────────────────────────────────────────────────────
# 界面上点「取消」时，后台任务（core/tasks.py）创建这个环境变量指向的文件，采集在安全的地方停下：
# 不能直接杀进程——全量采集会先删掉会话的旧消息再重新拉，结束时才把旧消息合并回去，硬杀会丢历史。
CANCEL_ENV = "DOUYIN_AGENT_CANCEL_FILE"


class Cancelled(BaseException):
    """用户取消了采集。

    继承 BaseException 而不是 Exception：上游代码到处是 except Exception（重试、跳过出错的会话），
    会把取消当成普通错误吞掉、接着采下一个会话；BaseException 会一路传出去，途中照常执行所有 finally
    （把旧消息合并回去、关闭浏览器）。
    """


def cancel_requested() -> bool:
    flag = os.environ.get(CANCEL_ENV)
    return bool(flag) and os.path.exists(flag)


def guard_page(scraper) -> None:
    """给采集用的页面装上取消检查：上游每拉一批消息、每做一次页面操作都要调用 page.evaluate，在这里检查。

    不改上游代码（core/collector/upstream），以后同步上游更新时不用再合这部分补丁。
    """
    page = scraper.page
    original = page.evaluate

    async def evaluate(*args, **kwargs):
        if cancel_requested():
            # 全量采集拉到一半：标成「中途停止」，结束时上游会把这个会话的旧消息合并回去（见 UPSTREAM.md 第 6 条）
            scraper._fetch_aborted = True
            raise Cancelled
        return await original(*args, **kwargs)

    page.evaluate = evaluate


def _launch_kwargs(headless: bool) -> dict:
    return {
        "headless": headless,
        "channel": os.environ.get("DOUYIN_BROWSER_CHANNEL") or None,
        "viewport": {"width": 1280, "height": 800},
        "locale": "zh-CN",
        "args": ["--disable-blink-features=AutomationControlled"],
    }


def _has_session(cookies: list[dict]) -> bool:
    # sessionid 是 httpOnly cookie，只能从浏览器 cookie 罐里读；值为空的残留不算登录
    return any(c.get("name") == "sessionid" and c.get("value") for c in cookies)


async def login(timeout: int) -> int:
    """弹出浏览器让用户扫码。逻辑参照上游 login.py，去掉了 Docker 同步。"""
    from common import paths
    from playwright.async_api import async_playwright

    os.makedirs(paths.BROWSER_PROFILE, exist_ok=True)
    async with async_playwright() as pw:
        ctx = await pw.chromium.launch_persistent_context(paths.BROWSER_PROFILE, **_launch_kwargs(False))
        await ctx.add_init_script("Object.defineProperty(navigator, 'webdriver', {get: () => undefined});")
        page = ctx.pages[0] if ctx.pages else await ctx.new_page()
        try:
            await page.goto(DOUYIN_URL, wait_until="commit", timeout=60000)
        except Exception as e:  # noqa: BLE001 - 页面加载慢不影响扫码
            print(f"[!] 页面加载较慢，继续等待登录：{e}")
        print(f"[*] 请在弹出的浏览器里用抖音 App 扫码登录（最多等 {timeout // 60} 分钟）")
        event("waiting_scan")
        for _ in range(timeout):
            if cancel_requested():
                await ctx.close()
                raise Cancelled
            try:
                if _has_session(await ctx.cookies()):
                    print("[+] 登录成功")
                    event("login_ok")
                    await asyncio.sleep(2)  # 让浏览器把 cookie 写进 profile
                    await ctx.close()
                    return 0
            except Exception:  # noqa: BLE001 - 页面跳转时读 cookie 可能失败，下一秒再试
                pass
            await asyncio.sleep(1)
        await ctx.close()
    event("error", message="登录超时，请重新扫码")
    return 2


async def cookie_login(file: Path) -> int:
    """Cookie 导入（备用登录）：把 runner 写好的 cookie 写进采集用的浏览器 profile。

    file 是 runner.import_cookies 写在 data/collector/ 下的临时 JSON，读完马上删掉（等同于账号密码）。
    """
    from common import paths
    from playwright.async_api import async_playwright

    try:
        cookies = json.loads(file.read_text(encoding="utf-8"))
    finally:
        file.unlink(missing_ok=True)
    os.makedirs(paths.BROWSER_PROFILE, exist_ok=True)
    async with async_playwright() as pw:
        ctx = await pw.chromium.launch_persistent_context(paths.BROWSER_PROFILE, **_launch_kwargs(True))
        await ctx.clear_cookies()  # 这个 profile 只给采集用；清掉旧的失效登录，免得新旧混在一起
        await ctx.add_cookies(cookies)
        ok = _has_session(await ctx.cookies("https://www.douyin.com"))
        await asyncio.sleep(1)  # 让浏览器把 cookie 写进 profile
        await ctx.close()
    if not ok:
        event("error", message="Cookie 没能写进浏览器，请换一种格式再试，或者用扫码登录")
        return 2
    print(f"[+] 已导入 {len(cookies)} 个 Cookie")
    event("login_ok")
    return 0


async def status() -> int:
    from common import paths
    from playwright.async_api import async_playwright

    if not os.path.isdir(paths.BROWSER_PROFILE):
        event("status", logged_in=False)
        return 0
    async with async_playwright() as pw:
        ctx = await pw.chromium.launch_persistent_context(paths.BROWSER_PROFILE, **_launch_kwargs(True))
        logged_in = _has_session(await ctx.cookies("https://www.douyin.com"))
        await ctx.close()
    event("status", logged_in=logged_in)
    return 0


async def _with_scraper(fn, **kwargs) -> int:
    from extractor.web_scraper import WebChatScraper

    if cancel_requested():
        raise Cancelled
    scraper = WebChatScraper(**kwargs)
    try:
        await scraper.launch()
        guard_page(scraper)
        if not await scraper.wait_for_login():
            event("error", message="没有登录，请先运行登录（扫码）")
            return 2
        await fn(scraper)
        return 0
    finally:
        await scraper.close()


async def list_conversations(out: Path) -> int:
    async def run(scraper):
        convs = await scraper.list_conversations()
        items = [
            {"nickname": c.get("nickname") or c.get("name", ""), "time": c.get("time", ""), "preview": c.get("preview", "")}
            for c in convs
        ]
        out.write_text(json.dumps({"discovered_at": int(time.time()), "items": items}, ensure_ascii=False, indent=2),
                       encoding="utf-8")
        event("conversations", items=items)

    return await _with_scraper(run)


async def extract(names: list[str], incremental: bool) -> int:
    async def run(scraper):
        await scraper.extract_all()

    # 传列表而不是逗号拼接的字符串：群聊名常带逗号（「成员A, 成员B」）
    return await _with_scraper(run, name_filter=names, incremental=incremental)


async def voices(names: list[str]) -> int:
    """补全已采集语音里还没有转写文字的（用抖音自带的语音转文字，不重新拉聊天记录）。

    新采集的语音在采集时就会转写；这里处理的是当时失败、或者转写功能上线前采集的历史语音。
    """
    async def run(scraper):
        total = await scraper.backfill_voice_transcriptions(names or None)
        event("voices", **total)

    return await _with_scraper(run)


def _share_meta(cj: dict | None) -> dict | None:
    """从消息的 content_json 提取分享信息，兼容上游没处理的格式：

    - 常规分享：itemId / content_title / content_name
    - 新卡片（aweType 11054，视频、图文、动图）：item_id / description，作者名在 im_dynamic_patch 里
    - 直播分享：room_id / room_owner_name / room_description（上游会写成「[分享内容]」）
    """
    from backend.forwarded import as_object

    if not isinstance(cj, dict) or cj.get("related_share_video"):  # 回复里引用视频，不是分享
        return None
    cover = (as_object(cj.get("cover_url")).get("url_list") or [None])[0]
    item_id = cj.get("itemId") or cj.get("item_id") or as_object(cj.get("aweme_info")).get("item_id")
    if item_id:
        patch = as_object(as_object(cj.get("im_dynamic_patch")).get("raw_data"))
        desc = str(cj.get("content_title") or cj.get("description") or "")
        label = "[分享视频]"
        if desc.startswith("[") and "]" in desc[:8]:
            label, desc = desc[: desc.index("]") + 1], desc[desc.index("]") + 1:]
        title = desc.strip() or str(as_object(patch.get("top_bottom_top")).get("content") or "")
        author = str(cj.get("content_name") or as_object(patch.get("top_bottom_content_right")).get("content") or "")
        return {"type": "video", "label": label, "itemId": str(item_id), "title": title.strip(),
                "author": author.strip(), "coverUrl": cover}
    if cj.get("room_id"):
        return {"type": "live", "label": "[分享直播]", "roomId": str(cj["room_id"]),
                "title": str(cj.get("room_description") or ""), "author": str(cj.get("room_owner_name") or ""),
                "coverUrl": cover}
    return None


def _normalize_share(msg: dict, share: dict) -> None:
    """把分享消息改写成统一格式「标签 标题 | @作者 | 链接」，并附上结构化的 douyinShare 字段。"""
    parts = [p for p in (share["title"], f"@{share['author']}" if share["author"] else "") if p]
    if share["type"] == "video":
        path = "note" if share["label"] in ("[分享图文]", "[分享动图]") else "video"
        parts.append(f"https://www.douyin.com/{path}/{share['itemId']}")
    content = f"{share['label']} " + " | ".join(parts)
    old = str(msg.get("content") or "")
    if "\n" in old:  # 保留上游附带的评论行
        content += old[old.index("\n"):]
    msg["content"] = content.strip()
    msg["type"] = 24
    msg["douyinShare"] = {k: v for k, v in share.items() if k != "label"}


def private_pair(conv_id: str) -> tuple[str, str] | None:
    m = _PRIVATE_CONV_RE.match(str(conv_id))
    return (m.group(1), m.group(2)) if m else None


def resolve_owner(conn, saved_uid: str | None) -> str | None:
    """确定「我」的 uid；确定不了返回 None（调用方再退回上游的推断）。

    1. 采集时记下的当前登录账号（owner.json），且出现在每个私聊的双方里；
    2. 所有私聊双方的交集：采了多个私聊时只剩「我」；
    3. 只有一个私聊对象时交集是两个人：私聊的会话名就是对方昵称，昵称和会话名相同的是对方。

    上游的做法是「出现在最多会话里的发送者」，只采一个私聊时两人一样多，会随便挑一个，可能把对方当成「我」。
    """
    rows = conn.execute("SELECT conv_id, name FROM conversations").fetchall()
    pairs = [(pair, name) for conv_id, name in rows if (pair := private_pair(conv_id))]
    if saved_uid and all(saved_uid in pair for pair, _ in pairs):
        return saved_uid
    if not pairs:
        return None
    common = set.intersection(*(set(pair) for pair, _ in pairs))
    if len(common) == 2:
        nicknames = {r[0]: r[1] for r in conn.execute("SELECT uid, nickname FROM users")}
        conv_names = {name for _, name in pairs}
        common = {uid for uid in common if nicknames.get(uid) not in conv_names}
    return common.pop() if len(common) == 1 else None


def is_bot_message(cj: dict | None, sender: str, pair: tuple[str, str] | None) -> bool:
    """抖音 AI 宠物等非真人发言（会出现在私聊里，以第三个「人」的身份说话）。

    私聊里双方以外的发送者都不是真人参与者；群聊没有这个线索，只认 AI 宠物的标记（aweType 716、petai_style）。
    """
    if pair:
        return bool(sender) and sender not in pair
    if not isinstance(cj, dict):
        return False
    if cj.get("aweType") in (716, "716"):
        return True
    ext = cj.get("ai_business_ext")
    if isinstance(ext, str):
        try:
            ext = json.loads(ext)
        except ValueError:
            return False
    return isinstance(ext, dict) and "petai_style" in ext


def _cache_media(messages, root: Path, content_json) -> dict:
    """只从平台图片域下载公开的未加密资源。不转发登录态或把签名地址写进导出。"""
    from concurrent.futures import ThreadPoolExecutor
    from urllib.parse import urlsplit

    import httpx

    limit = 16 * 1024 * 1024
    hosts = ("douyinpic.com", "byteimg.com", "douyin.com", "pstatp.com", "bytedance.com",
             "douyincdn.com", "ibytedtos.com", "bytedance.net", "snssdk.com", "zjcdn.com")
    result = {}
    jobs = {}
    for m in messages:
        kind = {2: "sticker", 3: "image", 4: "video_cover", 5: "video_cover"}.get(m["msg_type"])
        if not kind:
            continue
        cj = content_json(m) or {}
        resource = cj.get("resource_url")
        asset = {"kind": kind, "source": "collector"}
        result[m["msg_id"]] = asset
        inline = cj.get("inline_pic")
        if isinstance(inline, str) and len(inline) <= limit * 4 // 3:
            asset["inlineBase64"] = "".join(inline.split())
        for key in ("width", "height"):
            if isinstance(cj.get(key), int):
                asset[key] = cj[key]
        local = m["media_local_path"]
        if local and not str(local).lower().endswith(".mp4"):
            path = Path(local)
            if not path.anchor and ".." not in path.parts and (root / path).is_file():
                asset["localPath"] = path.as_posix()
                continue
        url = m["media_url"]
        if not url or (isinstance(resource, dict) and resource.get("skey")):
            continue
        try:
            parsed = urlsplit(url)
            if parsed.scheme != "https" or parsed.username or parsed.port not in (None, 443):
                continue
            if not any((parsed.hostname or "").endswith("." + h) for h in hosts):
                continue
        except ValueError:
            continue
        rel = "archive/" + hashlib.sha256(url.encode()).hexdigest()
        if (root / rel).is_file():
            asset["localPath"] = rel
        else:
            jobs.setdefault((url, rel), []).append(asset)

    if jobs:
        import tempfile

        try:
            (root / "archive").mkdir(parents=True, exist_ok=True)
        except OSError:
            return result
        with httpx.Client(timeout=6, follow_redirects=False) as client:
            def download(job):
                if cancel_requested():
                    return
                url, rel = job
                tmp = None
                try:
                    with client.stream("GET", url) as response:
                        if response.status_code != 200:
                            return
                        data = bytearray()
                        for chunk in response.iter_bytes(65536):
                            if cancel_requested() or len(data) + len(chunk) > limit:
                                return
                            data.extend(chunk)
                    if not (data.startswith((b"\x89PNG\r\n\x1a\n", b"\xff\xd8\xff", b"GIF87a", b"GIF89a"))
                            or data.startswith(b"RIFF") and data[8:12] == b"WEBP"):
                        return
                    with tempfile.NamedTemporaryFile(dir=root / "archive", delete=False) as out:
                        tmp = Path(out.name)
                        out.write(data)
                    os.replace(tmp, root / rel)
                    for asset in jobs[job]:
                        asset["localPath"] = rel
                except (httpx.HTTPError, httpx.InvalidURL, OSError, ValueError):
                    pass
                finally:
                    if tmp:
                        tmp.unlink(missing_ok=True)

            with ThreadPoolExecutor(max_workers=6) as pool:
                list(pool.map(download, jobs))
    return result


def _resolve_avatar_local(raw_avatar: str | None, root: Path) -> str | None:
    """将本地头像路径或公开 HTTPS 头像链接解析为 media 目录下的相对路径。"""
    if not raw_avatar:
        return None
    raw = str(raw_avatar).strip()
    if not raw:
        return None
    if not raw.startswith("http"):
        p = Path(raw)
        if not p.anchor and ".." not in p.parts and (root / p).is_file():
            return p.as_posix()
        return None
    import tempfile
    from urllib.parse import urlsplit

    import httpx

    hosts = ("douyinpic.com", "byteimg.com", "douyin.com", "pstatp.com", "bytedance.com",
             "douyincdn.com", "ibytedtos.com", "bytedance.net", "snssdk.com", "zjcdn.com")
    try:
        parsed = urlsplit(raw)
        if parsed.scheme != "https" or parsed.username or parsed.port not in (None, 443):
            return None
        if not any((parsed.hostname or "").endswith("." + h) for h in hosts):
            return None
    except ValueError:
        return None
    rel = "avatars/url_" + hashlib.sha256(raw.encode()).hexdigest()[:32]
    target = root / rel
    if target.is_file():
        return rel
    tmp = None
    try:
        (root / "avatars").mkdir(parents=True, exist_ok=True)
        with httpx.Client(timeout=6, follow_redirects=False) as client:
            resp = client.get(raw)
            if resp.status_code != 200 or len(resp.content) > 4 * 1024 * 1024:
                return None
            data = resp.content
            if not (data.startswith((b"\x89PNG\r\n\x1a\n", b"\xff\xd8\xff", b"GIF87a", b"GIF89a"))
                    or (data.startswith(b"RIFF") and data[8:12] == b"WEBP")):
                return None
            with tempfile.NamedTemporaryFile(dir=root / "avatars", delete=False) as out:
                tmp = Path(out.name)
                out.write(data)
            os.replace(tmp, target)
            return rel
    except (httpx.HTTPError, httpx.InvalidURL, OSError, ValueError):
        return None
    finally:
        if tmp:
            tmp.unlink(missing_ok=True)


def export(out_dir: Path, names: set[str] | None) -> int:
    """上游 chat.db → 每个会话一个 ChatLab JSONL。

    和上游 export.py 的区别：正文保留文字标签，media 可含内联缩略图；私聊也在 meta 里写 convId（本项目扩展字段），
    文件名按会话固定，重复导出直接覆盖。
    """
    from common import paths
    from common.db import init_db
    from extractor.exporter import (
        _detect_owner,
        _get_content_json,
        _safe_filename_component,
        build_chatlab_header,
        build_chatlab_message,
        sender_display_name,
    )
    from extractor.models import get_db

    init_db()
    conn = get_db()
    user_cols = {r[1] for r in conn.execute("PRAGMA table_info(users)")}
    has_gender = "gender" in user_cols
    users_rows = conn.execute(
        "SELECT uid, nickname, avatar_url, gender FROM users"
        if has_gender
        else "SELECT uid, nickname, avatar_url, 0 AS gender FROM users"
    ).fetchall()
    users_map = {r["uid"]: r["nickname"] for r in users_rows if r["nickname"]}
    user_avatars = {r["uid"]: r["avatar_url"] for r in users_rows if r["avatar_url"]}
    user_genders = {r["uid"]: int(r["gender"] or 0) for r in users_rows if r["gender"]}
    try:
        saved_uid = json.loads(Path(paths.DATA_DIR, "owner.json").read_text(encoding="utf-8")).get("uid")
    except (OSError, ValueError, AttributeError):
        saved_uid = None
    owner_uid = resolve_owner(conn, str(saved_uid) if saved_uid else None)
    if owner_uid:
        owner_name = users_map.get(owner_uid) or "我"
    else:
        owner_uid, owner_name = _detect_owner(conn)
        print("[!] 没能确定哪个账号是「我」，按上游的方法推断；如果问答里「我」和对方说反了，请反馈")
    conv_cols = {r[1] for r in conn.execute("PRAGMA table_info(conversations)")}
    convs = conn.execute(
        "SELECT conv_id, name, conv_type, avatar_url FROM conversations ORDER BY last_message_time DESC"
        if "avatar_url" in conv_cols
        else "SELECT conv_id, name, conv_type, NULL AS avatar_url FROM conversations ORDER BY last_message_time DESC"
    ).fetchall()
    out_dir.mkdir(parents=True, exist_ok=True)
    exported_at = int(time.time())
    written = 0
    for row in convs:
        conv_id, name, conv_type = row["conv_id"], row["name"], row["conv_type"]
        if names and name not in names:
            continue
        msgs = conn.execute(
            """SELECT m.*, vt.text_result AS voice_transcription, vt.status AS voice_transcription_status,
                      vt.error AS voice_transcription_error
               FROM messages m LEFT JOIN voice_transcriptions vt ON vt.msg_id = m.msg_id
               WHERE m.conv_id = ? ORDER BY m.seq ASC""",
            (conv_id,),
        ).fetchall()
        if not msgs:
            continue
        header = build_chatlab_header(conv_id, name, conv_type, owner_uid, exported_at)
        header["meta"]["convId"] = conv_id
        pair = private_pair(conv_id)
        peer_uid = next((u for u in pair if u != owner_uid), None) if pair else None
        raw_avatar = row["avatar_url"] or (user_avatars.get(peer_uid) if peer_uid else None)
        if local_avatar := _resolve_avatar_local(raw_avatar, Path(paths.MEDIA_DIR)):
            header["meta"]["avatarLocalPath"] = local_avatar
        if peer_uid and user_genders.get(peer_uid) in (1, 2):
            header["meta"]["peerGender"] = "male" if user_genders[peer_uid] == 1 else "female"
        members: dict[str, str] = {}
        lines = []
        previous_shares: dict = {}
        common_kw = dict(users_map=users_map, owner_uid=owner_uid, owner_name=owner_name,
                         conv_type=conv_type, conv_name=name)
        bots = 0
        assets = _cache_media(msgs, Path(paths.MEDIA_DIR), _get_content_json)
        if cancel_requested():
            event("cancelled")
            return 0
        for m in msgs:
            uid = m["sender_uid"] or ""
            cj = _get_content_json(m)
            msg, _ = build_chatlab_message(m, conn, paths.MEDIA_DIR, previous_shares=previous_shares,
                                           embed_images=False, **common_kw)
            if is_bot_message(cj, uid, pair):
                # 标成系统消息（导入时丢弃）而不是直接删掉：之前导入过的旧数据要靠它在重新导入时清理
                msg["type"] = 80
                msg["douyinBot"] = True
                lines.append({"_type": "message", **msg})
                bots += 1
                continue
            if uid and uid not in members:
                members[uid] = sender_display_name(uid, m["sender_name"], **common_kw)
            if asset := assets.get(m["msg_id"]):
                if asset["kind"] == "sticker":
                    asset["label"] = msg.get("content", "")
                msg["media"] = asset
            share = _share_meta(cj)
            if share:
                _normalize_share(msg, share)
            lines.append({"_type": "message", **msg})
        if bots:
            print(f"[*] {name}：{bots} 条抖音 AI 宠物等非真人发言，不计入聊天记录")
        digest = hashlib.md5(str(conv_id).encode()).hexdigest()[:8]
        target = out_dir / f"{_safe_filename_component(name, max_bytes=180)}_{digest}.jsonl"
        tmp = target.with_suffix(".jsonl.tmp")
        with open(tmp, "w", encoding="utf-8") as f:
            for rec in [{"_type": "header", **header},
                        *({"_type": "member", "platformId": k, "accountName": v} for k, v in members.items()),
                        *lines]:
                f.write(json.dumps(rec, ensure_ascii=False) + "\n")
        os.replace(tmp, target)
        written += 1
        print(f"[+] 已导出 {name}：{len(lines)} 条 → {target.name}")
        event("exported", name=name, file=str(target), messages=len(lines))
    conn.close()
    if not written:
        event("error", message="没有可导出的会话，请先采集")
        return 2
    return 0


def main(argv: list[str] | None = None) -> int:
    # 先统一成 UTF-8 再输出任何东西：runner 按 UTF-8 读，中文 Windows 默认是 GBK
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace", line_buffering=True)
    if not os.environ.get("DOUYIN_COLLECTOR_DATA_DIR"):
        print("请通过 core.collector.runner 启动（需要设置 DOUYIN_COLLECTOR_DATA_DIR）", file=sys.stderr)
        return 64
    sys.path.insert(0, str(UPSTREAM_DIR))

    parser = argparse.ArgumentParser(prog="worker")
    sub = parser.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("login")
    p.add_argument("--timeout", type=int, default=300)
    sub.add_parser("status")
    p = sub.add_parser("cookie-login")
    p.add_argument("--file", type=Path, required=True)
    p = sub.add_parser("list")
    p.add_argument("--out", type=Path, required=True)
    # 会话昵称一个一个传（--name=昵称，可多次指定）：昵称里可能有逗号，也可能以「-」开头
    p = sub.add_parser("extract")
    p.add_argument("--name", dest="names", action="append", required=True, help="会话昵称")
    p.add_argument("--incremental", action="store_true")
    p = sub.add_parser("export")
    p.add_argument("--out-dir", type=Path, required=True)
    p.add_argument("--name", dest="names", action="append", default=[], help="会话昵称，不指定则导出全部")
    p = sub.add_parser("voices")
    p.add_argument("--name", dest="names", action="append", default=[], help="会话昵称，不指定则处理全部")
    args = parser.parse_args(argv)

    try:
        if args.cmd == "login":
            return asyncio.run(login(args.timeout))
        if args.cmd == "status":
            return asyncio.run(status())
        if args.cmd == "cookie-login":
            return asyncio.run(cookie_login(args.file))
        if args.cmd == "list":
            return asyncio.run(list_conversations(args.out))
        if args.cmd == "extract":
            return asyncio.run(extract(args.names, args.incremental))
        if args.cmd == "voices":
            return asyncio.run(voices(args.names))
        return export(args.out_dir, set(args.names) or None)
    except (Cancelled, KeyboardInterrupt):
        print("[!] 已取消。已经采完的会话保存在本机，下次采集或「重新建库」时会导入")
        event("cancelled")
        return 130
    except Exception as e:  # noqa: BLE001 - 子进程兜底：把错误变成调用方能看懂的事件
        import traceback

        from core.collector.errors import friendly

        traceback.print_exc()
        event("error", message=friendly(e))
        return 1


if __name__ == "__main__":
    sys.exit(main())
