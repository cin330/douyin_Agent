"""构建精简版 Python 采集 Sidecar 目录（仅打包采集子进程，剥离主程序非采集依赖）。

支持三种模式：
  1. 默认 / --portable  使用 uv 管理的独立 `python-build-standalone 3.12` 复制到 `<out>/python/`，
                        安装精简采集依赖、补齐 VC++ 运行库、做 PE 导入表与空 PATH DLL 来源校验，
                        产出的目录可整体搬家到任意干净 Windows 电脑（供 Tauri NSIS 打包）；
  2. --venv             使用 `uv venv` 创建本地虚拟环境（仅适合本机联调，不可跨电脑分发）；
  3. --dry-run          仅拷贝采集代码（core/collector/）与依赖清单并统计体积，不安装 Python。

用法：
  uv run python scripts/build_collector_sidecar.py --out dist/collector-sidecar --dry-run
  uv run python scripts/build_collector_sidecar.py --out src-tauri/resources/collector-sidecar --portable
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import struct
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REQ_FILE = ROOT / "installer" / "collector-sidecar-requirements.txt"
PYTHON_VERSION = "3.12"
DEFAULT_INDEX = "https://pypi.tuna.tsinghua.edu.cn/simple"

IGNORE_PATTERNS = shutil.ignore_patterns("__pycache__", "*.pyc", "*.pyo", ".DS_Store")
# 精简采集子进程无需标准库测试、IDLE、Tkinter/Tcl GUI、C 头文件、静态库与 venv 模板
PORTABLE_EXCLUDE = {
    "test",
    "idlelib",
    "turtledemo",
    "tkinter",
    "tcl",
    "tk",
    "include",
    "libs",
    "venv",
    "__pycache__",
    "EXTERNALLY-MANAGED",
}
# 依赖安装后再裁剪运行时用不到、且会导致体积膨胀或超长路径的目录/文件（相对 <out>/python）
PORTABLE_PRUNE_PATHS = (
    "DLLs/_tkinter.pyd",
    "DLLs/tcl86t.dll",
    "DLLs/tk86t.dll",
    "Lib/site-packages/greenlet/tests",
    "Lib/site-packages/playwright/driver/package/lib/tools/skills",
)
# 控制在 130 字符以内，确保安装到深目录（含中文/空格）时仍远低于 Windows 260 字符 MAX_PATH 上限
MAX_REL_PATH = 130

# Windows VC++ 2015-2022 运行库：python-build-standalone 自带 vcruntime140*.dll，
# 这里同步补齐整套同代运行库（含 msvcp140*.dll）并审计所有 exe/dll/pyd 导入表。
VC_RUNTIME = (
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "msvcp140.dll",
    "msvcp140_1.dll",
    "msvcp140_2.dll",
)
# 需要确认已随 Sidecar 打包的第三方/运行库 DLL（Windows 系统自带 DLL 不在此列）
BUNDLED_DLL_PATTERN = re.compile(
    r"^(python3\d*\.dll|vcruntime\d.*|msvcp\d.*|msvcr\d.*|concrt\d.*|vcomp\d.*|vccorlib\d.*|"
    r"libcrypto.*|libssl.*|sqlite3\.dll|libffi.*|zlib1\.dll)$",
    re.IGNORECASE,
)

# 在空 PATH + 清理宿主 PYTHON* 条件下验证所有关键 DLL 均从打包目录加载，而非宿主机 System32 或宿主机 Python
WINDOWS_DLL_ORIGIN_CHECK = r"""
import ctypes, sys
from ctypes import wintypes
from pathlib import Path
import sqlite3, ssl, ctypes as _ct
import playwright, playwright.async_api, httpx, cryptography, certifi, truststore, core.collector.worker

prefix = Path(sys.prefix).resolve()
k = ctypes.WinDLL("kernel32")
k.GetModuleHandleW.restype, k.GetModuleHandleW.argtypes = wintypes.HMODULE, [wintypes.LPCWSTR]
k.GetModuleFileNameW.argtypes = [wintypes.HMODULE, wintypes.LPWSTR, wintypes.DWORD]

must_load = ["python312.dll", "python3.dll", "vcruntime140.dll", "libcrypto-3-x64.dll", "libssl-3-x64.dll", "sqlite3.dll"]
optional_check = ["vcruntime140_1.dll", "msvcp140.dll", "libffi-8.dll", "zlib1.dll"]

for name in must_load:
    handle = k.GetModuleHandleW(name)
    assert handle, f"运行时未加载预期 DLL：{name}"
    buf = ctypes.create_unicode_buffer(1024)
    k.GetModuleFileNameW(handle, buf, 1024)
    loaded = Path(buf.value).resolve()
    assert loaded.is_relative_to(prefix), f"{name} 加载自打包目录之外：{loaded}（期望位于 {prefix}）"

for name in optional_check:
    handle = k.GetModuleHandleW(name)
    if handle:
        buf = ctypes.create_unicode_buffer(1024)
        k.GetModuleFileNameW(handle, buf, 1024)
        loaded = Path(buf.value).resolve()
        assert loaded.is_relative_to(prefix), f"{name} 加载自打包目录之外：{loaded}（期望位于 {prefix}）"

assert Path(playwright.__file__).resolve().is_relative_to(prefix), playwright.__file__
assert Path(httpx.__file__).resolve().is_relative_to(prefix), httpx.__file__
assert Path(cryptography.__file__).resolve().is_relative_to(prefix), cryptography.__file__
print("SIDECAR_DLL_ORIGIN_OK")
"""


def _rmtree(path: Path) -> None:
    def onerror(func, p, _exc):
        os.chmod(p, 0o700)
        func(p)

    if path.exists():
        if path.is_file() or path.is_symlink():
            os.chmod(path, 0o700)
            path.unlink()
        else:
            shutil.rmtree(path, onexc=onerror)


def dir_size_bytes(path: Path) -> int:
    if not path.exists():
        return 0
    return sum(p.stat().st_size for p in path.rglob("*") if p.is_file() and not p.is_symlink())


def _file_version(path: Path) -> tuple[int, int, int, int]:
    """读取 Windows PE 文件版本号（VS_FIXEDFILEINFO）。"""
    import ctypes
    from ctypes import wintypes

    ver = ctypes.WinDLL("version")
    size = ver.GetFileVersionInfoSizeW(str(path), None)
    buf = ctypes.create_string_buffer(size)
    info, n = ctypes.c_void_p(), wintypes.UINT()
    if not (
        size
        and ver.GetFileVersionInfoW(str(path), 0, size, buf)
        and ver.VerQueryValueW(buf, "\\", ctypes.byref(info), ctypes.byref(n))
    ):
        raise RuntimeError(f"无法读取 DLL 版本号：{path}")
    fixed = ctypes.cast(info, ctypes.POINTER(wintypes.DWORD * 4)).contents
    ms, ls = fixed[2], fixed[3]
    return ms >> 16, ms & 0xFFFF, ls >> 16, ls & 0xFFFF


def pe_imports(path: Path) -> list[str]:
    """解析 Windows PE（exe/dll/pyd）的导入表与延迟导入表中的 DLL 名称。"""
    data = path.read_bytes()
    if len(data) < 0x40 or data[:2] != b"MZ":
        return []
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if pe + 24 > len(data) or data[pe : pe + 4] != b"PE\0\0":
        return []
    sections, opt_size = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    opt = pe + 24
    dirs = opt + (112 if struct.unpack_from("<H", data, opt)[0] == 0x20B else 96)
    table = [struct.unpack_from("<4I", data, opt + opt_size + i * 40 + 8) for i in range(sections)]

    def offset(rva: int) -> int | None:
        for vsize, va, rsize, raw in table:
            if va <= rva < va + max(vsize, rsize):
                return rva - va + raw
        return None

    names: list[str] = []
    for index, entry_size, name_at in ((1, 20, 12), (13, 32, 4)):
        if dirs + index * 8 + 4 > len(data):
            continue
        rva = struct.unpack_from("<I", data, dirs + index * 8)[0]
        pos = offset(rva) if rva else None
        while pos is not None and pos + entry_size <= len(data):
            name_rva = struct.unpack_from("<I", data, pos + name_at)[0]
            if not name_rva:
                break
            start = offset(name_rva)
            if start is not None:
                names.append(data[start : data.index(b"\0", start)].decode("ascii", errors="ignore"))
            pos += entry_size
    return names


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


def _prune_portable_python(py_home: Path) -> None:
    """移除测试扩展、未使用的 Tcl/Tk 与超长路径文档，减小体积并避免 Windows MAX_PATH 风险。"""
    for rel in PORTABLE_PRUNE_PATHS:
        _rmtree(py_home / rel)
    dlls_dir = py_home / "DLLs"
    if dlls_dir.is_dir():
        for test_pyd in dlls_dir.glob("_test*.pyd"):
            _rmtree(test_pyd)
        for test_pyd in dlls_dir.glob("_ctypes_test*.pyd"):
            _rmtree(test_pyd)


def _bundle_windows_runtimes(py_home: Path) -> list[str]:
    """按 PE 导入表精准补齐 Windows VC++ 运行库（不拷贝未被依赖的系统同名 DLL），并校验全部二进制依赖完整无缺。"""
    py_exe = py_home / "python.exe"
    py_dll = py_home / "python312.dll"
    py3_dll = py_home / "python3.dll"
    for required in (py_exe, py_dll, py3_dll):
        if not required.is_file():
            raise RuntimeError(f"独立 Python 缺少关键文件：{required}")
    if (py_home / "pyvenv.cfg").exists():
        raise RuntimeError(f"独立 Python 不应包含 pyvenv.cfg：{py_home}")

    # 先扫描全部 exe/dll/pyd 实际导入的运行库集合，避免打包无任何文件依赖的 msvcp140*.dll（减少杀软误报）
    required_imports: set[str] = set()
    binary_files: list[Path] = [
        f for f in py_home.rglob("*") if f.suffix.lower() in (".dll", ".pyd", ".exe") and f.is_file()
    ]
    for f in binary_files:
        for dll in pe_imports(f):
            if BUNDLED_DLL_PATTERN.match(dll):
                required_imports.add(dll.lower())

    system32 = Path(os.environ.get("SystemRoot", r"C:\Windows")) / "System32"
    vc_floor_path = py_home / "vcruntime140.dll"
    floor = _file_version(vc_floor_path) if vc_floor_path.is_file() else (14, 0, 0, 0)

    bundled_vc: list[str] = []
    for name in VC_RUNTIME:
        dst = py_home / name
        needed = name.lower() in required_imports
        if not needed and not dst.is_file():
            continue
        if not dst.is_file():
            src = system32 / name
            if src.is_file() and _file_version(src) >= floor:
                shutil.copy2(src, dst)
        if dst.is_file():
            bundled_vc.append(name)

    for must in ("vcruntime140.dll", "vcruntime140_1.dll"):
        if not (py_home / must).is_file():
            raise RuntimeError(
                f"缺少关键 VC++ 运行库 {must}（请安装最新 VC++ 2015-2022 Redistributable 后重试）"
            )

    # 扫描打包目录内所有 exe/dll/pyd，确认每一项非系统依赖 DLL 都随包存在
    dlls_dir = py_home / "DLLs"
    site_libs = list((py_home / "Lib" / "site-packages").glob("*.libs"))
    missing: list[str] = []
    for f in binary_files:
        for dll in pe_imports(f):
            if BUNDLED_DLL_PATTERN.match(dll):
                search_dirs = (f.parent, py_home, dlls_dir, *site_libs)
                if not any((d / dll).exists() for d in search_dirs):
                    missing.append(f"{f.relative_to(py_home)} -> {dll}")
    if missing:
        raise RuntimeError("以下二进制依赖的运行库未随 Sidecar 打包：\n  " + "\n  ".join(missing))

    return bundled_vc


def _check_portable_tree(out_dir: Path) -> int:
    """检查无符号链接（防止 NSIS 重复打包或损坏）且最大相对路径低于 Windows MAX_PATH 安全阈值。"""
    links = [p for p in out_dir.rglob("*") if p.is_symlink()]
    if links:
        raise RuntimeError(f"打包目录包含 {len(links)} 个符号链接：{links[0]}")
    longest = max((p for p in out_dir.rglob("*")), key=lambda p: len(str(p.relative_to(out_dir))))
    max_len = len(str(longest.relative_to(out_dir)))
    if sys.platform == "win32" and max_len > MAX_REL_PATH:
        raise RuntimeError(
            f"存在过长相对路径（{max_len} > {MAX_REL_PATH} 字符），装到深目录可能触发 Windows 260 字符限制：{longest}"
        )
    return max_len


def _compile_pyc(py_bin: Path, target_dir: Path) -> None:
    subprocess.run(
        [
            str(py_bin),
            "-E",
            "-s",
            "-X",
            "utf8",
            "-m",
            "compileall",
            "-q",
            "-j",
            "0",
            "--invalidation-mode",
            "unchecked-hash",
            str(target_dir),
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )


def _prepare_portable_python(out_dir: Path) -> tuple[Path, list[str]]:
    """复制 uv 管理的独立 Python 3.12 到 `<out_dir>/python/`，保证打包后不依赖宿主绝对路径。"""
    env = {k: v for k, v in os.environ.items() if k != "VIRTUAL_ENV"}
    find_cmd = ["uv", "python", "find", PYTHON_VERSION, "--managed-python", "--no-project", "--system"]
    probe = subprocess.run(find_cmd, capture_output=True, text=True, encoding="utf-8", env=env, check=False)
    if probe.returncode != 0 or not probe.stdout.strip():
        subprocess.run(["uv", "python", "install", PYTHON_VERSION], env=env, check=True)
        probe = subprocess.run(find_cmd, capture_output=True, text=True, encoding="utf-8", env=env, check=True)
    found = probe.stdout.strip()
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

    _prune_portable_python(dst)
    bundled_vc = _bundle_windows_runtimes(dst) if sys.platform == "win32" else []
    return py_bin, bundled_vc


def _run_smoke_tests(out_dir: Path, app_dir: Path, py_bin: Path, *, portable: bool) -> None:
    """执行隔离冒烟测试；Windows 便携模式下使用空 PATH 校验关键 DLL 来源。"""
    smoke_cmd = (
        [str(py_bin), "-E", "-s", "-X", "utf8", "-m", "core.collector.worker", "--help"]
        if portable
        else [str(py_bin), "-E", "-s", "-m", "core.collector.worker", "--help"]
    )
    smoke_tmp = out_dir / ".smoke_tmp"
    if portable and sys.platform == "win32":
        smoke_env = {
            "SystemRoot": os.environ.get("SystemRoot", r"C:\Windows"),
            "TEMP": str(smoke_tmp),
            "TMP": str(smoke_tmp),
            "PATH": "",
            "PYTHONUTF8": "1",
            "DOUYIN_COLLECTOR_DATA_DIR": str(smoke_tmp),
        }
        smoke_tmp.mkdir(parents=True, exist_ok=True)
    else:
        smoke_env = {k: v for k, v in os.environ.items() if not k.upper().startswith("PYTHON")}
        smoke_env["DOUYIN_COLLECTOR_DATA_DIR"] = str(smoke_tmp)
        smoke_env["PYTHONUTF8"] = "1"

    try:
        res = subprocess.run(
            smoke_cmd,
            cwd=app_dir,
            env=smoke_env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=False,
        )
        if res.returncode != 0:
            raise RuntimeError(f"精简采集 Sidecar 冒烟失败：\n{res.stderr or res.stdout}")

        if portable and sys.platform == "win32":
            dll_res = subprocess.run(
                [str(py_bin), "-E", "-s", "-X", "utf8", "-c", WINDOWS_DLL_ORIGIN_CHECK],
                cwd=app_dir,
                env=smoke_env,
                capture_output=True,
                text=True,
                encoding="utf-8",
                check=False,
            )
            if dll_res.returncode != 0 or "SIDECAR_DLL_ORIGIN_OK" not in dll_res.stdout:
                raise RuntimeError(
                    f"精简采集 Sidecar 空 PATH DLL 来源校验失败：\n{dll_res.stderr or dll_res.stdout}"
                )
    finally:
        _rmtree(smoke_tmp)


def build_sidecar(out_dir: Path, *, dry_run: bool = False, portable: bool = True) -> dict:
    out_dir.mkdir(parents=True, exist_ok=True)
    app_dir = stage_collector_code(out_dir)
    code_bytes = dir_size_bytes(app_dir)

    runtime_dir: Path | None = None
    runtime_bytes = 0
    smoke_ok = False
    bundled_vc: list[str] = []
    max_rel_path = 0

    if not dry_run:
        if portable:
            _rmtree(out_dir / ".venv")
            py_bin, bundled_vc = _prepare_portable_python(out_dir)
            runtime_dir = out_dir / "python"
            _compile_pyc(py_bin, app_dir)
            _compile_pyc(py_bin, runtime_dir)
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

        _run_smoke_tests(out_dir, app_dir, py_bin, portable=portable)
        smoke_ok = True
        if portable:
            max_rel_path = _check_portable_tree(out_dir)
        runtime_bytes = dir_size_bytes(runtime_dir)

    total_bytes = dir_size_bytes(out_dir)
    return {
        "out_dir": str(out_dir),
        "mode": "dry-run" if dry_run else ("portable" if portable else "venv"),
        "code_mb": round(code_bytes / (1024 * 1024), 2),
        "runtime_mb": round(runtime_bytes / (1024 * 1024), 2),
        "total_mb": round(total_bytes / (1024 * 1024), 2),
        "bundled_vc_dlls": bundled_vc,
        "max_rel_path": max_rel_path,
        "smoke_ok": smoke_ok,
    }


def main() -> int:
    for _stream in (sys.stdout, sys.stderr):
        if hasattr(_stream, "reconfigure"):
            _stream.reconfigure(errors="replace")

    parser = argparse.ArgumentParser(description="构建精简版 Python 采集 Sidecar")
    parser.add_argument("--out", type=Path, default=ROOT / "dist" / "collector-sidecar", help="输出目录")
    parser.add_argument("--dry-run", action="store_true", help="仅拷贝采集代码与依赖清单，不安装 Python")
    mode_group = parser.add_mutually_exclusive_group()
    mode_group.add_argument(
        "--portable",
        action="store_true",
        help="使用可搬家独立 Python 3.12 构建（默认模式，用于 Windows Tauri NSIS 离线安装包）",
    )
    mode_group.add_argument(
        "--venv",
        action="store_true",
        help="使用本地 uv venv 构建（仅限本机开发联调，不可跨电脑分发）",
    )
    args = parser.parse_args()

    result = build_sidecar(args.out, dry_run=args.dry_run, portable=not args.venv)
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
