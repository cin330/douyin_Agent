import type { StoryCard } from '../story'
import { drawTextWithEmojis, hasDouyinEmoji } from '../utils/douyinEmoji'
export const sizes = {
  '9:16': [1080, 1920],
  '1:1': [1080, 1080],
  '3:4': [1080, 1440],
  '16:9': [1920, 1080],
} as const
export const themes = { aurora: '弥散极光', ticket: '年终票据', film: '夜读胶片' }
export type Theme = keyof typeof themes
export type Ratio = keyof typeof sizes
type Brush = CanvasRenderingContext2D
const clamp = (x: number) => Math.min(1, Math.max(0, x))
const ease = (x: number) => 1 - (1 - clamp(x)) ** 3
const inks = [
  ['#3b52bd', '#b9d8ff', '#b7f8df'],
  ['#643da7', '#b9baff', '#ffd9cf'],
  ['#a53f5d', '#ffb4ab', '#ffe59b'],
  ['#156861', '#84ddd7', '#ffe6bd'],
  ['#ab4c24', '#ffbe84', '#ffc7da'],
  ['#574bad', '#cbb7ff', '#ffe3d3'],
]
function rect(c: Brush, x: number, y: number, w: number, h: number, r: number, color: string) {
  c.fillStyle = color
  c.beginPath()
  c.roundRect(x, y, w, h, r)
  c.fill()
}
function text(
  c: Brush,
  str: string,
  x: number,
  y: number,
  size: number,
  color: string,
  max: number,
  weight = 600,
) {
  c.font = weight + ' ' + size + 'px "Microsoft YaHei","PingFang SC",sans-serif'
  c.fillStyle = color
  if (hasDouyinEmoji(str)) {
    drawTextWithEmojis(c, str, x, y, Math.round(size * 1.2), max)
    return
  }
  if (c.measureText(str).width > max) {
    const scaled = Math.max(size * 0.68, (size * max) / c.measureText(str).width)
    c.font = weight + ' ' + scaled + 'px "Microsoft YaHei","PingFang SC",sans-serif'
    let short = str
    while (short.length > 1 && c.measureText(short + '…').width > max) short = short.slice(0, -1)
    if (c.measureText(str).width > max) str = short + '…'
  }
  c.fillText(str, x, y, max)
}
function backdrop(c: Brush, theme: Theme, w: number, h: number, t: number, index: number) {
  const [, a, b] = inks[index % 6]
  c.fillStyle = theme === 'film' ? '#171823' : theme === 'ticket' ? '#fcf4df' : '#f8f8ff'
  c.fillRect(0, 0, w, h)
  if (theme === 'aurora') {
    for (const [i, shade] of [a, b, a].entries()) {
      const x = w * (i === 1 ? 0.87 : 0.15) + 125 * Math.cos(t * 0.8 + i * 4),
        y = h * (0.1 + i * 0.45) + 100 * Math.sin(t + i)
      const grad = c.createRadialGradient(x, y, 0, x, y, w * 0.72)
      grad.addColorStop(0, shade)
      grad.addColorStop(1, shade + '00')
      c.fillStyle = grad
      c.fillRect(0, 0, w, h)
    }
  } else if (theme === 'film') {
    for (let i = -1; i <= w / 70 + 1; i++) {
      const x = i * 70 + ((t * 42) % 70)
      for (const y of [26, h - 48]) rect(c, x, y, 38, 22, 4, '#f4debd55')
    }
    for (let i = 0; i < 86; i++) {
      c.fillStyle = '#f5eac42e'
      c.fillRect((i * 257 + t * 7) % w, (i * 391 + t * 11) % h, 2 + (i % 4), 2 + (i % 4))
    }
  } else {
    c.strokeStyle = '#ae6a4466'
    c.lineWidth = 2
    c.setLineDash([10, 10])
    for (const y of [h * 0.16, h * 0.84]) {
      c.beginPath()
      c.moveTo(0, y)
      c.lineTo(w, y)
      c.stroke()
    }
    c.setLineDash([])
    for (let i = 0; i < 56; i++)
      rect(c, w - 320 + i * 4, h * 0.884, 1 + ((i * 31) % 3), 46, 0, '#472f23')
  }
}
function chapter(
  c: Brush,
  card: StoryCard,
  index: number,
  count: number,
  theme: Theme,
  w: number,
  h: number,
  t: number,
  p: number,
) {
  const film = theme === 'film',
    wide = w > h
  const ink = film ? '#faf3e8' : theme === 'ticket' ? '#392a22' : '#182538'
  const accent = film ? '#ffcf88' : theme === 'ticket' ? '#af421d' : inks[index % 6][0]
  const x = wide ? 140 : 86,
    max = wide ? 810 : w - 2 * x,
    inner = wide ? 790 : max
  const chartX = wide ? w - 140 - inner : x,
    chartY = wide ? h * 0.28 : h * 0.525,
    chartH = wide ? h * 0.43 : h * 0.285
  const phase = ease(p * 4)
  backdrop(c, theme, w, h, t, index)
  text(c, '栖语    /    拾光     ' + card.year, x, h * 0.113, 34, ink, w / 2, 700)
  const chapterNo = String(index + 1).padStart(2, '0')
  text(
    c,
    chapterNo + '   /   ' + String(count).padStart(2, '0'),
    w - x - 155,
    h * 0.113,
    30,
    accent,
    155,
  )
  c.save()
  c.globalAlpha = phase
  c.translate(0, 55 * (1 - phase))
  text(c, card.title, x, h * (wide ? 0.34 : 0.233), 43, accent, max)
  text(c, card.value, x - 4, h * (wide ? 0.48 : 0.342), card.value.length > 10 ? 72 : 107, ink, max, 800)
  const lines = card.note.split(/\s+\/\s+|，|；/).filter(Boolean)
  const lineY = h * (wide ? 0.57 : 0.413)
  const lineHeight = wide ? 52 : Math.min(52, h * 0.044)
  const notes = lines.length > 2 ? [lines[0], lines.slice(1).join(' · ')] : lines
  notes
    .slice(0, 2)
    .forEach((line, i) => text(c, line, x, lineY + i * lineHeight, wide ? 35 : 34, ink + 'da', max, 500))
  c.restore()
  c.save()
  c.translate(chartX, chartY)
  rect(c, 0, 0, inner, chartH, theme === 'ticket' ? 4 : 42, film ? '#ffffff0f' : '#ffffff91')
  const cw = inner - 96
  const rise = ease((p - 0.07) * 3.6)
  if (card.bars?.length) {
    const bars = card.bars,
      high = Math.max(...bars, 1)
    const stride = cw / bars.length
    bars.forEach((n, i) => {
      const bh = (((chartH - 146) * n) / high) * ease((p - 0.075 - (i / bars.length) * 0.21) * 4) + 6
      const bw = Math.min(115, stride * 0.64)
      const cx = 48 + stride * (i + 0.5)
      rect(
        c,
        cx - bw / 2,
        chartH - 69 - bh,
        bw,
        bh,
        Math.min(15, bw / 2),
        accent + (n === high ? 'ff' : '70'),
      )
      const label =
        bars.length === 12
          ? i + 1 + '月'
          : bars.length === 2
            ? i
              ? '收到'
              : '发出'
            : i % 4 === 0
              ? String(i)
              : ''
      if (label) text(c, label, cx - (label.length > 2 ? 20 : 13), chartH - 29, 21, ink, 80)
    })
    text(c, card.pills?.slice(0, 4).join('   ') || card.kicker, 48, 52, 27, accent, cw)
  } else if (card.split) {
    const split = card.split
    text(c, split.leftLabel, 48, chartH * 0.32, 40, ink, cw / 2)
    text(c, split.rightLabel, inner * 0.58, chartH * 0.32, 40, ink, cw * 0.44)
    rect(c, 48, chartH * 0.45, cw, 52, 26, accent + '35')
    rect(c, 48, chartH * 0.45, cw * split.leftRatio * rise, 52, 26, accent)
    text(
      c,
      card.metrics
        ?.slice(0, 2)
        .map((m) => m.label + ' ' + m.value)
        .join('     ') || '',
      48,
      chartH * 0.84,
      30,
      ink,
      cw,
    )
  } else {
    const parts = card.quotes?.length
      ? card.quotes.map((q) => q.sender + '    ' + q.text)
      : card.details?.length
        ? card.details
        : [card.kicker]
    const visible = parts.slice(0, 3)
    visible.forEach((line, i) => {
      const start = ease((p - 0.075 - i * 0.09) * 4)
      c.globalAlpha = start
      const y = ((chartH - 40) * (i + 0.5)) / visible.length + 20
      rect(c, 42, y - 10, 20, 20, 10, accent)
      text(c, line, 84 + 48 * (1 - start), y + 13, 37, ink, inner - 125)
    })
  }
  c.restore()
  if (theme !== 'ticket') rect(c, x, h * 0.897, w - 2 * x, 4, 2, ink + '25')
  if (theme !== 'ticket') rect(c, x, h * 0.897, ((w - 2 * x) * (index + p)) / count, 4, 2, accent)
  text(c, card.heading, x, h * (theme === 'ticket' ? 0.92 : 0.878), 29, ink, w * 0.6, 500)
}
export function drawFrame(
  c: Brush,
  cards: StoryCard[],
  times: number[],
  t: number,
  theme: Theme,
  w: number,
  h: number,
) {
  let index = 0
  while (index < cards.length - 1 && t >= times[index + 1]) index++
  const span = times[index + 1] - times[index]
  const p = clamp((t - times[index]) / span)
  c.save()
  chapter(c, cards[index], index, cards.length, theme, w, h, t, p)
  const fade = clamp(1 - (times[index + 1] - t) / 0.19)
  if (fade > 0) {
    c.globalAlpha = fade
    c.fillStyle = theme === 'film' ? '#171823' : '#fffaf4'
    c.fillRect(0, 0, w, h)
  }
  c.restore()
}
