//! 离线独立 SVG/HTML 图表组件（复用原 `core/charts.py` 通过色弱校验的蓝橙色板与深浅主题）。

use std::fmt::Write;

const W: f64 = 720.0;

pub const CSS: &str = r#"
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
"#;

pub const JS: &str = r#"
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
"#;

pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn fmt_int(n: i64) -> String {
    let neg = n < 0;
    let s = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if neg {
        out.push('-');
    }
    out.chars().rev().collect()
}

pub fn compact(n: f64) -> String {
    if n.abs() >= 10_000.0 {
        return format!("{:.1}K", n / 1000.0).replace(".0K", "K");
    }
    if (n - n.trunc()).abs() < f64::EPSILON {
        fmt_int(n as i64)
    } else {
        format!("{:.1}", n)
    }
}

fn nice_scale(vmax: f64, max_ticks: usize) -> (f64, f64, usize) {
    if vmax <= 0.0 {
        return (1.0, 1.0, 1);
    }
    let mag = if vmax >= max_ticks as f64 {
        10f64.powf((vmax / max_ticks as f64).log10().floor())
    } else {
        1.0
    };
    for m in [1.0, 2.0, 2.5, 5.0, 10.0, 20.0, 25.0, 50.0] {
        let step = m * mag;
        if (step - step.trunc()).abs() > f64::EPSILON {
            continue;
        }
        let n = (vmax / step).ceil() as usize;
        if n <= max_ticks && n > 0 {
            return (step * n as f64, step, n);
        }
    }
    (vmax, vmax, 1)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars || max_chars == 0 {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max_chars - 1).collect::<String>())
    }
}

fn mark_attrs(value: &str, label: &str) -> (String, String) {
    (
        format!(
            r#"class="viz-mark" tabindex="0" data-tip-value="{}" data-tip-label="{}""#,
            escape_html(value),
            escape_html(label)
        ),
        format!("<title>{}：{}</title>", escape_html(label), escape_html(value)),
    )
}

fn hbar_path(x: f64, y: f64, w: f64, h: f64) -> String {
    if w <= 0.0 {
        return String::new();
    }
    let r = 4.0f64.min(w / 2.0).min(h / 2.0);
    format!(
        "M{x:.1},{y:.1} h{:.1} a{r},{r} 0 0 1 {r},{r} v{:.1} a{r},{r} 0 0 1 -{r},{r} h-{:.1} z",
        w - r,
        h - 2.0 * r,
        w - r
    )
}

fn col_path(x: f64, y: f64, w: f64, h: f64, round_top: bool) -> String {
    if h <= 0.0 {
        return String::new();
    }
    let r = if round_top {
        4.0f64.min(w / 2.0).min(h)
    } else {
        0.0
    };
    format!(
        "M{x:.1},{:.1} v-{:.1} a{r},{r} 0 0 1 {r},-{r} h{:.1} a{r},{r} 0 0 1 {r},{r} v{:.1} z",
        y + h,
        h - r,
        w - 2.0 * r,
        h - r
    )
}

fn card(title: &str, subtitle: Option<&str>, inner: &str) -> String {
    let sub = subtitle
        .map(|s| format!(r#"<p class="viz-sub">{}</p>"#, escape_html(s)))
        .unwrap_or_default();
    format!(
        r#"<figure class="viz-card"><h3>{}</h3>{}{}</figure>"#,
        escape_html(title),
        sub,
        inner
    )
}

fn legend(names: &[&str]) -> String {
    let mut out = String::from(r#"<div class="viz-legend">"#);
    for (i, n) in names.iter().enumerate() {
        let _ = write!(
            out,
            r#"<span><i style="background:var(--series-{})"></i>{}</span>"#,
            i + 1,
            escape_html(n)
        );
    }
    out.push_str("</div>");
    out
}

pub fn stat_tiles(tiles: &[(&str, String, Option<String>)]) -> String {
    let mut out = String::from(r#"<div class="viz-tiles">"#);
    for (label, value, note) in tiles {
        let _ = write!(
            out,
            r#"<div class="viz-tile"><div class="label">{}</div><div class="value">{}</div>"#,
            escape_html(label),
            escape_html(value)
        );
        if let Some(n) = note {
            let _ = write!(out, r#"<div class="note">{}</div>"#, escape_html(n));
        }
        out.push_str("</div>");
    }
    out.push_str("</div>");
    out
}

pub fn hbar(
    title: &str,
    items: &[(String, f64)],
    subtitle: Option<&str>,
    unit: &str,
    label_chars: usize,
) -> String {
    if items.is_empty() {
        return card(title, subtitle, r#"<p class="viz-sub">暂无数据</p>"#);
    }
    let (left, right, row, bar) = (150.0, 70.0, 30.0, 16.0);
    let plot = W - left - right;
    let top = items
        .iter()
        .map(|(_, v)| *v)
        .fold(0.0f64, f64::max)
        .max(1.0);
    let height = row * items.len() as f64 + 4.0;
    let mut svg = format!(
        r#"<svg viewBox="0 0 {W} {height}" role="img" aria-label="{}"><line x1="{left}" y1="0" x2="{left}" y2="{}" stroke="var(--axis)" stroke-width="1"/>"#,
        escape_html(title),
        height - 4.0
    );
    for (i, (label, value)) in items.iter().enumerate() {
        let y = i as f64 * row + (row - bar) / 2.0;
        let w = (plot * value / top).max(1.5);
        let (attrs, ttl) = mark_attrs(&format!("{}{}", compact(*value), unit), label);
        let _ = write!(
            svg,
            r#"<text x="{}" y="{}" text-anchor="end" dominant-baseline="central" font-size="13" fill="var(--text-secondary)">{}</text>"#,
            left - 10.0,
            y + bar / 2.0,
            escape_html(&truncate_chars(label, label_chars))
        );
        let _ = write!(
            svg,
            r#"<path d="{}" fill="var(--series-1)" {}>{}</path>"#,
            hbar_path(left, y, w, bar),
            attrs,
            ttl
        );
        let _ = write!(
            svg,
            r#"<text x="{}" y="{}" dominant-baseline="central" font-size="12" fill="var(--text-secondary)">{}</text>"#,
            left + w + 6.0,
            y + bar / 2.0,
            escape_html(&compact(*value))
        );
    }
    svg.push_str("</svg>");
    card(title, subtitle, &svg)
}

pub fn grouped_hbar(
    title: &str,
    categories: &[String],
    series: &[(&str, Vec<f64>)],
    subtitle: Option<&str>,
    label_chars: usize,
) -> String {
    if categories.is_empty() || series.is_empty() {
        return card(title, subtitle, r#"<p class="viz-sub">暂无数据</p>"#);
    }
    let n = series.len() as f64;
    let (left, right, bar, gap, pad) = (120.0, 24.0, 10.0, 2.0, 10.0);
    let row = n * bar + (n - 1.0) * gap + pad * 2.0;
    let plot = W - left - right;
    let vmax = series
        .iter()
        .flat_map(|(_, vals)| vals.iter().copied())
        .fold(0.0f64, f64::max);
    let (top, step, ticks) = nice_scale(vmax, 6);
    let height = row * categories.len() as f64 + 22.0;
    let mut svg = format!(
        r#"<svg viewBox="0 0 {W} {height}" role="img" aria-label="{}">"#,
        escape_html(title)
    );
    for k in 0..=ticks {
        let x = left + plot * k as f64 / ticks as f64;
        let _ = write!(
            svg,
            r#"<line x1="{x:.1}" y1="0" x2="{x:.1}" y2="{}" stroke="var(--grid)" stroke-width="1"/>"#,
            height - 22.0
        );
        let _ = write!(
            svg,
            r#"<text x="{x:.1}" y="{}" text-anchor="middle" font-size="11" fill="var(--text-muted)">{}</text>"#,
            height - 6.0,
            escape_html(&compact(step * k as f64))
        );
    }
    let _ = write!(
        svg,
        r#"<line x1="{left}" y1="0" x2="{left}" y2="{}" stroke="var(--axis)" stroke-width="1"/>"#,
        height - 22.0
    );
    for (i, cat) in categories.iter().enumerate() {
        let y0 = i as f64 * row + pad;
        let _ = write!(
            svg,
            r#"<text x="{}" y="{}" text-anchor="end" dominant-baseline="central" font-size="13" fill="var(--text-secondary)">{}</text>"#,
            left - 10.0,
            y0 + (row - 2.0 * pad) / 2.0,
            escape_html(&truncate_chars(cat, label_chars))
        );
        for (j, (name, vals)) in series.iter().enumerate() {
            let v = vals.get(i).copied().unwrap_or(0.0);
            if v <= 0.0 {
                continue;
            }
            let y = y0 + j as f64 * (bar + gap);
            let (attrs, ttl) = mark_attrs(&compact(v), &format!("{} · {}", cat, name));
            let _ = write!(
                svg,
                r#"<path d="{}" fill="var(--series-{})" {}>{}</path>"#,
                hbar_path(left, y, (plot * v / top).max(1.5), bar),
                j + 1,
                attrs,
                ttl
            );
        }
    }
    svg.push_str("</svg>");
    let names: Vec<&str> = series.iter().map(|(n, _)| *n).collect();
    card(title, subtitle, &format!("{}{}", legend(&names), svg))
}

pub fn stacked_columns(
    title: &str,
    x_labels: &[String],
    series: &[(&str, Vec<f64>)],
    subtitle: Option<&str>,
) -> String {
    if x_labels.is_empty() || series.is_empty() {
        return card(title, subtitle, r#"<p class="viz-sub">暂无数据</p>"#);
    }
    let (left, right, top_pad, bottom, plot_h) = (44.0, 8.0, 18.0, 24.0, 200.0);
    let plot_w = W - left - right;
    let totals: Vec<f64> = (0..x_labels.len())
        .map(|i| series.iter().map(|(_, v)| v.get(i).copied().unwrap_or(0.0)).sum())
        .collect();
    let vmax = totals.iter().copied().fold(0.0f64, f64::max);
    let (top, step, ticks) = nice_scale(vmax, 6);
    let slot = plot_w / x_labels.len() as f64;
    let col = 24.0f64.min(slot * 0.6);
    let height = top_pad + plot_h + bottom;
    let mut svg = format!(
        r#"<svg viewBox="0 0 {W} {height}" role="img" aria-label="{}">"#,
        escape_html(title)
    );
    for k in 0..=ticks {
        let y = top_pad + plot_h - plot_h * k as f64 / ticks as f64;
        let stroke = if k == 0 { "--axis" } else { "--grid" };
        let _ = write!(
            svg,
            r#"<line x1="{left}" y1="{y:.1}" x2="{}" y2="{y:.1}" stroke="var({stroke})" stroke-width="1"/>"#,
            W - right
        );
        let _ = write!(
            svg,
            r#"<text x="{}" y="{y:.1}" text-anchor="end" dominant-baseline="central" font-size="11" fill="var(--text-muted)">{}</text>"#,
            left - 6.0,
            escape_html(&compact(step * k as f64))
        );
    }
    let peak = totals
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, _)| i)
        .unwrap_or(0);
    let label_every = x_labels.len().div_ceil(12).max(1);
    for (i, xl) in x_labels.iter().enumerate() {
        let x = left + slot * i as f64 + (slot - col) / 2.0;
        let mut base = top_pad + plot_h;
        let filled: Vec<(usize, f64)> = series
            .iter()
            .enumerate()
            .filter_map(|(j, (_, vals))| {
                let v = vals.get(i).copied().unwrap_or(0.0);
                if v > 0.0 {
                    Some((j, v))
                } else {
                    None
                }
            })
            .collect();
        for (idx, (j, v)) in filled.iter().enumerate() {
            let h = plot_h * v / top;
            let is_top = idx == filled.len() - 1;
            let gap = if is_top { 0.0 } else { 2.0 };
            let (attrs, ttl) = mark_attrs(&compact(*v), &format!("{} · {}", xl, series[*j].0));
            let _ = write!(
                svg,
                r#"<path d="{}" fill="var(--series-{})" {}>{}</path>"#,
                col_path(x, base - h + gap, col, (h - gap).max(0.5), is_top),
                j + 1,
                attrs,
                ttl
            );
            base -= h;
        }
        if i % label_every == 0 {
            let _ = write!(
                svg,
                r#"<text x="{:.1}" y="{}" text-anchor="middle" font-size="11" fill="var(--text-muted)">{}</text>"#,
                x + col / 2.0,
                top_pad + plot_h + 16.0,
                escape_html(xl)
            );
        }
        if i == peak && totals[i] > 0.0 {
            let _ = write!(
                svg,
                r#"<text x="{:.1}" y="{:.1}" text-anchor="middle" font-size="12" font-weight="600" fill="var(--text-primary)">{}</text>"#,
                x + col / 2.0,
                base - 6.0,
                escape_html(&compact(totals[i]))
            );
        }
    }
    svg.push_str("</svg>");
    let names: Vec<&str> = series.iter().map(|(n, _)| *n).collect();
    card(title, subtitle, &format!("{}{}", legend(&names), svg))
}

pub fn heatmap(
    title: &str,
    rows: &[&str],
    cols: &[String],
    matrix: &[Vec<i64>],
    subtitle: Option<&str>,
    unit: &str,
) -> String {
    let (left, top_pad, cell_h, gap) = (44.0, 4.0, 22.0, 2.0);
    let cell_w = (W - left - 4.0) / cols.len().max(1) as f64;
    let peak = matrix
        .iter()
        .flat_map(|r| r.iter().copied())
        .max()
        .unwrap_or(0)
        .max(1) as f64;
    let height = top_pad + rows.len() as f64 * cell_h + 20.0;
    let mut svg = format!(
        r#"<svg viewBox="0 0 {W} {height}" role="img" aria-label="{}">"#,
        escape_html(title)
    );
    for (i, rl) in rows.iter().enumerate() {
        let y = top_pad + i as f64 * cell_h;
        let _ = write!(
            svg,
            r#"<text x="{}" y="{}" text-anchor="end" dominant-baseline="central" font-size="12" fill="var(--text-secondary)">{}</text>"#,
            left - 8.0,
            y + (cell_h - gap) / 2.0,
            escape_html(rl)
        );
        for (j, cl) in cols.iter().enumerate() {
            let v = matrix.get(i).and_then(|r| r.get(j)).copied().unwrap_or(0) as f64;
            let level = if v <= 0.0 {
                0
            } else {
                (1 + (6.0 * (v / peak).sqrt()) as usize).min(7)
            };
            let fill = if level == 0 {
                "var(--surface-2)".to_string()
            } else {
                format!("var(--seq-{})", level)
            };
            let (attrs, ttl) = mark_attrs(&format!("{} {}", compact(v), unit), &format!("{} {}", rl, cl));
            let _ = write!(
                svg,
                r#"<rect x="{:.1}" y="{y}" width="{:.1}" height="{}" rx="3" fill="{fill}" {}>{}</rect>"#,
                left + j as f64 * cell_w,
                cell_w - gap,
                cell_h - gap,
                attrs,
                ttl
            );
        }
    }
    for (j, cl) in cols.iter().enumerate() {
        if j % 3 == 0 {
            let _ = write!(
                svg,
                r#"<text x="{:.1}" y="{}" text-anchor="middle" font-size="11" fill="var(--text-muted)">{}</text>"#,
                left + j as f64 * cell_w + (cell_w - gap) / 2.0,
                height - 4.0,
                escape_html(cl)
            );
        }
    }
    svg.push_str("</svg>");
    let mut scale = String::from(r#"<div class="viz-scale">少<i style="background:var(--surface-2)"></i>"#);
    for k in 1..=7 {
        let _ = write!(scale, r#"<i style="background:var(--seq-{k})"></i>"#);
    }
    scale.push_str("多</div>");
    card(title, subtitle, &format!("{}{}", svg, scale))
}

pub fn page(title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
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
<body class="viz-root"><div class="wrap">{body}</div><script>{JS}</script></body></html>"#,
        title = escape_html(title)
    )
}
