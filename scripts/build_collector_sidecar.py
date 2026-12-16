"""构建精简版 Python 采集 Sidecar 目录（仅打包采集子进程，剥离主程序非采集依赖）。

支持三种模式：
  1. --dry-run    仅拷贝采集代码（core/collector/）与依赖清单并统计体积，不安装 Python；
  2. 默认模式     使用 `uv venv` 创建本地虚拟环境（适合本机联调）；
  3. --portable   使用 uv 管理的独立 `python-build-standalone 3.12` 复制到 `<out>/python/`
                  并安装精简依赖，产出的目录可整体搬家到任意干净 Windows 电脑（供 Tauri NSIS 打包）。

用法：
  uv run python scripts/build_collector_sidecar.py --out dist/collector-sidecar --dry-run
  uv run python scripts/build_collector_sidecar.py --out src-tauri/resources/collector-sidecar --portable
"""
from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REQ_FILE = ROOT / "installer" / "collector-sidecar-requirements.txt"
PYTHON_VERSION = "3.12"
DEFAULT_INDEX = "https://pypi.tuna.tsinghua.edu.cn/simple"

IGNORE_PATTERNS = shutil.ignore_patterns("__pycache__", "*.pyc", "*.pyo", ".DS_Store")
# 精简采集子进程无需标准库测试、IDLE、Tkinter/Tcl GUI
PORTABLE_EXCLUDE = {
    "test",
    "idlelib",
    "turtledemo",
    "tkinter",
    "tcl",
    "tk",
    "__pycache__",
    "EXTERNALLY-MANAGED",
}


def _rmtree(path: Path) -> None:
    def onerror(func, p, _exc):
        os.chmod(p, 0o700)
        func(p)

    if path.exists():
        shutil.rmtree(path, onexc=onerror)


def dir_size_bytes(path: Path) -> int:
    if not path.exists():
        return 0
    return sum(p.stat().st_size for p in path.rglob("*") if p.is_file())


def stage_collector_code(out_dir: Path) -> Path:
    """只拷贝采集子进程所需的最小代码树（core/__init__.py + core/collector/），不带其余主程序模块。"""
    app_dir = out_dir / "app"
    core_dst = app_dir / "core"
    _rmtree(app_dir)
    core_dst.mkdir(parents=True, exist_ok=True)

    src_init = ROOT / "core" / "__init__.py"
    if src_init.exists():
        shutil.copy2(src_init, core_dst / "__init__.py")
    else:
        (core_dst / "__init__.py").write_text("", encoding="utf-8")

    shutil.copytree(ROOT / "core" / "collector", core_dst / "collector", ignore=IGNORE_PATTERNS)
    shutil.copy2(REQ_FILE, out_dir / "requirements.txt")
    return app_dir


def _isolated_prefix(py_bin: Path) -> Path:
    out = subprocess.run(
        [str(py_bin), "-I", "-X", "utf8", "-c", "import sys; print(sys.prefix)"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    ).stdout
    return Path(out.strip()).resolve()


def _prepare_portable_python(out_dir: Path) -> Path:
    """复制 uv 管理的独立 Python 3.12 到 `<out_dir>/python/`，保证打包后不依赖宿主绝对路径。"""
    subprocess.run(["uv", "python", "install", PYTHON_VERSION], check=True)
    env = {k: v for k, v in os.environ.items() if k != "VIRTUAL_ENV"}
    found = subprocess.run(
        ["uv", "python", "find", PYTHON_VERSION, "--managed-python", "--no-project", "--system"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        env=env,
        check=True,
    ).stdout.strip()
    base = subprocess.run(
        [found, "-I", "-X", "utf8", "-c", "import sys; print(sys.base_prefix)"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    ).stdout.strip()
    src = Path(base).resolve()
    if (src / "pyvenv.cfg").exists():
        raise RuntimeError(f"找到的不是独立可搬家 Python（包含 pyvenv.cfg）：{src}")

    dst = out_dir / "python"
    _rmtree(dst)

    def ignore(directory: str, names: list[str]) -> set[str]:
        skip = {n for n in names if n in PORTABLE_EXCLUDE}
        if Path(directory).name == "site-packages":
            skip |= set(names)
        return skip

    shutil.copytree(src, dst, ignore=ignore, symlinks=(sys.platform != "win32"))
    py_bin = dst / ("python.exe" if sys.platform == "win32" else "bin/python3")
    if not py_bin.exists():
        py_bin = dst / ("python.exe" if sys.platform == "win32" else "python")
    if _isolated_prefix(py_bin) != dst.resolve():
        raise RuntimeError(f"独立 Python prefix 校验失败：{_isolated_prefix(py_bin)} != {dst.resolve()}")

    index = os.environ.get("UV_DEFAULT_INDEX") or DEFAULT_INDEX
    subprocess.run(
        [
            "uv",
            "pip",
            "install",
            "--python",
            str(py_bin),
            "--link-mode",
            "copy",
            "--default-index",
            index,
            "-r",
            str(REQ_FILE),
        ],
        check=True,
    )
    return py_bin


def build_sidecar(out_dir: Path, *, dry_run: bool = False, portable: bool = False) -> dict:
    out_dir.mkdir(parents=True, exist_ok=True)
    app_dir = stage_collector_code(out_dir)
    code_bytes = dir_size_bytes(app_dir)

    runtime_dir: Path | None = None
    runtime_bytes = 0
    smoke_ok = False

    if not dry_run:
        if portable:
            _rmtree(out_dir / ".venv")
            py_bin = _prepare_portable_python(out_dir)
            runtime_dir = out_dir / "python"
        else:
            _rmtree(out_dir / "python")
            venv_dir = out_dir / ".venv"
            _rmtree(venv_dir)
            subprocess.run(["uv", "venv", str(venv_dir)], check=True)
            py_bin = venv_dir / ("Scripts/python.exe" if sys.platform == "win32" else "bin/python")
            index = os.environ.get("UV_DEFAULT_INDEX") or DEFAULT_INDEX
            subprocess.run(
                [
                    "uv",
                    "pip",
                    "install",
                    "--python",
                    str(py_bin),
                    "--default-index",
                    index,
                    "-r",
                    str(REQ_FILE),
                ],
                check=True,
            )
            runtime_dir = venv_dir

        # 与 Rust 侧 collector.rs 保持一致：使用 -E -s（不启用 -I/-P，确保 cwd=app_dir 在 sys.path 中）
        # 同时清理宿主 PYTHON* 环境变量，避免被系统 Python 配置污染。
        smoke_cmd = (
            [str(py_bin), "-E", "-s", "-X", "utf8", "-m", "core.collector.worker", "--help"]
            if portable
            else [str(py_bin), "-E", "-s", "-m", "core.collector.worker", "--help"]
        )
        smoke_env = {k: v for k, v in os.environ.items() if not k.upper().startswith("PYTHON")}
        smoke_env["DOUYIN_COLLECTOR_DATA_DIR"] = str(out_dir / ".smoke_tmp")
        smoke_env["PYTHONUTF8"] = "1"
        res = subprocess.run(
            smoke_cmd,
            cwd=app_dir,
            env=smoke_env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=False,
        )
        _rmtree(out_dir / ".smoke_tmp")
        smoke_ok = res.returncode == 0
        if not smoke_ok:
            raise RuntimeError(f"精简采集 Sidecar 冒烟失败：\n{res.stderr or res.stdout}")
        runtime_bytes = dir_size_bytes(runtime_dir)

    total_bytes = dir_size_bytes(out_dir)
    return {
        "out_dir": str(out_dir),
        "mode": "dry-run" if dry_run else ("portable" if portable else "venv"),
        "code_mb": round(code_bytes / (1024 * 1024), 2),
        "runtime_mb": round(runtime_bytes / (1024 * 1024), 2),
        "total_mb": round(total_bytes / (1024 * 1024), 2),
        "smoke_ok": smoke_ok,
    }


def main() -> int:
    for _stream in (sys.stdout, sys.stderr):
        if hasattr(_stream, "reconfigure"):
            _stream.reconfigure(errors="replace")

    parser = argparse.ArgumentParser(description="构建精简版 Python 采集 Sidecar")
    parser.add_argument("--out", type=Path, default=ROOT / "dist" / "collector-sidecar", help="输出目录")
    parser.add_argument("--dry-run", action="store_true", help="仅拷贝采集代码与依赖清单，不安装 Python")
    parser.add_argument(
        "--portable",
        action="store_true",
        help="使用可搬家独立 Python 3.12 构建（用于 Windows Tauri NSIS 离线安装包）",
    )
    args = parser.parse_args()

    result = build_sidecar(args.out, dry_run=args.dry_run, portable=args.portable)
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
