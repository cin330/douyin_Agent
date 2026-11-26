"""浏览器通道选择：Windows 优先用系统自带的 Edge，免去下载 Chromium。"""
from __future__ import annotations

import sys

BUNDLED = "chromium"


def candidate_channels(preference: str = "auto") -> list[str]:
    if preference and preference != "auto":
        return [preference]
    if sys.platform == "win32":
        return ["msedge", "chrome", BUNDLED]
    return ["chrome", "msedge", BUNDLED]


def channel_kwarg(channel: str) -> str | None:
    """Playwright 的 channel 参数：自带 Chromium 不传 channel。"""
    return None if channel == BUNDLED else channel


def resolve_channel(preference: str = "auto") -> str:
    """依次试启动候选浏览器，返回第一个能用的通道名。"""
    from playwright.sync_api import sync_playwright

    errors = []
    with sync_playwright() as pw:
        for ch in candidate_channels(preference):
            try:
                browser = pw.chromium.launch(channel=channel_kwarg(ch), headless=True)
                browser.close()
                return ch
            except Exception as e:  # noqa: BLE001 - 逐个尝试，失败原因汇总后再报
                errors.append(f"  {ch}: {str(e).strip().splitlines()[0]}")
    raise RuntimeError(
        "未找到可用的浏览器。Windows 请确认已安装 Microsoft Edge；"
        "其它系统可安装 Chrome，或运行 `uv run playwright install chromium`。\n" + "\n".join(errors)
    )
