"""下载并同步抖音官方真实小表情静态资源到前端离线目录。

来源：
  1. 抖音官方 Web 接口 `https://www.douyin.com/aweme/v1/web/emoji/list`
  2. hnlyzxf/douyin-emoji 归档包（抖音客户端 small_emoji_res/info.json + static/*.png）
  3. 抖音 IM 互动复合表情别名（如 [续火花]、[早上好-太阳]、[晚上好-早点睡]、[晚上好-星星]）

输出：
  - frontend/public/douyin-emojis/<uri>
  - frontend/src/data/douyinEmojis.ts
"""
from __future__ import annotations

import io
import json
import urllib.request
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT_DIR = ROOT / "frontend" / "public" / "douyin-emojis"
MANIFEST_TS = ROOT / "frontend" / "src" / "utils" / "douyinEmojiMap.ts"
ZIP_URL = "https://codeload.github.com/hnlyzxf/douyin-emoji/zip/refs/heads/main"
DOUYIN_API_URL = "https://www.douyin.com/aweme/v1/web/emoji/list"
HEADERS = {
    "User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131.0.0.0 Safari/537.36",
    "Referer": "https://www.douyin.com/",
}

# 抖音 IM 复合/互动表情别名映射（映射到官方真实图标文件）
EXTRA_ALIASES: dict[str, str] = {
    "[续火花]": "xuhuohuaba.png",
    "[火花]": "xuhuohuaba.png",
    "[早上好-太阳]": "taiyang.png",
    "[早上好]": "taiyang.png",
    "[早安]": "taiyang.png",
    "[晚上好-早点睡]": "hanshui.png",
    "[早点睡]": "hanshui.png",
    "[晚安]": "yueliang.png",
    "[晚上好]": "yueliang.png",
    "[晚上好-星星]": "yueliang.png",
    "[晚上好-月亮]": "yueliang.png",
    "[星星]": "xingxingyan.png",
}


def fetch_bytes(url: str) -> bytes:
    req = urllib.request.Request(url, headers=HEADERS)
    with urllib.request.urlopen(req, timeout=30) as resp:
        return resp.read()


def is_valid_image(data: bytes) -> bool:
    return (
        data.startswith(b"\x89PNG\r\n\x1a\n")
        or data.startswith(b"\xff\xd8\xff")
        or (data.startswith(b"RIFF") and data[8:12] == b"WEBP")
    )


def main() -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    code_to_file: dict[str, str] = {}

    # 1. 拉取归档 ZIP（一次请求拿齐全部客户端官方表情）
    print("正在拉取抖音官方表情离线归档包…")
    raw_zip = fetch_bytes(ZIP_URL)
    with zipfile.ZipFile(io.BytesIO(raw_zip)) as zf:
        info_member = next(n for n in zf.namelist() if n.endswith("/info.json"))
        info = json.loads(zf.read(info_member).decode("utf-8"))
        prefix = info_member[: -len("info.json")] + "static/"
        for member in zf.namelist():
            if not member.startswith(prefix) or not member.endswith(".png"):
                continue
            fname = member[len(prefix) :]
            if "/" in fname or "\\" in fname or not fname:
                continue
            blob = zf.read(member)
            if is_valid_image(blob):
                (OUT_DIR / fname).write_bytes(blob)
        for item in info.get("stickers", []):
            name = str(item.get("display_name") or "").strip()
            uri = str(item.get("uri") or "").strip()
            if name and uri and "/" not in uri and "\\" not in uri and (OUT_DIR / uri).is_file():
                code_to_file.setdefault(name, uri)

    # 2. 补充拉取抖音官方 Web API 中的任何新增表情
    try:
        api_data = json.loads(fetch_bytes(DOUYIN_API_URL).decode("utf-8"))
        for item in api_data.get("emoji_list") or []:
            name = str(item.get("display_name") or "").strip()
            uri = str(item.get("origin_uri") or "").strip()
            if not name or not uri or "/" in uri or "\\" in uri:
                continue
            dest = OUT_DIR / uri
            if not dest.is_file():
                urls = (item.get("emoji_url") or {}).get("url_list") or []
                for u in urls:
                    try:
                        blob = fetch_bytes(u)
                        if is_valid_image(blob):
                            dest.write_bytes(blob)
                            break
                    except Exception:  # noqa: BLE001
                        continue
            if dest.is_file():
                code_to_file.setdefault(name, uri)
    except Exception as e:  # noqa: BLE001
        print(f"官方 Web API 补充拉取跳过：{e}")

    available = {p.name for p in OUT_DIR.glob("*") if p.is_file()}
    filtered_map = {k: v for k, v in code_to_file.items() if v in available}
    filtered_aliases = {
        k: v for k, v in EXTRA_ALIASES.items() if v in available and k not in filtered_map
    }

    MANIFEST_TS.parent.mkdir(parents=True, exist_ok=True)
    lines = [
        "// 由 scripts/fetch_douyin_emojis.py 自动生成，请勿手工修改。",
        f"// 官方真实抖音表情映射：{len(filtered_map)} 个主码 + {len(filtered_aliases)} 个互动别名（{len(available)} 张离线 PNG）",
        "",
        "export const DOUYIN_EMOJI_MAP: Record<string, string> = "
        + json.dumps(filtered_map, ensure_ascii=False, indent=2, sort_keys=True)
        + ";",
        "",
        "export const DOUYIN_EMOJI_ALIASES: Record<string, string> = "
        + json.dumps(filtered_aliases, ensure_ascii=False, indent=2, sort_keys=True)
        + ";",
        "",
    ]
    MANIFEST_TS.write_text("\n".join(lines), encoding="utf-8")

    total_mb = sum(p.stat().st_size for p in OUT_DIR.glob("*") if p.is_file()) / (1024 * 1024)
    print(
        f"完成！已落盘 {len(available)} 张官方抖音表情图片（{total_mb:.2f} MB），"
        f"映射 {len(filtered_map)} 个官方编码 + {len(filtered_aliases)} 个互动别名。"
    )


if __name__ == "__main__":
    main()
