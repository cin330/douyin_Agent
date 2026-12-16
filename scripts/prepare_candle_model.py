"""准备 Candle 所需的本地向量模型文件（BAAI/bge-small-zh-v1.5）。

下载 config.json、tokenizer.json、model.safetensors 到指定目录（默认 data/models/candle/BAAI--bge-small-zh-v1.5/），
采用临时文件原子替换，并可选生成 bundled.json 供离线安装包使用。

用法：
  uv run python scripts/prepare_candle_model.py
  uv run python scripts/prepare_candle_model.py --out dist/models/candle --write-bundled-marker
"""
from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path

import httpx

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_MODEL = "BAAI/bge-small-zh-v1.5"
CANDLE_FILES = ("config.json", "tokenizer.json", "model.safetensors")


def default_model_dir(model: str) -> Path:
    data_dir = Path(os.environ.get("DOUYIN_AGENT_DATA_DIR") or (ROOT / "data"))
    return data_dir / "models" / "candle" / model.replace("/", "--")


def prepare_model(
    out_dir: Path,
    *,
    model: str = DEFAULT_MODEL,
    endpoint: str | None = None,
    write_bundled_marker: bool = False,
) -> dict:
    out_dir.mkdir(parents=True, exist_ok=True)
    endpoints = []
    if endpoint:
        endpoints.append(endpoint.rstrip("/"))
    env_ep = (os.environ.get("HF_ENDPOINT") or "").strip().rstrip("/")
    if env_ep and env_ep not in endpoints:
        endpoints.append(env_ep)
    for fallback in ("https://hf-mirror.com", "https://huggingface.co"):
        if fallback not in endpoints:
            endpoints.append(fallback)

    downloaded: list[str] = []
    skipped: list[str] = []

    with httpx.Client(follow_redirects=True, timeout=httpx.Timeout(300.0, connect=20.0)) as client:
        for fname in CANDLE_FILES:
            target = out_dir / fname
            if target.exists() and target.stat().st_size > 0:
                skipped.append(fname)
                continue
            last_err: Exception | None = None
            for base in endpoints:
                url = f"{base}/{model}/resolve/main/{fname}"
                try:
                    tmp = out_dir / f"{fname}.tmp"
                    with client.stream("GET", url) as resp:
                        resp.raise_for_status()
                        with open(tmp, "wb") as f:
                            for chunk in resp.iter_bytes(chunk_size=1024 * 256):
                                f.write(chunk)
                    os.replace(tmp, target)
                    downloaded.append(fname)
                    last_err = None
                    break
                except Exception as exc:  # noqa: BLE001
                    last_err = exc
                    tmp = out_dir / f"{fname}.tmp"
                    tmp.unlink(missing_ok=True)
            if last_err is not None:
                raise RuntimeError(f"下载 {model}/{fname} 失败（已尝试 {endpoints}）：{last_err}") from last_err

    if write_bundled_marker:
        marker_dir = out_dir.parent if out_dir.name == "candle" else out_dir
        marker = marker_dir / "bundled.json"
        marker.write_text(json.dumps({"model": model, "engine": "candle"}, ensure_ascii=False, indent=2), encoding="utf-8")

    file_sizes = {f: (out_dir / f).stat().st_size for f in CANDLE_FILES}
    total_bytes = sum(file_sizes.values())
    return {
        "model": model,
        "out_dir": str(out_dir),
        "downloaded": downloaded,
        "skipped": skipped,
        "files_mb": {k: round(v / (1024 * 1024), 2) for k, v in file_sizes.items()},
        "total_mb": round(total_bytes / (1024 * 1024), 2),
    }


def main() -> int:
    for _stream in (sys.stdout, sys.stderr):
        if hasattr(_stream, "reconfigure"):
            _stream.reconfigure(errors="replace")

    parser = argparse.ArgumentParser(description="下载并校验 Candle 本地向量模型文件")
    parser.add_argument("--model", default=DEFAULT_MODEL, help="HuggingFace 模型仓库名")
    parser.add_argument("--out", type=Path, default=None, help="目标目录")
    parser.add_argument("--endpoint", default=None, help="优先使用的 HuggingFace 镜像站地址")
    parser.add_argument("--write-bundled-marker", action="store_true", help="写入 bundled.json 供安装包识别")
    args = parser.parse_args()

    out_dir = args.out or default_model_dir(args.model)
    info = prepare_model(
        out_dir,
        model=args.model,
        endpoint=args.endpoint,
        write_bundled_marker=args.write_bundled_marker,
    )
    print(json.dumps(info, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
