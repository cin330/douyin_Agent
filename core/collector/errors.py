"""把采集器的技术报错翻译成新手看得懂的中文提示（PLAN 6.1）。

采集器（上游代码 + Playwright）的输出是给开发者看的：英文异常、诊断信息、调试截图路径。
runner 逐行检查输出，命中下面的规则就额外发一个 hint 事件；命令行打印成「💡 」开头的一行，
界面从任务日志里把这些行挑出来醒目地显示。

fatal=True 只用于「采集器正常退出、但其实什么也没采到」的最终结果（登录超时、没有会话、没匹配上），
调用方据此停下，不再继续导出和建库。异常会让采集子进程以非 0 退出，本来就会停，不需要标 fatal；
诊断信息可能出现在「第一次没加载出来、重试后成功」的过程中，也不能标 fatal。
"""
from __future__ import annotations

import re
from dataclasses import dataclass

HINT_PREFIX = "💡 "

LOGIN_INVALID = "抖音登录已失效：请到「导出与同步」重新扫码登录，然后再采集"
PAGE_CHANGED = "私信页的会话列表没有加载出来：可能是网络慢，也可能是抖音页面改版了。请稍后再试，一直这样的话请更新程序"


@dataclass(frozen=True)
class Hint:
    message: str
    fatal: bool = False


# 顺序有意义：越具体的越靠前，一行只取第一条命中的规则
_RULES: list[tuple[re.Pattern[str], Hint]] = [
    # —— 浏览器、网络（通常以异常的形式出现）——
    (re.compile(r"ProcessSingleton|user data directory is already in use|profile is already in use|exitCode=21",
                re.I),
     Hint("采集用的浏览器还开着（或者上次没有正常关闭）：请关掉之前弹出的浏览器窗口，再试一次")),
    (re.compile(r"distribution '?[\w-]+'? is not found|Executable doesn't exist", re.I),
     Hint("没找到可用的浏览器：请安装或更新 Microsoft Edge（Windows 自带），然后再试")),
    (re.compile(r"Target page, context or browser has been closed|Browser has been closed|browser has disconnected",
                re.I),
     Hint("浏览器窗口被关掉了，采集已中断。重新开始即可，已经采完的会话不会丢")),
    (re.compile(r"net::ERR_(INTERNET_DISCONNECTED|NAME_NOT_RESOLVED|CONNECTION_\w+|PROXY_\w+|TIMED_OUT|"
                r"NETWORK_CHANGED|ADDRESS_UNREACHABLE)"),
     Hint("连不上抖音：请检查网络（如果开了代理或加速器，先关掉试试），然后再试")),
    (re.compile(r"Timeout \d+ms exceeded"),
     Hint("抖音页面加载超时：网络可能比较慢，请稍后再试")),
    # —— 登录、风控 ——
    (re.compile(r"\[-\] 登录超时"), Hint(LOGIN_INVALID, fatal=True)),
    (re.compile(r"页面有二维码|页面有登录按钮"), Hint(LOGIN_INVALID)),
    (re.compile(r"页面有验证码|触发了风控"),
     Hint("抖音要求人工验证（滑块或验证码），可能是短时间内采集太多：请过一段时间再采，或在弹出的浏览器里手动完成验证")),
    # 不标 fatal：已经采完的会话照常导出、导入
    (re.compile(r"抖音接口拒绝了请求"),
     Hint("抖音暂时拒绝了采集请求（可能是频率限制），后面的会话没有采；已经采完的照常导入。请过半小时左右再采剩下的")),
    # —— 页面结构 ——
    (re.compile(r"\[-\] 未找到会话$"), Hint(PAGE_CHANGED, fatal=True)),
    (re.compile(r"等待会话列表超时（已重试 3 次）|IM SDK 完全未加载|可能是抖音改了类名"), Hint(PAGE_CHANGED)),
    # —— 单个会话 ——
    (re.compile(r"没有匹配的会话"),
     Hint("在会话列表里没找到你选的会话：对方可能改了昵称。请先点「刷新会话列表」，再重新选择", fatal=True)),
    (re.compile(r"无法找到会话「"),
     Hint("有会话在私信页里没找到（可能改了昵称），已跳过：刷新会话列表后可以单独再采一次")),
    (re.compile(r"未能获取 short_id"),
     Hint("有会话没能拉取到消息，已跳过（之前采集的记录不受影响）：稍后可以单独再采一次")),
]


def match(line: str) -> Hint | None:
    """检查采集器输出的一行；命中规则时返回对应的提示。"""
    for pattern, hint in _RULES:
        if pattern.search(line):
            return hint
    return None


def friendly(exc: BaseException) -> str:
    """把异常变成一句中文提示；不认识的异常保留原文，方便反馈问题。"""
    text = f"{type(exc).__name__}: {exc}"
    hint = match(text)
    return hint.message if hint else f"采集出错：{text}"
