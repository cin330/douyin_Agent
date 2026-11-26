"""界面代码不能用会触发 pyarrow / pandas 的 Streamlit 组件（这几个包被 pyproject 去掉了）。"""
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FORBIDDEN = {
    r"st\.write_stream\(": "流式输出请用 core.ui.stream_markdown",
    r"st\.(dataframe|table|data_editor|map|pydeck_chart|altair_chart|vega_lite_chart|echarts_chart)\(": "表格/图表请用 core.ui 里的 HTML 组件",
    r"st\.\w*_chart\(": "图表请用 core.ui.bar_chart",
    r"run_every\s*=\s*[\"']": "run_every 请写数字（秒），字符串会触发 pandas",
}


def ui_files():
    files = [ROOT / "app.py", ROOT / "core" / "ui.py", *sorted((ROOT / "views").glob("*.py"))]
    return [f for f in files if f.exists()]


def test_no_heavy_streamlit_calls():
    problems = []
    for f in ui_files():
        for lineno, line in enumerate(f.read_text(encoding="utf-8").splitlines(), 1):
            for pattern, hint in FORBIDDEN.items():
                if re.search(pattern, line):
                    problems.append(f"{f.relative_to(ROOT)}:{lineno}: {line.strip()}  → {hint}")
    assert not problems, "\n".join(problems)


def test_heavy_packages_not_installed():
    import importlib.util

    installed = [m for m in ("pyarrow", "pandas", "pydeck", "altair", "chromadb") if importlib.util.find_spec(m)]
    assert not installed, f"这些包不该被装上（检查 pyproject 的 override-dependencies）：{installed}"
