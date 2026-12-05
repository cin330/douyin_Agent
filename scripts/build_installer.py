"""生成 Windows 离线安装包：dist/DouyinAgent-Setup-<版本>.exe（只能在 Windows 上运行）。

用法：uv run python scripts/build_installer.py [--fast] [--skip-installer]
  --fast            安装包压缩得快一些、体积大一些（开发时试装用）
  --skip-installer  只准备 build/bundle，不调用 Inno Setup

步骤：
1. 独立 Python：uv 管理的 python-build-standalone 3.12（可整体搬家），复制到 build/bundle/python
2. 依赖：uv export 锁文件里的运行依赖（不含开发工具），--no-deps 原样装进这个 Python
   （不重新解析依赖：pyproject 用 override-dependencies 去掉了 pyarrow 等，重新解析会装回来）
   VC++ 运行库：从本机 System32 复制到 python.exe 旁边，并检查所有 dll/pyd 依赖的运行库都带上了
3. 程序文件：app.py、launcher.pyw、core/、views/、prompts/ 等（不含 tests、docs、data）
4. 向量模型：用打包好的 Python 下载到 build/bundle/models，再断网加载一次，确认装完不用联网
5. 冒烟测试、预编译 .pyc（第一次启动更快）、生成图标
6. Inno Setup 编译 installer/douyin-agent.iss

网络：依赖默认走清华源（环境变量 UV_DEFAULT_INDEX 可改），模型默认走 hf-mirror（HF_ENDPOINT 可改）。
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
import time
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BUILD = ROOT / "build"
BUNDLE = BUILD / "bundle"
DIST = ROOT / "dist"
PYTHON_VERSION = "3.12"
DEFAULT_INDEX = "https://pypi.tuna.tsinghua.edu.cn/simple"

# 复制进安装包的程序文件（相对项目根目录）
APP_FILES = ["app.py", "launcher.pyw", "core", "views", "prompts", ".streamlit", "scripts/check_env.py",
             "pyproject.toml", "README.md"]
# 独立 Python 里用不到的部分（tkinter 留着：启动器的「正在启动」小窗口要用）
PYTHON_EXCLUDE = {"test", "idlelib", "turtledemo", "__pycache__", "EXTERNALLY-MANAGED"}
# 默认安装目录 C:\Users\<用户名>\AppData\Local\Programs\DouyinAgent\ 约 50 字符 + 用户名，Windows 路径上限 260
MAX_REL_PATH = 160
# 依赖里运行时用不到、路径又特别长的部分
PRUNE = ["python/Lib/site-packages/streamlit/.agents"]  # Streamlit 给 AI 编程助手看的示例程序
# VC++ 运行库。Python 自己只带 vcruntime140*.dll，onnxruntime（本地向量模型）还要 msvcp140*.dll：没装过
# 「VC++ 运行库」的电脑上建库报 DLL load failed（v0.1.1 在别人电脑上就是这样；开发电脑一般装过，试装发现不了）。
# 从构建电脑的 System32 复制同一版本的一整套，放在 python.exe 旁边（微软允许随程序分发），加载时优先于系统里的
VC_RUNTIME = ["vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll", "msvcp140_1.dll", "msvcp140_2.dll"]
# 属于 VC++ 运行库、Windows 本身不带的 DLL（msvcrt.dll、ucrtbase.dll 是 Windows 自带的，不算）
VC_DLL_PATTERN = re.compile(r"^(vcruntime|msvcp|msvcr|concrt|vcomp|vccorlib)\d", re.IGNORECASE)


def run(cmd: list, **kwargs) -> subprocess.CompletedProcess:
    print("  $ " + " ".join(str(c) for c in cmd), flush=True)
    return subprocess.run([str(c) for c in cmd], check=True, **kwargs)


def step(title: str) -> None:
    print(f"\n== {title} ==", flush=True)


def version() -> str:
    return tomllib.loads((ROOT / "pyproject.toml").read_text(encoding="utf-8"))["project"]["version"]


def _rmtree(path: Path) -> None:
    def onerror(func, p, _exc):  # 只读文件（git 对象、某些 wheel）先去掉只读再删
        os.chmod(p, 0o700)
        func(p)

    if path.exists():
        shutil.rmtree(path, onexc=onerror)


# -I（隔离模式）会忽略 PYTHONUTF8 环境变量，所以都加 -X utf8：英文 Windows（GitHub 的服务器）默认 cp1252，
# 打印中文或含中文的路径会报 UnicodeEncodeError（中文 Windows 是 GBK，本机构建发现不了）
ISOLATED = ["-I", "-X", "utf8"]


def _prefix(python: Path) -> Path:
    out = subprocess.run([str(python), *ISOLATED, "-c", "import sys; print(sys.prefix)"],
                         capture_output=True, text=True, encoding="utf-8", check=True).stdout
    return Path(out.strip()).resolve()


def prepare_python() -> Path:
    step("准备独立 Python")
    run(["uv", "python", "install", PYTHON_VERSION])
    # 去掉 VIRTUAL_ENV：在 uv run 下运行时，uv python find 会返回项目的 .venv
    env = {k: v for k, v in os.environ.items() if k != "VIRTUAL_ENV"}
    found = run(["uv", "python", "find", PYTHON_VERSION, "--managed-python", "--no-project", "--system"],
                capture_output=True, text=True, env=env).stdout.strip()
    # 以解释器自己报告的 base_prefix 为准：就算找到的是虚拟环境，也能定位到真正的安装目录
    base = subprocess.run([found, *ISOLATED, "-c", "import sys; print(sys.base_prefix)"],
                          capture_output=True, text=True, encoding="utf-8", check=True).stdout.strip()
    src = Path(base).resolve()
    if not (src / "pythonw.exe").exists() or (src / "pyvenv.cfg").exists():
        raise SystemExit(f"找到的不是独立的 Windows Python：{src}")
    dst = BUNDLE / "python"

    def ignore(directory: str, names: list[str]) -> set[str]:
        skip = {n for n in names if n in PYTHON_EXCLUDE}
        if Path(directory).name == "site-packages":
            skip |= set(names)  # 不带 uv 自带的东西，依赖下一步按锁文件装
        return skip

    shutil.copytree(src, dst, ignore=ignore)
    print(f"  来源 {src}")
    python = dst / "python.exe"
    # 保险：复制出来的 Python 必须以打包目录为家，否则下一步会把依赖装进别处（曾经装进过 uv 自己的 Python）
    if _prefix(python) != dst.resolve():
        raise SystemExit(f"复制出来的 Python 指向了别的目录：{_prefix(python)}")
    return python


def install_deps(python: Path) -> None:
    step("安装依赖（锁文件里的运行依赖）")
    reqs = BUILD / "requirements.txt"
    run(["uv", "export", "--frozen", "--no-dev", "--no-hashes", "--no-emit-project", "--no-header",
         "--format", "requirements-txt", "-o", reqs], cwd=ROOT)
    if _prefix(python) != (BUNDLE / "python").resolve():
        raise SystemExit(f"拒绝安装：{python} 不是打包目录里的 Python")
    index = os.environ.get("UV_DEFAULT_INDEX") or DEFAULT_INDEX
    # 不加 --break-system-packages：复制时已去掉 EXTERNALLY-MANAGED，万一装错地方 uv 会拒绝
    run(["uv", "pip", "install", "--python", python, "--no-deps", "--link-mode", "copy",
         "--default-index", index, "-r", reqs])
    for rel in PRUNE:
        _rmtree(BUNDLE / rel)


def file_version(path: Path) -> tuple[int, int, int, int]:
    """DLL 的文件版本号（右键 → 属性 → 详细信息里那个）。"""
    import ctypes
    from ctypes import wintypes

    ver = ctypes.WinDLL("version")
    size = ver.GetFileVersionInfoSizeW(str(path), None)
    buf = ctypes.create_string_buffer(size)
    info, n = ctypes.c_void_p(), wintypes.UINT()
    if not (size and ver.GetFileVersionInfoW(str(path), 0, size, buf)
            and ver.VerQueryValueW(buf, "\\", ctypes.byref(info), ctypes.byref(n))):
        raise SystemExit(f"读不到版本号：{path}")
    fixed = ctypes.cast(info, ctypes.POINTER(wintypes.DWORD * 4)).contents  # VS_FIXEDFILEINFO 的前 4 项
    ms, ls = fixed[2], fixed[3]
    return ms >> 16, ms & 0xFFFF, ls >> 16, ls & 0xFFFF


def pe_imports(path: Path) -> list[str]:
    """dll/pyd/exe 导入表（含延迟导入）里的 DLL 名字。"""
    data = path.read_bytes()
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[:2] != b"MZ" or data[pe:pe + 4] != b"PE\0\0":
        return []
    sections, opt_size = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    opt = pe + 24
    dirs = opt + (112 if struct.unpack_from("<H", data, opt)[0] == 0x20B else 96)  # 64 位 / 32 位
    table = [struct.unpack_from("<4I", data, opt + opt_size + i * 40 + 8) for i in range(sections)]

    def offset(rva: int) -> int:
        for vsize, va, rsize, raw in table:
            if va <= rva < va + max(vsize, rsize):
                return rva - va + raw
        raise ValueError(f"{path.name}：RVA {rva:#x} 不在任何节里")

    names = []
    for index, entry_size, name_at in ((1, 20, 12), (13, 32, 4)):  # 导入表、延迟导入表
        rva = struct.unpack_from("<I", data, dirs + index * 8)[0]
        pos = offset(rva) if rva else None
        while pos is not None and (name_rva := struct.unpack_from("<I", data, pos + name_at)[0]):
            start = offset(name_rva)
            names.append(data[start:data.index(b"\0", start)].decode("ascii"))
            pos += entry_size
    return names


def bundle_vc_runtime() -> None:
    step("复制 VC++ 运行库")
    home = BUNDLE / "python"
    system32 = Path(os.environ.get("SystemRoot", r"C:\Windows")) / "System32"
    # 不能比 Python 自带的旧：Python 和 onnxruntime 都是用较新的编译器编的，旧运行库会崩溃
    floor = file_version(home / "vcruntime140.dll")
    for name in VC_RUNTIME:
        src = system32 / name
        if not src.is_file() or file_version(src) < floor:
            raise SystemExit(f"本机没有 {name} 或版本比 Python 自带的（{'.'.join(map(str, floor))}）旧，"
                             "先装最新的 VC++ 运行库：https://aka.ms/vs/17/release/vc_redist.x64.exe")
        shutil.copy2(src, home / name)
    print(f"  版本 {'.'.join(map(str, file_version(home / 'msvcp140.dll')))}")
    # 检查所有二进制文件依赖的 VC++ 运行库都在打包目录里。Windows 找 DLL 先找它自己的目录，再找 python.exe 的目录；
    # numpy 等用 delvewheel 打包的依赖自带改过名的运行库（msvcp140-<哈希>.dll），放在 site-packages/<包名>.libs，
    # 导入时自己把那个目录加进搜索路径
    libs = list((home / "Lib" / "site-packages").glob("*.libs"))
    missing = []
    for f in home.rglob("*"):
        if f.suffix.lower() in (".dll", ".pyd", ".exe") and f.is_file():
            for dll in pe_imports(f):
                if VC_DLL_PATTERN.match(dll) and not any((d / dll).exists() for d in (f.parent, home, *libs)):
                    missing.append(f"{f.relative_to(BUNDLE)} → {dll}")
    if missing:
        raise SystemExit("这些文件依赖的 VC++ 运行库没打包进来，加到 VC_RUNTIME 里：\n  " + "\n  ".join(missing))
    print("  所有 dll/pyd 依赖的运行库都在打包目录里")


def copy_app() -> None:
    step("复制程序文件")
    for rel in APP_FILES:
        src, dst = ROOT / rel, BUNDLE / rel
        dst.parent.mkdir(parents=True, exist_ok=True)
        if src.is_dir():
            shutil.copytree(src, dst, ignore=shutil.ignore_patterns("__pycache__", "*.pyc"))
        else:
            shutil.copy2(src, dst)


def bundle_model(python: Path) -> None:
    step("下载并验证向量模型")
    sys.path.insert(0, str(ROOT))
    from core.config import AppConfig

    name = AppConfig().embedding.local_model
    models = BUNDLE / "models"
    # HF_HUB_DISABLE_SYMLINKS：能建符号链接的电脑（GitHub 的服务器有管理员权限）上，模型默认存成 blobs 里的文件
    # + snapshots 里的链接，打包时链接会变成第二份文件，安装包白白大 80 多 MB（v0.1.0 就是这样）
    env = {**os.environ, "HF_ENDPOINT": os.environ.get("HF_ENDPOINT") or AppConfig().embedding.hf_endpoint,
           "HF_HUB_DISABLE_SYMLINKS": "1", "HF_HUB_DISABLE_SYMLINKS_WARNING": "1", "PYTHONUTF8": "1"}
    load = f"from fastembed import TextEmbedding; m = TextEmbedding({name!r}, cache_dir={str(models)!r}); "
    run([python, "-c", load + "print('  维度', len(next(iter(m.embed(['测试'])))))"], env=env)
    _rmtree(models / ".locks")
    print(f"  模型 {dir_size_mb(models):.0f} MB")
    from core.embedder import BUNDLED_MARKER

    (models / BUNDLED_MARKER).write_text(json.dumps({"model": name}), encoding="utf-8")
    # 断网再加载一次：装好后第一次建库不能再去下载
    offline = {**env, "HF_HUB_OFFLINE": "1", "HF_ENDPOINT": "http://127.0.0.1:9"}
    run([python, "-c", load + "print('  断网加载正常')"], env=offline)


# 导入 onnxruntime 后，进程里的 VC++ 运行库必须是打包目录里那份：构建电脑的 System32 里也有，光能导入成功
# 说明不了没装运行库的电脑也行（v0.1.1 的冒烟测试就是这样漏过去的）
DLL_ORIGIN_CHECK = r"""
import ctypes, sys
from ctypes import wintypes
from pathlib import Path
import onnxruntime
k = ctypes.WinDLL("kernel32")
k.GetModuleHandleW.restype, k.GetModuleHandleW.argtypes = wintypes.HMODULE, [wintypes.LPCWSTR]
k.GetModuleFileNameW.argtypes = [wintypes.HMODULE, wintypes.LPWSTR, wintypes.DWORD]
assert k.GetModuleHandleW("msvcp140.dll"), "导入 onnxruntime 后没加载 msvcp140.dll？"
for name in sys.argv[1:]:
    if handle := k.GetModuleHandleW(name):
        buf = ctypes.create_unicode_buffer(1024)
        k.GetModuleFileNameW(handle, buf, 1024)
        assert Path(buf.value).parent.resolve() == Path(sys.prefix).resolve(), f"{name} 用的是 {buf.value}"
print("  VC++ 运行库用的是打包目录里的")
"""


def _builtin_skills() -> set[str]:
    return {p.stem for p in (ROOT / "prompts" / "skills").glob("*.md")
            if not p.name.startswith("_") and p.name.lower() != "readme.md"}


def smoke_test(python: Path) -> None:
    step("冒烟测试")
    env = {**os.environ, "PYTHONUTF8": "1", "DOUYIN_AGENT_DATA_DIR": str(BUILD / "smoke-data")}
    env.pop("VIRTUAL_ENV", None)
    code = (f"from pathlib import Path; assert Path(sys.prefix).resolve() == Path({str(BUNDLE / 'python')!r}).resolve(); "
            "import streamlit, playwright.async_api, fastembed, jieba, numpy, openai; "
            "assert Path(jieba.__file__).resolve().is_relative_to(Path(sys.prefix).resolve()), jieba.__file__; "
            "import core.cli, core.ui, core.launcher, core.collector.worker; "
            "assert core.launcher.ROOT_DIR.samefile('.'), core.launcher.ROOT_DIR; "
            "from core.embedder import BUNDLED_MODELS, model_cache_dir; from core.config import AppConfig, get_paths; "
            "assert model_cache_dir(AppConfig().embedding.local_model, get_paths()) == BUNDLED_MODELS; "
            "import importlib.util as u; assert u.find_spec('pyarrow') is None, '不该装 pyarrow'; print('  导入正常'); "
            # 回答技能是按目录读的 .md：漏打包了不会报错，只会让回答悄悄没了技能，所以和源码目录逐个对一遍
            "import core.agent, core.chatlog, core.providers; from core.skills import load_skills; errs = []; "
            f"keys = {{s.key for s in load_skills(get_paths(), errs)}}; expected = {_builtin_skills()!r}; "
            "assert not errs and keys == expected, (errs, keys ^ expected); print(f'  回答技能 {len(keys)} 个')")
    run([python, *ISOLATED, "-c", f"import sys; sys.path.insert(0, '.'); {code}"], cwd=BUNDLE, env=env)
    run([python, *ISOLATED, "-c", DLL_ORIGIN_CHECK, *VC_RUNTIME], cwd=BUNDLE, env=env)
    run([python, "-m", "core.cli", "--help"], cwd=BUNDLE, env=env, stdout=subprocess.DEVNULL)
    _rmtree(BUILD / "smoke-data")


def compile_pyc(python: Path) -> None:
    step("预编译 .pyc")
    # unchecked-hash：不比对源文件时间，安装后文件时间变了也直接用
    result = subprocess.run([str(python), "-m", "compileall", "-q", "-j", "0", "--invalidation-mode",
                             "unchecked-hash", str(BUNDLE)], capture_output=True, text=True, encoding="utf-8",
                            errors="replace")
    if result.returncode:  # 个别依赖里带了故意写错的示例文件，编译失败不影响使用
        print(f"  有 {result.stdout.count('Error') or '少量'} 个文件没编译（不影响使用）")


def make_icon() -> Path:
    """画一个简单的图标：圆角方块 + 对话气泡，不用任何字体或外部图片。"""
    from PIL import Image, ImageDraw

    size = 256
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    top, bottom = (79, 70, 229), (14, 165, 233)  # 靛蓝 → 天蓝
    for y in range(size):
        t = y / (size - 1)
        color = tuple(round(a + (b - a) * t) for a, b in zip(top, bottom, strict=True))
        d.line([(0, y), (size, y)], fill=(*color, 255))
    mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, size - 1, size - 1], radius=56, fill=255)
    img.putalpha(mask)
    d = ImageDraw.Draw(img)
    d.rounded_rectangle([48, 60, 208, 170], radius=40, fill="white")
    d.polygon([(84, 160), (76, 206), (126, 166)], fill="white")
    for x in (92, 128, 164):
        d.ellipse([x - 11, 104, x + 11, 126], fill=(79, 70, 229))
    target = BUNDLE / "app.ico"
    img.save(target, sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    return target


def check_paths() -> None:
    # Inno Setup 打包时会顺着符号链接再存一份文件，安装包会悄悄变大
    links = [p for p in BUNDLE.rglob("*") if p.is_symlink()]
    if links:
        raise SystemExit(f"打包目录里有 {len(links)} 个符号链接（打包时会重复存一份）：{links[0]}")
    longest = max((p for p in BUNDLE.rglob("*")), key=lambda p: len(str(p.relative_to(BUNDLE))))
    n = len(str(longest.relative_to(BUNDLE)))
    print(f"  最长相对路径 {n} 字符")
    if n > MAX_REL_PATH:
        raise SystemExit(f"路径太长，装到较深的目录时会超过 Windows 的 260 字符上限：{longest}")


def find_iscc() -> Path:
    candidates = [os.environ.get("ISCC", ""), shutil.which("iscc") or "",
                  Path(os.environ.get("LOCALAPPDATA", "")) / "Programs/Inno Setup 6/ISCC.exe",
                  Path(os.environ.get("ProgramFiles(x86)", "C:/Program Files (x86)")) / "Inno Setup 6/ISCC.exe",
                  Path(os.environ.get("ProgramFiles", "C:/Program Files")) / "Inno Setup 6/ISCC.exe"]
    for c in candidates:
        if c and Path(c).is_file():
            return Path(c)
    raise SystemExit("没找到 Inno Setup 6 的 ISCC.exe：winget install JRSoftware.InnoSetup，或设置环境变量 ISCC")


def build_installer(fast: bool) -> Path:
    step("编译安装包（Inno Setup）")
    DIST.mkdir(exist_ok=True)
    ver = version()
    run([find_iscc(), "/Qp", f"/DAppVersion={ver}", f"/DBundleDir={BUNDLE}", f"/DOutputDir={DIST}",
         f"/DCompression={'lzma2/fast' if fast else 'lzma2/max'}", ROOT / "installer" / "douyin-agent.iss"])
    return DIST / f"DouyinAgent-Setup-{ver}.exe"


def dir_size_mb(path: Path) -> float:
    return sum(f.stat().st_size for f in path.rglob("*") if f.is_file() and not f.is_symlink()) / 1024 / 1024


def main() -> int:
    if sys.platform != "win32":
        print("安装包只能在 Windows 上构建", file=sys.stderr)
        return 2
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--fast", action="store_true")
    parser.add_argument("--skip-installer", action="store_true")
    args = parser.parse_args()

    began = time.time()
    _rmtree(BUNDLE)
    BUNDLE.mkdir(parents=True)
    python = prepare_python()
    install_deps(python)
    bundle_vc_runtime()
    copy_app()
    bundle_model(python)
    smoke_test(python)
    compile_pyc(python)
    make_icon()
    check_paths()
    print(f"\n打包目录 {BUNDLE}：{dir_size_mb(BUNDLE):.0f} MB")
    if not args.skip_installer:
        exe = build_installer(args.fast)
        print(f"\n✅ 安装包：{exe}（{exe.stat().st_size / 1024 / 1024:.0f} MB，用时 {time.time() - began:.0f} 秒）")
    return 0


if __name__ == "__main__":
    for _stream in (sys.stdout, sys.stderr):
        if hasattr(_stream, "reconfigure"):
            _stream.reconfigure(encoding="utf-8", errors="replace")
    sys.exit(main())
