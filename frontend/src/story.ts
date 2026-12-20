import type { InteractionAnalyticsReport, Original, StatsData } from './api/types'

export const sections = ['年度趋势', '视频共鸣', '连续互动', '代表性片段']
export function filename(year: number, pair: boolean, index?: number) {
  return (
    [
      'story',
      year,
      pair ? 'pair' : 'all',
      index === undefined ? 'full' : ['trend', 'video', 'streak', 'moments'][index],
    ].join('-') + '.png'
  )
}
export function peakMonth(stats: StatsData, year: number) {
  const months = Array.from({ length: 12 }, (_, i) => {
    const row = stats.monthly.find((m) => Number(m.month.split('-').pop()) === i + 1)
    return row ? row.mine + row.theirs : 0
  })
  const i = months.indexOf(Math.max(...months))
  return {
    months,
    month: i + 1,
    start: new Date(year, i, 1).getTime() / 1000,
    end: new Date(year, i + 1, 1).getTime() / 1000 - 1,
  }
}

// 分享图只保留独立的常用短语，不依赖敏感信息黑名单。未知内容、链接、账号和昵称一律遮盖。
const safeWords = new Set(
  '好呀 好啊 好的 好哇 好嘞 好吧 好哦 哈哈 哈哈哈 哈哈哈哈 收到 晚安 早安 谢谢 谢谢你 辛苦了 没问题 太好了 可以呀 没事 真的嘛 笑死我了 我也是 出发 明天见 回头见 加油 注意安全 路上小心 没关系 好久不见 周末快乐 生日快乐 新年快乐 节日快乐 好想你 想你了 下次一起 好开心 好可爱 太好笑了 真好 早点睡 早点休息'.split(
    ' ',
  ),
)
function fragment(text: string, names: string[]) {
  const pieces = text
    .trim()
    .split(/[，。！？、\s,!?]+/u)
    .filter(Boolean)
  const safe = pieces
    .map((p) => (safeWords.has(p) && !names.some((n) => n && p.includes(n)) ? p : '•••'))
    .filter((p, i, a) => p !== '•••' || a[i - 1] !== p)
    .slice(0, 3)
    .join('，')
  if (safe && safe !== '•••') return safe
  // 无法安全摘录时只描述消息类型，不回显原文。
  if (/https?:\/\/|www\./i.test(text)) return '〔分享链接〕'
  if (/[?？]/.test(text)) return '〔提问〕'
  if (/[!！]/.test(text)) return '〔感叹〕'
  if (/\p{Extended_Pictographic}/u.test(text)) return '〔带表情的消息〕'
  return '〔文字已隐藏〕'
}

function highlights(lines: Original[], names: string[]) {
  // 在高峰月最近的样本中，优先展示有安全摘录、双方都有发言的连续三条。
  const snippets = lines.map((line) => ({ ...line, safe: fragment(line.text, names) }))
  let start = 0,
    highest = -1
  for (let i = 0; i <= snippets.length - 3; i++) {
    const block = snippets.slice(i, i + 3)
    const score =
      block.filter((l) => !l.safe.startsWith('〔')).length * 2 +
      Number(block.some((l) => l.mine !== block[0]!.mine))
    if (score > highest) {
      highest = score
      start = i
    }
  }
  return snippets.slice(start, start + 3)
}

export function storyCards(
  year: number,
  partner: string | undefined,
  stats: StatsData,
  analytics: InteractionAnalyticsReport,
  lines: Original[],
  masked: boolean,
) {
  const { months, month } = peakMonth(stats, year)
  const video = analytics.videoResonance
  const best = analytics.spark.streakRanking[0]
  const names = [
    ...(stats.availableContacts ?? stats.contacts).map((c) => c.name),
    ...lines.filter((l) => !l.mine).map((l) => l.sender),
    partner ?? '',
  ]
  const aliases = new Map<string, string>()
  const label = (n: string) => {
    if (!masked) return n
    if (partner !== undefined) return 'TA'
    if (!aliases.has(n)) aliases.set(n, '伙伴 ' + String(aliases.size + 1).padStart(2, '0'))
    return aliases.get(n)!
  }
  const heading = partner === undefined ? '我的年度记忆' : '我和 ' + label(partner) + ' 的年度故事'
  const rate = video.overallResponseRate
  const streak = best?.longestMutualStreak ?? 0
  const monthDay = (date: string | null) =>
    date
      ?.match(/^\d{4}-(\d{2})-(\d{2})$/)
      ?.slice(1)
      .join(' / ')
  const start = monthDay(best?.streakStart),
    end = monthDay(best?.streakEnd)
  const cards = [
    {
      value: stats.totals.messages.toLocaleString('zh-CN') + ' 条消息',
      note: '活跃 ' + stats.totals.activeDays + ' 天   /   ' + month + ' 月最热闹',
      bars: months,
    },
    {
      value: rate == null ? '暂无回应数据' : Math.round(rate * 100) + '% 回应率',
      note: '分享后 ' + Math.round(video.responseWindowSecs / 60) + ' 分钟内有对方发言',
      bars: [video.sentTotal, video.receivedTotal],
    },
    {
      value: streak + ' 天',
      note: streak ? '与 ' + label(best!.name) + ' 最长连续双向聊天' : '还没有同一天相互发言的记录',
      details: streak
        ? [
            start && end ? start + '    至    ' + end : '这段时间里，每天都有来有回。',
            '全年与对方双向聊天 ' + best!.mutualActiveDays + ' 天',
          ]
        : [],
    },
    {
      value: month + ' 月的对话',
      note: '选自消息最多的月份',
      details: highlights(lines, names).map(
        (l) => (l.mine ? '我' : label(l.sender)) + '   ' + (masked ? l.safe : l.text),
      ),
    },
  ]
  return cards.map((card, i) => ({ ...card, heading, year, title: sections[i]! }))
}
type Card = ReturnType<typeof storyCards>[number]
// 预览与导出共用同一画布，深色主题下导出的 PNG 也使用深色配色，保证所见即所得。
const palettes = {
  light: [
    ['#fff0f3', '#bb3665', '#51233a'],
    ['#ecf5ff', '#3467ab', '#19375e'],
    ['#fff4e5', '#b45323', '#582b1d'],
    ['#ebf7f2', '#257260', '#163e38'],
  ],
  dark: [
    ['#2a1820', '#f07aa0', '#f6dbe4'],
    ['#15212f', '#7aaef0', '#dbe8f7'],
    ['#2a1d12', '#f0a067', '#f6e3d3'],
    ['#13241f', '#6cc7a8', '#d6efe6'],
  ],
}
export function drawCard(el: HTMLCanvasElement, card: Card, index: number, dark = false) {
  el.width = 1080
  el.height = 800
  const c = el.getContext('2d')!
  c.scale(2, 2)
  const [paper, accent, ink] = palettes[dark ? 'dark' : 'light'][index]!
  c.fillStyle = paper
  c.fillRect(0, 0, 540, 400)
  function write(
    text: string,
    x: number,
    y: number,
    size: number,
    color = ink,
    bold = false,
    max = 460,
  ) {
    c.fillStyle = color
    c.font = (bold ? '600 ' : '400 ') + size + 'px "Microsoft YaHei", sans-serif'
    let short = text.slice(0, 100)
    while (c.measureText(short).width > max - 18) short = short.slice(0, -1)
    c.fillText(short + (short.length < text.length ? '…' : ''), x, y)
  }
  write(card.year + '   /   ' + card.heading, 34, 46, 17, accent, true, 355)
  write('0' + (index + 1) + '   /   04', 428, 46, 15, accent)
  c.fillStyle = accent + '33'
  c.fillRect(34, 66, 472, 1)
  write(card.title, 34, 105, 19)
  write(card.value, 32, 161, 42, ink, true)
  write(card.note, 34, 199, 17)
  if (index === 0) {
    const max = Math.max(1, ...card.bars!)
    card.bars!.forEach((v, i) => {
      const h = Math.max(2, (110 * v) / max)
      c.fillStyle = v === max ? accent : accent + '66'
      c.beginPath()
      c.roundRect(36 + 40 * i, 330 - h, 26, h, 5)
      c.fill()
      write(String(i + 1), 41 + 40 * i, 358, 14)
    })
  } else if (index === 1) {
    card.bars!.forEach((v, i) => {
      const y = 269 + i * 64
      write((i ? '收到  ' : '发出  ') + v, 34, y, 18, ink, true, 150)
      c.fillStyle = accent + '22'
      c.fillRect(200, y - 16, 300, 16)
      c.fillStyle = accent
      c.fillRect(200, y - 16, (300 * v) / Math.max(1, ...card.bars!), 16)
    })
  } else {
    const rows = card.details!.length ? card.details! : ['暂无可展示的片段']
    rows.forEach((s, i) => {
      const y = 252 + 48 * i
      c.fillStyle = accent
      c.beginPath()
      c.arc(47, y - 6, 6, 0, 2 * Math.PI)
      c.fill()
      write(s, 70, y, 18, ink, false, 430)
    })
  }
}

export function exportCanvas(cards: HTMLCanvasElement[], index?: number) {
  if (index !== undefined) return cards[index]!
  const page = document.createElement('canvas')
  page.width = cards[0]!.width
  page.height = cards.reduce((n, c) => n + c.height, 0)
  const ctx = page.getContext('2d')!
  cards.forEach((card, i) => ctx.drawImage(card, 0, i * card.height))
  return page
}
