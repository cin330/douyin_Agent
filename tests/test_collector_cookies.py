"""Cookie 导入（备用登录）：解析三种常见格式；Cookie 不走命令行参数、临时文件用完即删。"""
import json
import time

import pytest

from core.collector.cookies import CookieError, parse

# 虚构的值，不是真实 Cookie
HEADER = "Cookie: ttwid=1%7Cabc; sessionid=fake-session-0001; passport_csrf_token=xyz; s_v_web_id=verify_k=v"


def _by_name(items):
    return {c["name"]: c for c in items}


def test_header_string():
    got = _by_name(parse(HEADER))
    assert set(got) == {"ttwid", "sessionid", "passport_csrf_token", "s_v_web_id"}
    assert got["s_v_web_id"]["value"] == "verify_k=v"  # 值里的 = 不能被切掉
    s = got["sessionid"]
    assert s["domain"] == ".douyin.com" and s["path"] == "/" and s["httpOnly"] and s["secure"]
    assert not got["passport_csrf_token"]["httpOnly"]  # 页面脚本要读的不能标 httpOnly
    assert s["expires"] > time.time() + 30 * 86400  # 不知道过期时间：给一个较长的有效期，不能是会话 cookie


def test_extension_json():
    data = [
        {"name": "sessionid", "value": "fake-session-0001", "domain": ".douyin.com", "path": "/",
         "expirationDate": time.time() + 86400, "httpOnly": True, "secure": True, "sameSite": "no_restriction"},
        {"name": "msToken", "value": "t", "domain": "www.douyin.com", "httpOnly": False, "secure": False},
        {"name": "other", "value": "x", "domain": ".example.com"},  # 别的网站的 cookie 不要
    ]
    got = _by_name(parse(json.dumps(data)))
    assert set(got) == {"sessionid", "msToken"}
    assert got["sessionid"]["sameSite"] == "None" and got["sessionid"]["secure"]
    assert got["sessionid"]["expires"] < time.time() + 2 * 86400  # 保留原来的过期时间
    assert got["msToken"]["domain"] == "www.douyin.com" and not got["msToken"]["httpOnly"]
    assert set(_by_name(parse(json.dumps({"cookies": data})))) == {"sessionid", "msToken"}


def test_netscape_cookies_txt():
    exp = int(time.time()) + 86400
    text = (
        "# Netscape HTTP Cookie File\n"
        f"#HttpOnly_.douyin.com\tTRUE\t/\tTRUE\t{exp}\tsessionid\tfake-session-0001\n"
        f".douyin.com\tTRUE\t/\tFALSE\t0\tttwid\tabc\n"
        f".example.com\tTRUE\t/\tFALSE\t{exp}\tother\tx\n"
    )
    got = _by_name(parse(text))
    assert set(got) == {"sessionid", "ttwid"}
    assert got["sessionid"]["httpOnly"] and got["sessionid"]["expires"] == exp
    assert got["ttwid"]["expires"] > time.time() + 30 * 86400  # 0 表示会话 cookie


@pytest.mark.parametrize("text, message", [
    ("", "没有内容"),
    ("ttwid=abc; msToken=t", "sessionid"),
    ("sessionid=; ttwid=abc", "sessionid"),
    ('[{"name": "sessionid", "value": "x", "domain": ".example.com"}]', "douyin.com"),
    ('[{"name": "sessionid"', "格式不完整"),
    ("随便写的一段话", "douyin.com"),
])
def test_rejects_unusable(text, message):
    with pytest.raises(CookieError, match=message):
        parse(text)


def test_import_passes_cookie_by_temp_file(paths, monkeypatch):
    from core.collector import runner

    seen = {}

    def fake_run_worker(args, on_line=None, on_event=None, paths=None):
        seen["args"] = args
        tmp = args[args.index("--file") + 1]
        seen["content"] = json.loads(open(tmp, encoding="utf-8").read())
        return 0

    monkeypatch.setattr(runner, "run_worker", fake_run_worker)
    assert runner.import_cookies(HEADER, paths) == 0
    assert "fake-session-0001" not in " ".join(seen["args"])  # 不出现在命令行（任务日志、进程列表）里
    assert _by_name(seen["content"])["sessionid"]["value"] == "fake-session-0001"
    assert not list(paths.collector.glob(".cookie_import_*"))  # 临时文件已删

    seen.clear()
    with pytest.raises(CookieError):
        runner.import_cookies("ttwid=abc", paths)
    assert seen == {}  # 内容不对就不启动浏览器
