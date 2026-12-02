"""生成 Windows 离线安装包：dist/DouyinAgent-Setup-<版本>.exe（只能在 Windows 上运行）。

用法：uv run python scripts/build_installer.py [--fast] [--skip-installer]
  --fast            安装包压缩得快一些、体积大一些（开发时试装用）
  --skip-installer  只准备 build/bundle，不调用 Inno Setup

步骤：
1. 独立 Python：uv 管理的 python-build-standalone 3.12（可整体搬家），复制到 build/bundle/python
2. 依赖：uv export 锁文件里的运行依赖（不含开发工具），--no-deps 原样装进这个 Python
   （不重新解析依赖：pyproject 用 override-dependencies 去掉了 pyarrow 等，重新解析会装回来）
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
import shutil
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
    env = {**os.environ, "HF_ENDPOINT": os.environ.get("HF_ENDPOINT") or AppConfig().embedding.hf_endpoint,
           "HF_HUB_DISABLE_SYMLINKS_WARNING": "1", "PYTHONUTF8": "1"}
    load = f"from fastembed import TextEmbedding; m = TextEmbedding({name!r}, cache_dir={str(models)!r}); "
    run([python, "-c", load + "print('  维度', len(next(iter(m.embed(['测试'])))))"], env=env)
    _rmtree(models / ".locks")
    from core.embedder import BUNDLED_MARKER

    (models / BUNDLED_MARKER).write_text(json.dumps({"model": name}), encoding="utf-8")
    # 断网再加载一次：装好后第一次建库不能再去下载
    offline = {**env, "HF_HUB_OFFLINE": "1", "HF_ENDPOINT": "http://127.0.0.1:9"}
    run([python, "-c", load + "print('  断网加载正常')"], env=offline)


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
            "import importlib.util as u; assert u.find_spec('pyarrow') is None, '不该装 pyarrow'; print('  导入正常')")
    run([python, *ISOLATED, "-c", f"import sys; sys.path.insert(0, '.'); {code}"], cwd=BUNDLE, env=env)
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
    return sum(f.stat().st_size for f in path.rglob("*") if f.is_file()) / 1024 / 1024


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
