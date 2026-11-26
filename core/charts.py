"""图表组件：生成自带样式的 SVG/HTML 片段，年度报告和 Streamlit 界面共用。

不依赖任何图表库（Streamlit 的图表组件需要 pyarrow/pandas，已被去掉）。
配色取自 dataviz 规范的参考色板，并用其校验脚本验证过（PLAN 3.1）：
- 分类色只用前两个槽位（蓝 = 我，橙 = 对方/收到），浅色 / 深色两套都通过色弱区分检查；
- 热力图用单一蓝色渐变，深色模式下反转锚点（数值小的贴近背景色）。
所有标签都经过 html.escape：昵称、表情名、视频作者都是不可信数据。
"""
from __future__ import annotations

import html
import math
from collections.abc import Callable, Sequence

W = 720  # SVG viewBox 宽度，实际显示宽度由 CSS 控制

CSS = """
.viz-root {
  color-scheme: light;
  --surface-1: #fcfcfb; --surface-2: #f0efec; --page: #f9f9f7;
  --text-primary: #0b0b0b; --text-secondary: #52514e; --text-muted: #898781;
  --grid: #e1e0d9; --axis: #c3c2b7; --border: rgba(11,11,11,0.10);
  --series-1: #2a78d6; --series-2: #eb6834;
  --seq-1: #cde2fb; --seq-2: #9ec5f4; --seq-3: #6da7ec; --seq-4: #3987e5;
  --seq-5: #256abf; --seq-6: #184f95; --seq-7: #0d366b;
  font-family: system-ui, -apple-system, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif;
  color: var(--text-primary);
}
@media (prefers-color-scheme: dark) {
  :root:where(:not([data-theme="light"])) .viz-root {
    color-scheme: dark;
    --surface-1: #1a1a19; --surface-2: #2c2c2a; --page: #0d0d0d;
    --text-primary: #f0efec; --text-secondary: #c3c2b7; --text-muted: #898781;
    --grid: #2c2c2a; --axis: #383835; --border: rgba(255,255,255,0.10);
    --series-1: #3987e5; --series-2: #d95926;
    --seq-1: #0d366b; --seq-2: #184f95; --seq-3: #256abf; --seq-4: #3987e5;
    --seq-5: #6da7ec; --seq-6: #9ec5f4; --seq-7: #cde2fb;
  }
}
:root[data-theme="dark"] .viz-root {
  color-scheme: dark;
  --surface-1: #1a1a19; --surface-2: #2c2c2a; --page: #0d0d0d;
  --text-primary: #f0efec; --text-secondary: #c3c2b7; --text-muted: #898781;
  --grid: #2c2c2a; --axis: #383835; --border: rgba(255,255,255,0.10);
  --series-1: #3987e5; --series-2: #d95926;
  --seq-1: #0d366b; --seq-2: #184f95; --seq-3: #256abf; --seq-4: #3987e5;
  --seq-5: #6da7ec; --seq-6: #9ec5f4; --seq-7: #cde2fb;
}
.viz-card { background: var(--surface-1); border: 1px solid var(--border); border-radius: 12px;
  padding: 20px 20px 12px; margin: 0 0 16px; }
.viz-card h3 { margin: 0; font-size: 16px; font-weight: 600; }
.viz-card .viz-sub { margin: 4px 0 12px; font-size: 13px; color: var(--text-secondary); }
.viz-card svg { display: block; width: 100%; height: auto; overflow: visible; }
.viz-card svg text { font-family: inherit; }
.viz-legend { display: flex; flex-wrap: wrap; gap: 16px; margin: 0 0 8px; font-size: 13px; color: var(--text-secondary); }
.viz-legend span { display: inline-flex; align-items: center; gap: 6px; }
.viz-legend i { width: 10px; height: 10px; border-radius: 2px; display: inline-block; }
.viz-scale { display: flex; align-items: center; gap: 4px; font-size: 12px; color: var(--text-muted); margin-top: 8px; }
.viz-scale i { width: 18px; height: 10px; border-radius: 2px; display: inline-block; }
.viz-mark { cursor: default; outline: none; }
.viz-mark:hover, .viz-mark:focus { filter: brightness(1.12); }
.viz-table { margin-top: 8px; font-size: 13px; color: var(--text-secondary); }
.viz-table summary { cursor: pointer; color: var(--text-muted); }
.viz-table table { border-collapse: collapse; margin-top: 8px; width: 100%; }
.viz-table th, .viz-table td { text-align: left; padding: 4px 8px; border-bottom: 1px solid var(--grid); }
.viz-table td.num, .viz-table th.num { text-align: right; font-variant-numeric: tabular-nums; }
.viz-tiles { display: grid; grid-template-columns: repeat(auto-fit, minmax(140px, 1fr)); gap: 12px; margin: 0 0 16px; }
.viz-tile { background: var(--surface-1); border: 1px solid var(--border); border-radius: 12px; padding: 14px 16px; }
.viz-tile .label { font-size: 13px; color: var(--text-secondary); }
.viz-tile .value { font-size: 26px; font-weight: 600; margin-top: 4px; }
.viz-tile .note { font-size: 12px; color: var(--text-muted); margin-top: 2px; }
.viz-tip { position: fixed; pointer-events: none; z-index: 10; background: var(--surface-1); color: var(--text-primary);
  border: 1px solid var(--border); border-radius: 8px; padding: 6px 10px; font-size: 13px;
  box-shadow: 0 4px 16px rgba(0,0,0,0.12); display: none; max-width: 260px; }
.viz-tip b { display: block; font-size: 15px; }
.viz-tip span { color: var(--text-secondary); }
"""

# 嵌进固定浅色主题的界面时用：去掉跟随系统的深色配色，避免图表变深而页面是浅色
CSS_LIGHT = CSS[: CSS.index("@media (prefers-color-scheme: dark)")] + CSS[CSS.index(".viz-card {") :]

# 悬停提示：读取 data-tip-value / data-tip-label，用 textContent 写入（不拼 HTML）
JS = """
(function () {
  const tip = document.createElement('div');
  tip.className = 'viz-tip';
  const v = document.createElement('b'), l = document.createElement('span');
  tip.append(v, l);
  document.body.appendChild(tip);
  document.querySelectorAll('.viz-mark title').forEach(t => t.remove());
  function show(el, x, y) {
    v.textContent = el.dataset.tipValue || '';
    l.textContent = el.dataset.tipLabel || '';
    tip.style.display = 'block';
    const r = tip.getBoundingClientRect();
    tip.style.left = Math.min(x + 12, window.innerWidth - r.width - 8) + 'px';
    tip.style.top = Math.max(8, y - r.height - 12) + 'px';
  }
  document.querySelectorAll('.viz-mark').forEach(el => {
    el.addEventListener('pointermove', e => show(el, e.clientX, e.clientY));
    el.addEventListener('pointerleave', () => { tip.style.display = 'none'; });
    el.addEventListener('focus', () => { const r = el.getBoundingClientRect(); show(el, r.right, r.top); });
    el.addEventListener('blur', () => { tip.style.display = 'none'; });
  });
})();
"""

_e = html.escape


def compact(n: float) -> str:
    """1,284 / 12.9K。"""
    n = float(n)
    if abs(n) >= 10_000:
        return f"{n / 1000:.1f}K".replace(".0K", "K")
    return f"{n:,.0f}" if n == int(n) else f"{n:,.1f}"


def nice_scale(vmax: float, max_ticks: int = 6) -> tuple[float, float, int]:
    """整齐的坐标轴：返回 (轴最大值, 步长, 格数)，步长取 1/2/2.5/5 × 10^n，格数不超过 max_ticks。"""
    if vmax <= 0:
        return 1, 1, 1
    mag = 10 ** math.floor(math.log10(vmax / max_ticks)) if vmax >= max_ticks else 1
    for m in (1, 2, 2.5, 5, 10, 20, 25, 50):
        step = m * mag
        if step != int(step):
            continue
        n = math.ceil(vmax / step)
        if n <= max_ticks:
            return step * n, step, n
    return vmax, vmax, 1


def _truncate(s: str, n: int) -> str:
    return s if len(s) <= n else s[: n - 1] + "…"


def _mark_attrs(value: str, label: str) -> tuple[str, str]:
    # <title> 是没有 JS 时的兜底提示；有 JS 时会被移除，改用统一的悬停框
    return (f'class="viz-mark" tabindex="0" data-tip-value="{_e(value)}" data-tip-label="{_e(label)}"',
            f"<title>{_e(label)}：{_e(value)}</title>")


def _hbar_path(x: float, y: float, w: float, h: float) -> str:
    """横条：左端（基线）直角，右端（数据端）4px 圆角。"""
    r = min(4, w / 2, h / 2)
    if w <= 0:
        return ""
    return (f"M{x:.1f},{y:.1f} h{w - r:.1f} a{r},{r} 0 0 1 {r},{r} v{h - 2 * r:.1f} "
            f"a{r},{r} 0 0 1 -{r},{r} h-{w - r:.1f} z")


def _col_path(x: float, y: float, w: float, h: float, round_top: bool) -> str:
    """柱子：底部直角；只有最上面一段顶端 4px 圆角。"""
    if h <= 0:
        return ""
    r = min(4, w / 2, h) if round_top else 0
    return (f"M{x:.1f},{y + h:.1f} v-{h - r:.1f} a{r},{r} 0 0 1 {r},-{r} h{w - 2 * r:.1f} "
            f"a{r},{r} 0 0 1 {r},{r} v{h - r:.1f} z")


def _table(headers: Sequence[str], rows: Sequence[Sequence], numeric: set[int]) -> str:
    th = "".join(f'<th class="{"num" if i in numeric else ""}">{_e(h)}</th>' for i, h in enumerate(headers))
    body = "".join(
        "<tr>" + "".join(f'<td class="{"num" if i in numeric else ""}">{_e(str(c))}</td>' for i, c in enumerate(r))
        + "</tr>"
        for r in rows
    )
    return f'<details class="viz-table"><summary>查看数据表</summary><table><tr>{th}</tr>{body}</table></details>'


def _card(title: str, subtitle: str | None, inner: str) -> str:
    sub = f'<p class="viz-sub">{_e(subtitle)}</p>' if subtitle else ""
    return f'<figure class="viz-card"><h3>{_e(title)}</h3>{sub}{inner}</figure>'


def _legend(names: Sequence[str]) -> str:
    items = "".join(f'<span><i style="background:var(--series-{i})"></i>{_e(n)}</span>' for i, n in enumerate(names, 1))
    return f'<div class="viz-legend">{items}</div>'


def stat_tiles(tiles: Sequence[tuple[str, str, str | None]]) -> str:
    """KPI 一行：(标签, 数值, 备注)。"""
    cells = "".join(
        f'<div class="viz-tile"><div class="label">{_e(label)}</div><div class="value">{_e(value)}</div>'
        + (f'<div class="note">{_e(note)}</div>' if note else "") + "</div>"
        for label, value, note in tiles
    )
    return f'<div class="viz-tiles">{cells}</div>'


def hbar(title: str, items: Sequence[tuple[str, float]], *, subtitle: str | None = None,
         unit: str = "", fmt: Callable[[float], str] = compact, label_chars: int = 9) -> str:
    """单系列横向条形图（排行榜）：同一颜色，数值标在条形末端。"""
    if not items:
        return _card(title, subtitle, '<p class="viz-sub">暂无数据</p>')
    left, right, row, bar = 150, 70, 30, 16
    plot = W - left - right
    top = max(v for _, v in items) or 1
    height = row * len(items) + 4
    parts = [f'<svg viewBox="0 0 {W} {height}" role="img" aria-label="{_e(title)}">']
    parts.append(f'<line x1="{left}" y1="0" x2="{left}" y2="{height - 4}" stroke="var(--axis)" stroke-width="1"/>')
    for i, (label, value) in enumerate(items):
        y = i * row + (row - bar) / 2
        w = max(plot * value / top, 1.5)
        attrs, ttl = _mark_attrs(f"{fmt(value)}{unit}", label)
        parts.append(f'<text x="{left - 10}" y="{y + bar / 2}" text-anchor="end" dominant-baseline="central" '
                     f'font-size="13" fill="var(--text-secondary)">{_e(_truncate(label, label_chars))}</text>')
        parts.append(f'<path d="{_hbar_path(left, y, w, bar)}" fill="var(--series-1)" {attrs}>{ttl}</path>')
        parts.append(f'<text x="{left + w + 6}" y="{y + bar / 2}" dominant-baseline="central" font-size="12" '
                     f'fill="var(--text-secondary)">{_e(fmt(value))}</text>')
    parts.append("</svg>")
    table = _table(["名称", f"数值{unit and '（' + unit + '）'}"], [(n, fmt(v)) for n, v in items], {1})
    return _card(title, subtitle, "".join(parts) + table)


def grouped_hbar(title: str, categories: Sequence[str], series: Sequence[tuple[str, Sequence[float]]], *,
                 subtitle: str | None = None, label_chars: int = 7) -> str:
    """多系列（最多 2 个）分组横向条形图：带图例，数值看坐标轴、悬停和数据表。"""
    if not categories:
        return _card(title, subtitle, '<p class="viz-sub">暂无数据</p>')
    n = len(series)
    left, right, bar, gap, pad = 120, 24, 10, 2, 10
    row = n * bar + (n - 1) * gap + pad * 2
    plot = W - left - right
    top, step, ticks = nice_scale(max(max(vals) for _, vals in series))
    height = row * len(categories) + 22
    parts = [f'<svg viewBox="0 0 {W} {height}" role="img" aria-label="{_e(title)}">']
    for k in range(ticks + 1):  # 细网格线 + 刻度
        x = left + plot * k / ticks
        parts.append(f'<line x1="{x:.1f}" y1="0" x2="{x:.1f}" y2="{height - 22}" stroke="var(--grid)" stroke-width="1"/>')
        parts.append(f'<text x="{x:.1f}" y="{height - 6}" text-anchor="middle" font-size="11" '
                     f'fill="var(--text-muted)">{_e(compact(step * k))}</text>')
    parts.append(f'<line x1="{left}" y1="0" x2="{left}" y2="{height - 22}" stroke="var(--axis)" stroke-width="1"/>')
    for i, cat in enumerate(categories):
        y0 = i * row + pad
        parts.append(f'<text x="{left - 10}" y="{y0 + (row - 2 * pad) / 2}" text-anchor="end" '
                     f'dominant-baseline="central" font-size="13" fill="var(--text-secondary)">'
                     f'{_e(_truncate(cat, label_chars))}</text>')
        for j, (name, vals) in enumerate(series):
            v = vals[i]
            if v <= 0:
                continue
            y = y0 + j * (bar + gap)
            attrs, ttl = _mark_attrs(compact(v), f"{cat} · {name}")
            parts.append(f'<path d="{_hbar_path(left, y, max(plot * v / top, 1.5), bar)}" '
                         f'fill="var(--series-{j + 1})" {attrs}>{ttl}</path>')
    parts.append("</svg>")
    rows = [(cat, *(compact(vals[i]) for _, vals in series)) for i, cat in enumerate(categories)]
    table = _table(["类别", *(name for name, _ in series)], rows, set(range(1, n + 1)))
    return _card(title, subtitle, _legend([name for name, _ in series]) + "".join(parts) + table)


def stacked_columns(title: str, x_labels: Sequence[str], series: Sequence[tuple[str, Sequence[float]]], *,
                    subtitle: str | None = None) -> str:
    """堆叠柱状图（按月趋势）：段与段之间 2px 背景色间隙，只标注最高的一根。"""
    if not x_labels:
        return _card(title, subtitle, '<p class="viz-sub">暂无数据</p>')
    left, right, top_pad, bottom, plot_h = 44, 8, 18, 24, 200
    plot_w = W - left - right
    totals = [sum(vals[i] for _, vals in series) for i in range(len(x_labels))]
    top, step, ticks = nice_scale(max(totals))
    slot = plot_w / len(x_labels)
    col = min(24, slot * 0.6)
    height = top_pad + plot_h + bottom
    parts = [f'<svg viewBox="0 0 {W} {height}" role="img" aria-label="{_e(title)}">']
    for k in range(ticks + 1):
        y = top_pad + plot_h - plot_h * k / ticks
        parts.append(f'<line x1="{left}" y1="{y:.1f}" x2="{W - right}" y2="{y:.1f}" '
                     f'stroke="var({"--axis" if k == 0 else "--grid"})" stroke-width="1"/>')
        parts.append(f'<text x="{left - 6}" y="{y:.1f}" text-anchor="end" dominant-baseline="central" '
                     f'font-size="11" fill="var(--text-muted)">{_e(compact(step * k))}</text>')
    peak = max(range(len(totals)), key=lambda i: totals[i])
    label_every = max(1, math.ceil(len(x_labels) / 12))
    for i, xl in enumerate(x_labels):
        x = left + slot * i + (slot - col) / 2
        base = top_pad + plot_h
        filled = [(j, vals[i]) for j, (_, vals) in enumerate(series) if vals[i] > 0]
        for idx, (j, v) in enumerate(filled):
            h = plot_h * v / top
            is_top = idx == len(filled) - 1
            gap = 0 if is_top else 2  # 段与段之间留 2px，间隙在下面一段的顶上
            attrs, ttl = _mark_attrs(compact(v), f"{xl} · {series[j][0]}")
            parts.append(f'<path d="{_col_path(x, base - h + gap, col, max(h - gap, 0.5), is_top)}" '
                         f'fill="var(--series-{j + 1})" {attrs}>{ttl}</path>')
            base -= h
        if i % label_every == 0:
            parts.append(f'<text x="{x + col / 2:.1f}" y="{top_pad + plot_h + 16}" text-anchor="middle" '
                         f'font-size="11" fill="var(--text-muted)">{_e(xl)}</text>')
        if i == peak:
            parts.append(f'<text x="{x + col / 2:.1f}" y="{base - 6:.1f}" text-anchor="middle" font-size="12" '
                         f'font-weight="600" fill="var(--text-primary)">{_e(compact(totals[i]))}</text>')
    parts.append("</svg>")
    rows = [(xl, *(compact(vals[i]) for _, vals in series), compact(totals[i])) for i, xl in enumerate(x_labels)]
    table = _table(["时间", *(n for n, _ in series), "合计"], rows, set(range(1, len(series) + 2)))
    return _card(title, subtitle, _legend([n for n, _ in series]) + "".join(parts) + table)


def heatmap(title: str, rows: Sequence[str], cols: Sequence[str], matrix: Sequence[Sequence[float]], *,
            subtitle: str | None = None, unit: str = "条") -> str:
    """热力图：单一蓝色 7 档（按平方根分档），0 用浅灰；带色阶图例。"""
    left, top_pad, cell_h, gap = 44, 4, 22, 2
    cell_w = (W - left - 4) / len(cols)
    peak = max((v for r in matrix for v in r), default=0) or 1
    height = top_pad + len(rows) * cell_h + 20
    parts = [f'<svg viewBox="0 0 {W} {height}" role="img" aria-label="{_e(title)}">']
    for i, rl in enumerate(rows):
        y = top_pad + i * cell_h
        parts.append(f'<text x="{left - 8}" y="{y + (cell_h - gap) / 2}" text-anchor="end" dominant-baseline="central" '
                     f'font-size="12" fill="var(--text-secondary)">{_e(rl)}</text>')
        for j, cl in enumerate(cols):
            v = matrix[i][j]
            # 平方根分档：聊天时间往往集中在少数时段，线性分档会让其它格子几乎一样浅
            level = 0 if v <= 0 else min(7, 1 + int(6 * math.sqrt(v / peak)))
            fill = "var(--surface-2)" if level == 0 else f"var(--seq-{level})"
            attrs, ttl = _mark_attrs(f"{compact(v)} {unit}", f"{rl} {cl}")
            parts.append(f'<rect x="{left + j * cell_w:.1f}" y="{y}" width="{cell_w - gap:.1f}" height="{cell_h - gap}" '
                         f'rx="3" fill="{fill}" {attrs}>{ttl}</rect>')
    for j, cl in enumerate(cols):
        if j % 3 == 0:
            parts.append(f'<text x="{left + j * cell_w + (cell_w - gap) / 2:.1f}" y="{height - 4}" text-anchor="middle" '
                         f'font-size="11" fill="var(--text-muted)">{_e(cl)}</text>')
    parts.append("</svg>")
    scale = ('<div class="viz-scale">少<i style="background:var(--surface-2)"></i>'
             + "".join(f'<i style="background:var(--seq-{k})"></i>' for k in range(1, 8)) + "多</div>")
    table = _table(["", *cols], [(rl, *(int(v) for v in matrix[i])) for i, rl in enumerate(rows)],
                   set(range(1, len(cols) + 1)))
    return _card(title, subtitle, "".join(parts) + scale + table)


def page(title: str, body: str) -> str:
    """独立 HTML 页面（年度报告用）。"""
    return f"""<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{_e(title)}</title>
<style>
{CSS}
html, body {{ margin: 0; }}
body.viz-root {{ background: var(--page); }}
.wrap {{ max-width: 780px; margin: 0 auto; padding: 32px 16px 48px; }}
.hero {{ font-size: 56px; font-weight: 700; line-height: 1.1; margin: 8px 0 4px; }}
h1 {{ font-size: 24px; margin: 0; }} h2 {{ font-size: 18px; margin: 32px 0 12px; }}
.muted {{ color: var(--text-secondary); font-size: 14px; }}
.prose {{ background: var(--surface-1); border: 1px solid var(--border); border-radius: 12px; padding: 16px 20px;
  line-height: 1.8; font-size: 15px; margin-bottom: 16px; }}
.prose p {{ margin: 0 0 10px; }} .prose p:last-child {{ margin-bottom: 0; }}
.facts {{ display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: 12px; margin-bottom: 16px; }}
.fact {{ background: var(--surface-1); border: 1px solid var(--border); border-radius: 12px; padding: 14px 16px; font-size: 14px;
  color: var(--text-secondary); }}
.fact b {{ display: block; color: var(--text-primary); font-size: 18px; margin-bottom: 2px; }}
.chips {{ display: flex; flex-wrap: wrap; gap: 8px; }}
.chips span {{ background: var(--surface-2); border-radius: 999px; padding: 4px 12px; font-size: 14px; }}
.chips small {{ color: var(--text-muted); margin-left: 4px; }}
footer {{ margin-top: 32px; font-size: 12px; color: var(--text-muted); }}
</style></head>
<body class="viz-root"><div class="wrap">{body}</div><script>{JS}</script></body></html>"""
