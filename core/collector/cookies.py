"""Cookie 导入：扫码登录不了时的备用登录方式（PLAN Phase 5）。

用户从自己浏览器里复制抖音的 Cookie，这里解析成 Playwright 的 cookie 格式，由 worker 写进采集用的浏览器
profile。支持三种常见格式：

- 请求头里的 Cookie 字符串：`name1=value1; name2=value2`（开发者工具里复制，前面带不带 `Cookie:` 都行）
- 浏览器扩展导出的 JSON 数组（Cookie-Editor、EditThisCookie 等）
- Netscape cookies.txt（「Get cookies.txt」等扩展导出）

Cookie 等同于账号密码：只在本机处理，不打印值，经 data/ 下的临时文件交给 worker，worker 读完立即删除。
"""
from __future__ import annotations

import json
import time

DOMAIN = ".douyin.com"
DEFAULT_LIFETIME = 60 * 86400  # 不知道过期时间时按 60 天算；不设过期时间的话浏览器关掉就没了
_SAME_SITE = {"lax": "Lax", "strict": "Strict", "none": "None", "no_restriction": "None"}
# 登录相关的 cookie 在抖音那边是 httpOnly；其它的页面脚本可能要读，不能标 httpOnly
_HTTP_ONLY_PREFIXES = ("sessionid", "sid_", "ssid_", "uid_tt", "odin_tt")


class CookieError(ValueError):
    """用户粘贴的内容不能用；消息直接给用户看。"""


def _is_douyin(domain: str) -> bool:
    d = domain.lstrip(".").lower()
    return d == "douyin.com" or d.endswith(".douyin.com")


def _cookie(name: str, value: str, domain: str = DOMAIN, path: str = "/", expires: float | None = None,
            http_only: bool | None = None, secure: bool = True, same_site: str = "Lax") -> dict:
    now = time.time()
    if not expires or expires <= now:  # 会话 cookie 或已过期的时间：按默认有效期
        expires = now + DEFAULT_LIFETIME
    if http_only is None:
        http_only = name.startswith(_HTTP_ONLY_PREFIXES)
    if same_site == "None":
        secure = True  # 浏览器要求 SameSite=None 必须 Secure
    # domain 带点（.douyin.com）对所有子域名生效；不带点的保持原样（只对该主机生效）
    return {"name": name, "value": value, "domain": domain, "path": path or "/", "expires": int(expires), "httpOnly": bool(http_only), "secure": bool(secure),
            "sameSite": same_site}


def _from_header(text: str) -> list[dict]:
    if text.lower().startswith("cookie:"):
        text = text[len("cookie:"):]
    cookies = []
    for part in text.replace("\n", ";").split(";"):
        name, sep, value = part.strip().partition("=")
        if sep and name.strip():
            cookies.append(_cookie(name.strip(), value.strip()))
    return cookies


def _from_json(data) -> list[dict]:
    if isinstance(data, dict):  # 有的扩展导出 {"cookies": [...]}
        data = data.get("cookies", [])
    if not isinstance(data, list):
        raise CookieError("JSON 格式不认识：应该是浏览器扩展导出的 cookie 数组")
    cookies = []
    for c in data:
        if not isinstance(c, dict) or not c.get("name"):
            continue
        domain = str(c.get("domain") or DOMAIN)
        if not _is_douyin(domain):
            continue
        same_site = _SAME_SITE.get(str(c.get("sameSite") or "lax").lower(), "Lax")
        cookies.append(_cookie(
            str(c["name"]), str(c.get("value", "")), domain=domain, path=str(c.get("path") or "/"),
            expires=c.get("expirationDate") or c.get("expires"), http_only=c.get("httpOnly"),
            secure=bool(c.get("secure", True)), same_site=same_site,
        ))
    return cookies


def _from_netscape(text: str) -> list[dict]:
    cookies = []
    for line in text.splitlines():
        http_only = line.startswith("#HttpOnly_")
        if http_only:
            line = line[len("#HttpOnly_"):]
        elif line.startswith("#") or not line.strip():
            continue
        fields = line.split("\t")
        if len(fields) < 7 or not _is_douyin(fields[0]):
            continue
        domain, _flag, path, secure, expires, name, value = fields[:7]
        try:
            exp = float(expires)
        except ValueError:
            exp = None
        cookies.append(_cookie(name, value.rstrip("\r"), domain=domain, path=path, expires=exp,
                               http_only=http_only or None, secure=secure.upper() == "TRUE"))
    return cookies


def parse(text: str) -> list[dict]:
    """把用户粘贴的内容解析成 Playwright 的 cookie 列表；不能用时抛 CookieError（中文说明）。"""
    text = (text or "").strip().lstrip("﻿")
    if not text:
        raise CookieError("没有内容：请把复制的 Cookie 粘贴进来")
    if text[0] in "[{":
        try:
            cookies = _from_json(json.loads(text))
        except json.JSONDecodeError:
            raise CookieError("看起来是 JSON，但格式不完整：请重新导出后整段复制") from None
    elif "\t" in text:
        cookies = _from_netscape(text)
    else:
        cookies = _from_header(text)
    if not cookies:
        raise CookieError("没有找到抖音（douyin.com）的 Cookie：请确认是在抖音网页上复制的")
    if not any(c["name"] in ("sessionid", "sessionid_ss") and c["value"] for c in cookies):
        raise CookieError("里面没有登录信息（sessionid）：请确认浏览器里已经登录抖音，并且复制的是完整的 Cookie")
    return cookies
