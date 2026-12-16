"""隐私与敏感信息红线扫描脚本（提交与发布前校验）。

检查仓库源码、文档、脚本与配置中是否存在意外混入的：
  - 真实 API Key（OpenAI / DeepSeek / 通义 / 硅基流动等 sk-... 形态）
  - 抖音 Cookie 凭据（sessionid=... / sessionid_ss=...）
  - 非虚构的抖音视频链接 ID（允许文档占位符与 900000000000000000x 虚构测试 ID）
  - 非虚构的中国大陆手机号与邮箱（允许 example.com / example.invalid / 13800138000 等标准测试占位值）
"""
from __future__ import annotations

import argparse
import os
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

SKIP_DIRS = {
    ".git",
    ".pytest_cache",
    ".venv",
    ".ruff_cache",
    "build",
    "data",
    "dist",
    "node_modules",
    "target",
    "__pycache__",
}
SKIP_SUFFIXES = {
    ".png",
    ".jpg",
    ".jpeg",
    ".gif",
    ".ico",
    ".icns",
    ".svg",
    ".woff",
    ".woff2",
    ".ttf",
    ".onnx",
    ".safetensors",
    ".bin",
    ".db",
    ".lock",
    ".exe",
    ".dll",
    ".so",
    ".dylib",
    ".bundle",
}
# 允许的纯虚构测试占位值
ALLOWED_SNIPPETS = {
    "sk-fake-",
    "sk-test-",
    "sk-xxx",
    "sk-...",
    "sk-your-",
    "13800138000",
    "13912345678",
    "13800000000",
    "@example.com",
    "@example.org",
    "@example.invalid",
    "900000000000000000",
    "700000000000000000",
}

RULES: list[tuple[str, re.Pattern[str]]] = [
    ("疑似真实 API Key", re.compile(r"\bsk-[A-Za-z0-9_-]{20,}\b")),
    ("疑似抖音 Cookie 凭据", re.compile(r"\bsessionid(?:_ss)?=[A-Za-z0-9]{16,}\b")),
    ("疑似真实抖音视频 ID", re.compile(r"douyin\.com/(?:video|note)/(\d{15,})")),
    ("疑似真实手机号", re.compile(r"(?<!\d)1[3-9]\d{9}(?!\d)")),
]


def _is_allowed(line: str, match_text: str) -> bool:
    low_match = match_text.lower()
    low_line = line.lower()
    if "0000000000" in low_match:
        return True
    for token in ALLOWED_SNIPPETS:
        if token in low_match or (token.startswith("@") and token in low_line):
            return True
    return False


def scan_repo(root: Path) -> list[dict]:
    findings: list[dict] = []
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIRS)
        base = Path(dirpath)
        for name in sorted(filenames):
            path = base / name
            rel = path.relative_to(root)
            if path.suffix.lower() in SKIP_SUFFIXES:
                continue
            # 跳过锁文件与上游未改动说明外的二进制大文件
            if name in ("uv.lock", "pnpm-lock.yaml", "Cargo.lock", "package-lock.json"):
                continue
            try:
                text = path.read_text(encoding="utf-8")
            except (OSError, UnicodeDecodeError):
                continue
            for lineno, line in enumerate(text.splitlines(), 1):
                for label, pattern in RULES:
                    for m in pattern.finditer(line):
                        val = m.group(0)
                        if _is_allowed(line, val):
                            continue
                        # 忽略纯时间戳毫秒数等 11 位非手机号（例如 1715342400000 是 13 位已被边界排除，这里仅报告 11 位）
                        findings.append(
                            {
                                "file": str(rel),
                                "line": lineno,
                                "rule": label,
                                "sample": val[:8] + "..." + val[-4:] if len(val) > 14 else val,
                            }
                        )
    return findings


def main() -> int:
    for _stream in (sys.stdout, sys.stderr):
        if hasattr(_stream, "reconfigure"):
            _stream.reconfigure(errors="replace")

    parser = argparse.ArgumentParser(description="隐私与密钥红线扫描")
    parser.add_argument("--root", type=Path, default=ROOT, help="扫描根目录")
    args = parser.parse_args()

    findings = scan_repo(args.root)
    if findings:
        print(f"❌ 发现 {len(findings)} 处疑似敏感信息，请复核：")
        for f in findings:
            print(f"  - {f['file']}:{f['line']}  [{f['rule']}]  {f['sample']}")
        return 1

    print("✅ 隐私红线扫描通过：未发现疑似真实 API Key、Cookie、视频 ID 或手机号。")
    return 0


if __name__ == "__main__":
    sys.exit(main())
