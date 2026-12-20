/**
 * AI 回答脱敏分享卡片引擎（Phase 9）：
 * - 复用 Rust `Masker` 规则（链接、邮箱、身份证、手机号、Luhn 银行卡、微信号）+ 联系人昵称代号替换；
 * - 弥散毛玻璃高分 Canvas 渲染（浅色 / 深色双主题），纯本机离线生成 PNG；
 * - 导出文件名严格匿名（`ai-share-YYYYMMDD-HHMMSS.png`）。
 */

export interface AiShareOptions {
  question: string
  answer: string
  contactNames: string[]
  sourceCount: number
  hideQuestion: boolean
  maskContacts: boolean
  maskSensitive: boolean
  dark: boolean
  dateLabel?: string
}

export interface MaskedShareText {
  question: string
  answer: string
  replacements: number
}

function luhnOk(digits: string): boolean {
  let total = 0
  for (let i = 0; i < digits.length; i++) {
    let d = digits.charCodeAt(digits.length - 1 - i) - 48
    if (d < 0 || d > 9) return false
    if (i % 2 === 1) {
      d = d > 4 ? d * 2 - 9 : d * 2
    }
    total += d
  }
  return total % 10 === 0
}

function isAsciiAlnum(ch: string | undefined): boolean {
  return !!ch && /^[A-Za-z0-9]$/.test(ch)
}

function isAsciiDigit(ch: string | undefined): boolean {
  return !!ch && /^[0-9]$/.test(ch)
}

function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

export class ClientMasker {
  private toPh = new Map<string, string>()
  private counter = new Map<string, number>()
  public count = 0

  private placeholder(kind: string, label: string, original: string): string {
    const existing = this.toPh.get(original)
    if (existing) return existing
    const next = (this.counter.get(kind) ?? 0) + 1
    this.counter.set(kind, next)
    const ph = `[${label}${next}]`
    this.toPh.set(original, ph)
    this.count++
    return ph
  }

  private replaceRule(
    text: string,
    re: RegExp,
    kind: string,
    label: string,
    check: (src: string, start: number, end: number, val: string) => boolean,
  ): string {
    let out = ''
    let last = 0
    re.lastIndex = 0
    for (const m of text.matchAll(re)) {
      const idx = m.index ?? 0
      const val = m[0]
      const end = idx + val.length
      if (!check(text, idx, end, val)) continue
      out += text.slice(last, idx)
      out += this.placeholder(kind, label, val)
      last = end
    }
    out += text.slice(last)
    return out
  }

  maskSensitive(input: string): string {
    let s = this.replaceRule(
      input,
      /https?:\/\/[^\s，。！？、）)\]】]+/g,
      'url',
      '链接',
      () => true,
    )
    s = this.replaceRule(
      s,
      /[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}/g,
      'email',
      '邮箱',
      () => true,
    )
    s = this.replaceRule(
      s,
      /[1-9]\d{5}(?:19|20)\d{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01])\d{3}[\dXx]/g,
      'idcard',
      '身份证',
      (src, st, en) => !isAsciiAlnum(src[st - 1]) && !isAsciiAlnum(src[en]),
    )
    s = this.replaceRule(
      s,
      /(?:\+?86[- ]?)?1[3-9]\d[- ]?\d{4}[- ]?\d{4}/g,
      'phone',
      '手机号',
      (src, st, en) => !isAsciiDigit(src[st - 1]) && !isAsciiDigit(src[en]),
    )
    s = this.replaceRule(
      s,
      /\d{16,19}/g,
      'bankcard',
      '银行卡',
      (src, st, en, val) => !isAsciiDigit(src[st - 1]) && !isAsciiDigit(src[en]) && luhnOk(val),
    )
    // 微信号（仅替换捕获组）
    const wxRe = /(?:微信|威信|v信|vx|VX|Vx|wx|WX|wechat|WeChat)(?:号)?[\s:：]*([A-Za-z][-_A-Za-z0-9]{5,19})/g
    let out = ''
    let last = 0
    for (const m of s.matchAll(wxRe)) {
      const full = m[0]
      const g1 = m[1]
      if (!g1) continue
      const fullStart = m.index ?? 0
      const g1Offset = full.lastIndexOf(g1)
      const g1Start = fullStart + g1Offset
      const g1End = g1Start + g1.length
      out += s.slice(last, g1Start)
      out += this.placeholder('wechat', '微信号', g1)
      out += s.slice(g1End, fullStart + full.length)
      last = fullStart + full.length
    }
    out += s.slice(last)
    return out
  }

  maskContacts(input: string, names: string[]): string {
    const unique = [...new Set(names.map((n) => n.trim()).filter((n) => n.length >= 2))].sort(
      (a, b) => b.length - a.length,
    )
    let out = input
    for (const name of unique) {
      if (!out.includes(name)) continue
      const alias = this.contactAlias(name)
      out = out.replace(new RegExp(escapeRegExp(name), 'g'), alias)
    }
    return out
  }

  private contactAlias(name: string): string {
    const key = `contact:${name}`
    const existing = this.toPh.get(key)
    if (existing) return existing
    const next = (this.counter.get('contact') ?? 0) + 1
    this.counter.set('contact', next)
    const alias = `伙伴 ${String(next).padStart(2, '0')}`
    this.toPh.set(key, alias)
    this.count++
    return alias
  }
}

export function cleanMarkdownForCard(raw: string): string {
  return raw
    .replace(/\r\n/g, '\n')
    .replace(/```[\s\S]*?```/g, (block) =>
      block
        .replace(/^```[^\n]*\n?/, '')
        .replace(/\n?```$/, '')
        .trim(),
    )
    .replace(/\[(\d+)\]/g, '')
    .replace(/^#{1,6}\s+/gm, '')
    .replace(/\*\*([^*]+)\*\*/g, '$1')
    .replace(/__([^_]+)__/g, '$1')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/^\s*[-*]\s+/gm, '• ')
    .replace(/\n{3,}/g, '\n\n')
    .trim()
}

export function prepareShareText(opts: AiShareOptions): MaskedShareText {
  const masker = new ClientMasker()
  const process = (raw: string) => {
    let text = cleanMarkdownForCard(raw)
    if (opts.maskSensitive) text = masker.maskSensitive(text)
    if (opts.maskContacts) text = masker.maskContacts(text, opts.contactNames)
    return text
  }
  const question = opts.hideQuestion ? '' : process(opts.question)
  const answer = process(opts.answer)
  return { question, answer, replacements: masker.count }
}

export function aiShareFilename(now = new Date()): string {
  const pad = (n: number) => String(n).padStart(2, '0')
  const date = `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}`
  const time = `${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`
  return `ai-share-${date}-${time}.png`
}

function wrapParagraphs(
  ctx: CanvasRenderingContext2D,
  text: string,
  maxWidth: number,
  maxLines: number,
): string[] {
  const lines: string[] = []
  const paras = text.split('\n')
  for (let p = 0; p < paras.length; p++) {
    const para = paras[p]!.trim()
    if (!para) {
      if (lines.length && lines[lines.length - 1] !== '' && lines.length < maxLines) {
        lines.push('')
      }
      continue
    }
    let cur = ''
    for (const ch of Array.from(para)) {
      const next = cur + ch
      const isClosingPunct = /^[，。！？、；：）》」]/.test(ch)
      if (ctx.measureText(next).width > maxWidth && cur && !isClosingPunct) {
        lines.push(cur)
        cur = ch
        if (lines.length >= maxLines) {
          lines[maxLines - 1] = lines[maxLines - 1]!.replace(/.?$/, '…')
          return lines
        }
      } else {
        cur = next
      }
    }
    if (cur) {
      lines.push(cur)
      if (lines.length >= maxLines) {
        if (p < paras.length - 1) {
          lines[maxLines - 1] = lines[maxLines - 1]!.replace(/.?$/, '…')
        }
        return lines
      }
    }
  }
  return lines.length ? lines : ['（暂无内容）']
}

export function drawAiShareCard(canvas: HTMLCanvasElement, opts: AiShareOptions): MaskedShareText {
  const prepared = prepareShareText(opts)
  const W = 560
  const padX = 32
  const innerW = W - padX * 2
  const fontFam = '"Microsoft YaHei", "PingFang SC", sans-serif'

  // 先使用临时测量计算自适应卡片高度
  const probe = canvas.getContext('2d')!
  probe.font = `600 15px ${fontFam}`
  const qLines =
    !opts.hideQuestion && prepared.question
      ? wrapParagraphs(probe, prepared.question, innerW - 36, 4)
      : []
  probe.font = `400 15px ${fontFam}`
  const aLines = wrapParagraphs(probe, prepared.answer, innerW - 44, 24)

  const headerH = 84
  const qBlockH = qLines.length ? 36 + qLines.length * 23 + 16 : 0
  const aBlockH = 44 + aLines.length * 25 + 24
  const footerH = 62
  const H = Math.min(1380, Math.max(360, headerH + qBlockH + aBlockH + footerH))

  const scale = 2
  canvas.width = W * scale
  canvas.height = H * scale
  const ctx = canvas.getContext('2d')!
  ctx.scale(scale, scale)

  const dark = opts.dark
  const bg0 = dark ? '#121826' : '#f4f7ff'
  const bg1 = dark ? '#1f1629' : '#fdf2f7'
  const glass = dark ? 'rgba(28, 35, 54, 0.78)' : 'rgba(255, 255, 255, 0.82)'
  const glassBorder = dark ? 'rgba(255, 255, 255, 0.14)' : 'rgba(99, 102, 241, 0.16)'
  const qBg = dark ? 'rgba(129, 140, 248, 0.16)' : 'rgba(99, 102, 241, 0.09)'
  const accent = dark ? '#93a5ff' : '#4c5bd4'
  const ink = dark ? '#eef2ff' : '#1e2438'
  const muted = dark ? '#9aa6c4' : '#64708c'

  // 1. 弥散极光背景
  const grad = ctx.createLinearGradient?.(0, 0, W, H)
  if (grad && typeof grad.addColorStop === 'function') {
    grad.addColorStop(0, bg0)
    grad.addColorStop(1, bg1)
    ctx.fillStyle = grad
  } else {
    ctx.fillStyle = bg0
  }
  ctx.fillRect(0, 0, W, H)

  // 弥散柔和光斑
  const orbs: [number, number, number, string][] = dark
    ? [
        [90, 80, 170, 'rgba(99, 102, 241, 0.22)'],
        [W - 70, H - 100, 190, 'rgba(236, 72, 153, 0.18)'],
      ]
    : [
        [95, 75, 170, 'rgba(129, 140, 248, 0.22)'],
        [W - 70, H - 90, 190, 'rgba(244, 114, 182, 0.18)'],
      ]
  for (const [ox, oy, r, color] of orbs) {
    ctx.fillStyle = color
    ctx.beginPath()
    ctx.arc(ox, oy, r, 0, Math.PI * 2)
    ctx.fill()
  }

  const drawBox = (x: number, y: number, w: number, h: number, r: number, fill: string, stroke?: string) => {
    ctx.fillStyle = fill
    ctx.beginPath()
    ctx.roundRect(x, y, w, h, r)
    ctx.fill()
    if (stroke) {
      ctx.strokeStyle = stroke
      ctx.lineWidth = 1
      ctx.stroke()
    }
  }

  // 2. 顶栏刊头
  const dateStr =
    opts.dateLabel ??
    new Date().toLocaleDateString('zh-CN', { year: 'numeric', month: '2-digit', day: '2-digit' })
  ctx.fillStyle = accent
  ctx.font = `700 17px ${fontFam}`
  ctx.fillText('栖语 AI · 记忆复盘卡片', padX, 42)
  ctx.fillStyle = muted
  ctx.font = `400 12.5px ${fontFam}`
  ctx.fillText(dateStr, padX, 62)

  const badgeText =
    opts.maskContacts || opts.maskSensitive ? '隐私已脱敏' : '本机原文视图'
  ctx.font = `600 12px ${fontFam}`
  const bw = Math.ceil(ctx.measureText(badgeText).width) + 22
  drawBox(W - padX - bw, 25, bw, 24, 12, qBg, glassBorder)
  ctx.fillStyle = accent
  ctx.fillText(badgeText, W - padX - bw + 11, 41)

  let cursorY = headerH

  // 3. 可选提问气泡
  if (qLines.length) {
    const qh = 26 + qLines.length * 23
    drawBox(padX, cursorY, innerW, qh, 14, qBg, glassBorder)
    ctx.fillStyle = accent
    ctx.font = `600 12px ${fontFam}`
    ctx.fillText('我的提问', padX + 16, cursorY + 20)
    ctx.fillStyle = ink
    ctx.font = `600 14.5px ${fontFam}`
    qLines.forEach((line, idx) => {
      ctx.fillText(line, padX + 16, cursorY + 42 + idx * 23)
    })
    cursorY += qh + 14
  }

  // 4. 毛玻璃回答主体卡
  const ah = Math.max(120, H - cursorY - footerH)
  drawBox(padX, cursorY, innerW, ah, 18, glass, glassBorder)
  // 左侧轻柔强调竖条
  drawBox(padX + 14, cursorY + 18, 3.5, 18, 2, accent)
  ctx.fillStyle = accent
  ctx.font = `600 13px ${fontFam}`
  ctx.fillText('栖语 AI 回答', padX + 26, cursorY + 32)

  ctx.fillStyle = ink
  ctx.font = `400 14.8px ${fontFam}`
  let lineY = cursorY + 60
  for (const line of aLines) {
    if (lineY > cursorY + ah - 18) break
    if (line === '') {
      lineY += 12
    } else {
      ctx.fillText(line, padX + 22, lineY)
      lineY += 25
    }
  }

  // 5. 底部脱敏说明与水印
  const footY = H - 24
  ctx.fillStyle = muted
  ctx.font = `400 11.5px ${fontFam}`
  const leftNote =
    opts.sourceCount > 0
      ? `基于本机 ${opts.sourceCount} 处聊天记录片段归纳`
      : '由栖语 AI 在本机生成'
  ctx.fillText(leftNote, padX, footY)
  const rightNote = '栖语 · 本地记忆助手'
  const rw = ctx.measureText(rightNote).width
  ctx.fillText(rightNote, W - padX - rw, footY)

  return prepared
}
