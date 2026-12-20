import { DOUYIN_EMOJI_ALIASES, DOUYIN_EMOJI_MAP } from './douyinEmojiMap'

const EMOJI_TOKEN_RE = /\[[^\[\]\r\n]{1,18}\]/g
const COMPOSITE_RE = /^\[([^-]+)-([^\]]+)\]$/

export interface EmojiToken {
  type: 'text' | 'emoji'
  value: string
  src?: string
}

/**
 * 将抖音方括号表情编码（如 `[憨笑]`、`[续火花]`、`[晚上好-早点睡]`）解析为离线 PNG 路径。
 */
export function resolveDouyinEmojiFile(code: string): string | null {
  const key = code.trim()
  if (!key.startsWith('[') || !key.endsWith(']')) return null
  const exact = DOUYIN_EMOJI_MAP[key] ?? DOUYIN_EMOJI_ALIASES[key]
  if (exact) return exact

  // 兼容抖音 IM 互动复合表情（如 [早上好-太阳]、[晚上好-星星]）
  const m = COMPOSITE_RE.exec(key)
  if (m) {
    const prefix = `[${m[1]}]`
    const suffix = `[${m[2]}]`
    const bySuffix = DOUYIN_EMOJI_MAP[suffix] ?? DOUYIN_EMOJI_ALIASES[suffix]
    if (bySuffix) return bySuffix
    const byPrefix = DOUYIN_EMOJI_MAP[prefix] ?? DOUYIN_EMOJI_ALIASES[prefix]
    if (byPrefix) return byPrefix
  }
  return null
}

export function resolveDouyinEmoji(code: string): string | null {
  const file = resolveDouyinEmojiFile(code)
  return file ? `./douyin-emojis/${file}` : null
}

/**
 * 将一段文本切分为普通文本与抖音真实表情图片 token 序列。
 */
export function tokenizeDouyinEmoji(text: string): EmojiToken[] {
  if (!text) return []
  const tokens: EmojiToken[] = []
  let last = 0
  EMOJI_TOKEN_RE.lastIndex = 0
  let m: RegExpExecArray | null
  while ((m = EMOJI_TOKEN_RE.exec(text)) !== null) {
    const code = m[0]
    const src = resolveDouyinEmoji(code)
    if (!src) continue
    if (m.index > last) {
      tokens.push({ type: 'text', value: text.slice(last, m.index) })
    }
    tokens.push({ type: 'emoji', value: code, src })
    last = m.index + code.length
  }
  if (last < text.length) {
    tokens.push({ type: 'text', value: text.slice(last) })
  }
  return tokens
}

export function hasDouyinEmoji(text: string): boolean {
  if (!text || !text.includes('[')) return false
  EMOJI_TOKEN_RE.lastIndex = 0
  let m: RegExpExecArray | null
  while ((m = EMOJI_TOKEN_RE.exec(text)) !== null) {
    if (resolveDouyinEmojiFile(m[0])) return true
  }
  return false
}

// ── Canvas 图标缓存与混合绘制（用于拾光海报与 9:16 短片） ────────────────────
const imageCache = new Map<string, HTMLImageElement | null>()
const pendingLoads = new Map<string, Promise<HTMLImageElement | null>>()

export function getCachedEmojiImage(src: string): HTMLImageElement | null {
  const img = imageCache.get(src)
  return img && img.complete && img.naturalWidth > 0 ? img : null
}

export function loadEmojiImage(src: string): Promise<HTMLImageElement | null> {
  if (imageCache.has(src)) return Promise.resolve(getCachedEmojiImage(src))
  const existing = pendingLoads.get(src)
  if (existing) return existing
  if (typeof Image === 'undefined') return Promise.resolve(null)

  const p = new Promise<HTMLImageElement | null>((resolve) => {
    const img = new Image()
    img.decoding = 'async'
    img.onload = () => {
      imageCache.set(src, img)
      pendingLoads.delete(src)
      resolve(img)
    }
    img.onerror = () => {
      imageCache.set(src, null)
      pendingLoads.delete(src)
      resolve(null)
    }
    img.src = src
  })
  pendingLoads.set(src, p)
  return p
}

export async function preloadDouyinEmojis(texts: string[]): Promise<void> {
  const srcs = new Set<string>()
  for (const text of texts) {
    for (const token of tokenizeDouyinEmoji(text)) {
      if (token.type === 'emoji' && token.src) srcs.add(token.src)
    }
  }
  if (!srcs.size) return
  await Promise.all([...srcs].map((src) => loadEmojiImage(src)))
}

export function measureTextWithEmojis(
  ctx: CanvasRenderingContext2D,
  text: string,
  emojiSize: number,
): number {
  const tokens = tokenizeDouyinEmoji(text)
  if (!tokens.length) return 0
  let total = 0
  for (const t of tokens) {
    if (t.type === 'emoji' && t.src && getCachedEmojiImage(t.src)) {
      total += emojiSize + 2
    } else {
      total += ctx.measureText(t.value).width
    }
  }
  return total
}

/**
 * 在 Canvas 上以左对齐方式混合绘制文字与真实抖音表情 PNG。
 * 若图片尚未预加载完成则优雅降级绘制原编码文本。
 */
export function drawTextWithEmojis(
  ctx: CanvasRenderingContext2D,
  text: string,
  x: number,
  y: number,
  emojiSize: number,
  maxWidth?: number,
) {
  const tokens = tokenizeDouyinEmoji(text)
  if (!tokens.length) return
  let cursor = x
  const limit = maxWidth ? x + maxWidth : Infinity
  const prevAlign = ctx.textAlign
  const prevBase = ctx.textBaseline
  ctx.textAlign = 'left'
  ctx.textBaseline = 'alphabetic'
  for (const t of tokens) {
    if (cursor >= limit) break
    if (t.type === 'emoji' && t.src) {
      const img = getCachedEmojiImage(t.src)
      if (img) {
        if (cursor + emojiSize > limit) break
        ctx.drawImage(img, cursor + 1, y - emojiSize * 0.82, emojiSize, emojiSize)
        cursor += emojiSize + 2
        continue
      }
    }
    let chunk = t.value
    if (maxWidth && cursor + ctx.measureText(chunk).width > limit) {
      let cut = chunk
      while (cut.length > 0 && cursor + ctx.measureText(cut + '…').width > limit) {
        cut = cut.slice(0, -1)
      }
      ctx.fillText(cut ? cut + '…' : '…', cursor, y)
      cursor = limit
      break
    }
    ctx.fillText(chunk, cursor, y)
    cursor += ctx.measureText(chunk).width
  }
  ctx.textAlign = prevAlign
  ctx.textBaseline = prevBase
}

/**
 * 为单文件离线 HTML 导出收集常用抖音表情的 Base64 Data URI 映射（并发拉取静态目录）。
 */
export async function buildInlineEmojiDataUris(codes: string[]): Promise<Record<string, string>> {
  const unique = [...new Set(codes)].filter((c) => !!resolveDouyinEmoji(c))
  const out: Record<string, string> = {}
  const fileCache = new Map<string, string>()

  await Promise.all(
    unique.map(async (code) => {
      const src = resolveDouyinEmoji(code)
      if (!src) return
      const cached = fileCache.get(src)
      if (cached) {
        out[code] = cached
        return
      }
      try {
        const resp = await fetch(src)
        if (!resp.ok) return
        const buf = await resp.arrayBuffer()
        const bytes = new Uint8Array(buf)
        let bin = ''
        for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]!)
        const uri = `data:image/png;base64,${btoa(bin)}`
        fileCache.set(src, uri)
        out[code] = uri
      } catch {
        // 忽略单个拉取失败，HTML 中优雅保留原文本
      }
    }),
  )
  return out
}
