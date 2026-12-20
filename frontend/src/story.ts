import type {
  EpisodeItem,
  InteractionAnalyticsReport,
  MemoryItem,
  Original,
  StatsData,
} from './api/types'

import {
  drawTextWithEmojis,
  hasDouyinEmoji,
  measureTextWithEmojis,
} from './utils/douyinEmoji'

export const cardSlugs = ['trend', 'night', 'chemistry', 'video', 'streak', 'moments'] as const
export const sections = [
  '年度足迹',
  '深夜与节律',
  '双向天平',
  '共鸣与口头禅',
  '连续火花',
  '年度关键词与切片',
]

export function filename(year: number, pair: boolean, index?: number, masked = true) {
  const parts = ['story', year, pair ? 'pair' : 'all']
  if (!masked) parts.push('private')
  parts.push(index === undefined ? 'full' : cardSlugs[index])
  return parts.join('-') + '.png'
}

export function peakMonth(stats: StatsData, year: number) {
  const months = Array.from({ length: 12 }, (_, i) => {
    const row = stats.monthly.find((m) => Number(m.month.split('-').pop()) === i + 1)
    return row ? row.mine + row.theirs : 0
  })
  const maxVal = Math.max(0, ...months)
  const i = maxVal > 0 ? months.indexOf(maxVal) : 0
  return {
    months,
    month: i + 1,
    start: new Date(year, i, 1).getTime() / 1000,
    end: new Date(year, i + 1, 1).getTime() / 1000 - 1,
  }
}

// 分享图只保留独立的常用短语与高频日常口头禅，不依赖黑名单；未知专有名词、地址、链接、账号与昵称一律遮盖。
const safeWords = new Set(
  (
    '好呀 好啊 好的 好哇 好嘞 好吧 好哦 哈哈 哈哈哈 哈哈哈哈 收到 晚安 早安 谢谢 谢谢你 辛苦了 ' +
    '没问题 太好了 可以呀 可以 没事 真的嘛 真的 确实 笑死我了 笑死 救命 我也是 出发 明天见 回头见 ' +
    '加油 注意安全 路上小心 没关系 好久不见 周末快乐 生日快乐 新年快乐 节日快乐 好想你 想你了 ' +
    '下次一起 好开心 开心 好可爱 太好笑了 真好 早点睡 早点休息 周末 一起 下班 好吃 冲呀 冲鸭 安排 ' +
    '明天 今天 吃饭 回家 睡觉 厉害 绝了 马上 稍等 来了 在路上 快到了 喝奶茶 喝咖啡 火锅 散步 拍照 日落'
  ).split(/\s+/),
)

function fragment(text: string, names: string[]) {
  const pieces = text
    .trim()
    .split(/[，。！？、\s,!?~～]+/u)
    .filter(Boolean)
  const safe = pieces
    .map((p) => (safeWords.has(p) && !names.some((n) => n && p.includes(n)) ? p : '•••'))
    .filter((p, i, a) => p !== '•••' || a[i - 1] !== p)
    .slice(0, 3)
    .join('，')
  if (safe && safe !== '•••') return safe
  if (/https?:\/\/|www\./i.test(text)) return '〔分享链接〕'
  if (/[?？]/.test(text)) return '〔提问〕'
  if (/[!！]/.test(text)) return '〔感叹〕'
  if (/\p{Extended_Pictographic}/u.test(text)) return '〔带表情的消息〕'
  return '〔文字已隐藏〕'
}

function highlights(lines: Original[], names: string[]) {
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

function fmtMonthDay(date: string | null | undefined) {
  return date
    ?.match(/^\d{4}-(\d{2})-(\d{2})$/)
    ?.slice(1)
    .join(' / ')
}

function dayRange(date: string | null | undefined) {
  const m = date?.match(/^(\d{4})-(\d{2})-(\d{2})$/)
  if (!m) return null
  const start = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3])).getTime() / 1000
  return { start, end: start + 86399 }
}

function fmtChars(chars: number) {
  if (!chars) return ''
  if (chars >= 10000) return (chars / 10000).toFixed(1) + ' 万字'
  return chars.toLocaleString('zh-CN') + ' 字'
}

function fmtDurationShort(secs: number | null | undefined) {
  if (secs == null || secs < 0) return '—'
  if (secs < 60) return Math.max(1, Math.round(secs)) + ' 秒'
  if (secs < 3600) return Math.round(secs / 60) + ' 分钟'
  return (secs / 3600).toFixed(1) + ' 小时'
}

function deriveHours(stats: StatsData): number[] {
  if (stats.hours?.length === 24 && stats.hours.some((v) => v > 0)) return stats.hours
  if (stats.heatmap?.length) {
    return Array.from({ length: 24 }, (_, h) =>
      stats.heatmap.reduce((sum, row) => sum + (row[h] ?? 0), 0),
    )
  }
  return Array(24).fill(0)
}

function cleanProfileExcerpt(md: string | undefined): { tag?: string; summary?: string } {
  if (!md?.trim()) return {}
  const lines = md
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean)
  const heading = lines
    .find((l) => /^#{1,3}\s+/.test(l))
    ?.replace(/^#{1,3}\s+/, '')
    .replace(/[*_`~]/g, '')
    .trim()
  const body = lines
    .find((l) => !l.startsWith('#') && !l.startsWith('-') && !l.startsWith('*') && l.length >= 8)
    ?.replace(/[*_`~]/g, '')
    .trim()
  return {
    tag: heading && heading.length <= 16 ? `「${heading}」` : undefined,
    summary: body ? body.slice(0, 66) : undefined,
  }
}

export interface StoryEvidence {
  label: string
  startTs: number
  endTs: number
}

export interface StoryExtra {
  profileText?: string
  episodes?: EpisodeItem[]
  memoryItems?: MemoryItem[]
}

export interface StoryCard {
  slug: (typeof cardSlugs)[number]
  year: number
  heading: string
  kicker: string
  title: string
  value: string
  note: string
  bars?: number[]
  peakIndex?: number
  split?: { leftLabel: string; rightLabel: string; leftRatio: number }
  metrics?: { label: string; value: string }[]
  pills?: string[]
  curve?: { values: number[]; stages: string[] }
  quotes?: { sender: string; text: string; mine: boolean }[]
  details?: string[]
  footer: string
  evidence?: StoryEvidence
}

export function storyCards(
  year: number,
  partner: string | undefined,
  stats: StatsData,
  analytics: InteractionAnalyticsReport,
  lines: Original[],
  masked: boolean,
  extra?: StoryExtra,
): StoryCard[] {
  const { months, month, start: peakStart, end: peakEnd } = peakMonth(stats, year)
  const video = analytics.videoResonance
  const spark = analytics.spark
  const best = spark.streakRanking[0]
  const names = [
    ...(stats.availableContacts ?? stats.contacts).map((c) => c.name),
    ...(stats.monthlyTopContacts ?? []).map((c) => c.name),
    ...(stats.mostReciprocalContacts ?? []).map((c) => c.name),
    ...spark.streakRanking.map((c) => c.name),
    ...spark.lateNightRanking.map((c) => c.name),
    stats.busiestDay?.contact ?? '',
    stats.latestNight?.contact ?? '',
    ...lines.filter((l) => !l.mine).map((l) => l.sender),
    ...(extra?.episodes ?? []).map((e) => e.contactName),
    ...(extra?.memoryItems ?? []).map((m) => m.contactName),
    partner ?? '',
  ].filter(Boolean)

  const label = contactLabels(stats, masked, partner !== undefined)

  const heading = partner === undefined ? '我的年度记忆' : '我和 ' + label(partner) + ' 的年度故事'

  // 01 · 年度足迹
  const totalChars = (stats.totals.charsMine ?? 0) + (stats.totals.charsTheirs ?? 0)
  const charText = fmtChars(totalChars)
  const busiest = stats.busiestDay
  const busiestDayStr = fmtMonthDay(busiest?.date)
  const busiestWin = dayRange(busiest?.date)
  const topCompanions =
    partner === undefined
      ? stats.contacts
          .slice(0, 2)
          .map(
            (c) =>
              `${label(c.name, c.id)} ${Math.round((c.messages / Math.max(1, stats.totals.messages)) * 100)}%`,
          )
          .join(' · ')
      : `日均 ${Math.max(1, Math.round(stats.totals.messages / Math.max(1, stats.totals.activeDays)))} 条`

  const card1: StoryCard = {
    slug: 'trend',
    year,
    heading,
    kicker: '年度规模 · 时间账单',
    title: sections[0]!,
    value: stats.totals.messages.toLocaleString('zh-CN') + ' 条消息',
    note: [
      `活跃 ${stats.totals.activeDays} 天`,
      charText ? `累计 ${charText}` : `${stats.totals.contacts} 位伙伴`,
      `${month} 月最热闹`,
    ].join('  /  '),
    bars: months,
    peakIndex: month - 1,
    metrics: [
      {
        label: busiest && busiestDayStr ? `最忙单日 · ${busiestDayStr}` : '高峰月份消息',
        value: busiest
          ? `${busiest.count.toLocaleString('zh-CN')} 条${partner === undefined && busiest.contact ? ' · ' + label(busiest.contact) : ''}`
          : `${Math.max(0, ...months).toLocaleString('zh-CN')} 条`,
      },
      {
        label: partner === undefined ? '年度常聊权重' : '全年互动节奏',
        value: topCompanions || `${stats.totals.contacts} 位聊天对象`,
      },
    ],
    footer: `${year} 本地聊天记忆 · 纯本机结构化统计`,
    evidence: busiestWin
      ? {
          label: `回看最热闹的一天 (${busiestDayStr})`,
          startTs: busiestWin.start,
          endTs: busiestWin.end,
        }
      : { label: `回看 ${month} 月高峰原话`, startTs: peakStart, endTs: peakEnd },
  }

  // 02 · 深夜与节律
  const hours = deriveHours(stats)
  const peakHour = hours.indexOf(Math.max(...hours))
  const lateRatio =
    stats.lateNightRatio ??
    (stats.totals.messages ? hours.slice(0, 5).reduce((a, b) => a + b, 0) / stats.totals.messages : 0)
  const latest = stats.latestNight
  const latestDateStr = fmtMonthDay(latest?.date)
  const latestWin = dayRange(latest?.date)
  const nightPartner = spark.lateNightRanking[0]

  const card2: StoryCard = {
    slug: 'night',
    year,
    heading,
    kicker: '昼夜节律 · 深夜档',
    title: sections[1]!,
    value: latest?.time
      ? `${latest.time} 仍未入眠`
      : spark.totalLateNightNights > 0
        ? `${spark.totalLateNightNights} 个深夜共聊`
        : `${String(Math.max(0, peakHour)).padStart(2, '0')}:00 黄金档`,
    note: latest?.time
      ? `${latestDateStr ?? '那一夜'} 最晚的一句 · 发向 ${label(latest.contact)}`
      : `全天最活跃在 ${peakHour}:00 时段  /  凌晨消息占 ${Math.round(lateRatio * 100)}%`,
    bars: hours,
    peakIndex: Math.max(0, peakHour),
    metrics: [
      {
        label: '深夜陪伴 (23:00–03:00)',
        value: `${spark.totalLateNightNights} 夜 · ${spark.totalLateNightMessages.toLocaleString('zh-CN')} 条`,
      },
      {
        label: partner === undefined && nightPartner ? '最常熬夜搭子' : '黄金活跃时段',
        value:
          partner === undefined && nightPartner && nightPartner.lateNightNights > 0
            ? `${label(nightPartner.name, nightPartner.convId)} · ${nightPartner.lateNightNights} 夜`
            : `${String(Math.max(0, peakHour)).padStart(2, '0')}:00 · 凌晨占 ${Math.round(lateRatio * 100)}%`,
      },
    ],
    footer: '23:00 – 次日 03:00 跨午夜计同一夜',
    evidence: latestWin
      ? {
          label: `回看最晚夜聊当日 (${latestDateStr})`,
          startTs: latestWin.start,
          endTs: latestWin.end,
        }
      : undefined,
  }

  // 03 · 双向天平与默契
  const mineCount = stats.totals.mine ?? stats.monthly.reduce((acc, m) => acc + m.mine, 0)
  const theirsCount = stats.totals.theirs ?? Math.max(0, stats.totals.messages - mineCount)
  const totalSide = Math.max(1, mineCount + theirsCount)
  const myRatio = mineCount / totalSide
  const myPct = Math.round(myRatio * 100)
  const theirPct = 100 - myPct
  const balanceTag =
    myPct >= 45 && myPct <= 55
      ? '双向奔赴'
      : myPct > 55
        ? '我更主动分享'
        : partner !== undefined
          ? `${label(partner)} 更常开腔`
          : '朋友发来更多'
  const leadContact = stats.contacts[0]
  const replyStat = spark.replyComparison[0]
  const myReply = replyStat?.myReplyMedianSecs ?? leadContact?.myReplyMedianSecs
  const theirReply = replyStat?.theirReplyMedianSecs ?? leadContact?.theirReplyMedianSecs
  const myStarts = stats.contacts.reduce((a, c) => a + (c.myStarts ?? 0), 0)
  const theirStarts = stats.contacts.reduce((a, c) => a + (c.theirStarts ?? 0), 0)
  const startRatio =
    myStarts + theirStarts > 0 ? Math.round((myStarts / (myStarts + theirStarts)) * 100) : myPct

  const card3: StoryCard = {
    slug: 'chemistry',
    year,
    heading,
    kicker: '互动天平 · 回应速度',
    title: sections[2]!,
    value: `${myPct}% : ${theirPct}% · ${balanceTag}`,
    note: `我发出 ${mineCount.toLocaleString('zh-CN')} 条  /  收到 ${theirsCount.toLocaleString('zh-CN')} 条  /  我主动开场 ${startRatio}%`,
    split: {
      leftLabel: `我发出 ${myPct}%`,
      rightLabel: `${partner !== undefined ? label(partner) : '对方'} ${theirPct}%`,
      leftRatio: Math.min(0.88, Math.max(0.12, myRatio)),
    },
    metrics: [
      { label: '我方回复中位', value: fmtDurationShort(myReply) },
      { label: '对方回复中位', value: fmtDurationShort(theirReply) },
      {
        label: '视频与图片穿梭',
        value: `视频 ${stats.totals.shares.toLocaleString('zh-CN')} · 图 ${(stats.totals.images ?? 0).toLocaleString('zh-CN')}`,
      },
      {
        label: '情绪与声音浓度',
        value: `表情 ${(stats.totals.emoji ?? 0).toLocaleString('zh-CN')} · 语音 ${(stats.totals.voice ?? 0).toLocaleString('zh-CN')}`,
      },
    ],
    footer: '主动开场按沉默 6 小时后首条发言计',
  }

  // 04 · 共鸣与口头禅
  const rate = video.overallResponseRate
  const filteredWords = stats.words
    .filter(([w]) => {
      if (!w) return false
      if (masked) {
        return safeWords.has(w) && !names.some((n) => n && (w.includes(n) || n.includes(w)))
      }
      return true
    })
    .slice(0, 5)
    .map(([w, cnt]) => `「${w}」×${cnt}`)
  const safeTag = (t: string) =>
    !masked ||
    (t.length <= 8 &&
      !/[@0-9a-zA-Z:/\\._-]/.test(t) &&
      !names.some((n) => n && (t.includes(n) || n.includes(t))))
  const topTopics = video.topics
    .filter((t) => t.topic !== '未分类' && t.sent + t.received > 0 && safeTag(t.topic))
    .slice(0, 3)
    .map((t) => `#${t.topic}`)
  const emojiPills = stats.emoji
    .filter(([e]) => !masked || /^[\p{Extended_Pictographic}\u200d\ufe0f]+$/u.test(e))
    .slice(0, 4)
    .map(([e, cnt]) => `${e} ${cnt}`)
  const pillWall = [...filteredWords, ...topTopics, ...emojiPills].slice(0, 7)
  const rawBadge = video.badges[0]?.label
  const badgeLabel = rawBadge && safeTag(rawBadge) ? rawBadge : undefined

  const card4: StoryCard = {
    slug: 'video',
    year,
    heading,
    kicker: '视频共鸣 · 年度口头禅',
    title: sections[3]!,
    value: rate == null ? '暂无回应数据' : Math.round(rate * 100) + '% 回应率',
    note: [
      `分享后 ${Math.round(video.responseWindowSecs / 60)} 分钟内有回应`,
      video.resonanceIndex != null ? `同频 ${video.resonanceIndex.toFixed(1)}` : '',
      badgeLabel ? `「${badgeLabel}」` : '',
    ]
      .filter(Boolean)
      .join('  /  '),
    bars: [video.sentTotal, video.receivedTotal],
    pills: pillWall.length ? pillWall : ['高频分享', '日常接梗', '默契同频'],
    footer: masked ? '分享图仅展示通用高频口头禅与兴趣标签' : '基于全年高频词、表情与分享视频统计',
  }

  // 05 · 连续火花与轨迹
  const streak = best?.longestMutualStreak ?? 0
  const streakStartStr = fmtMonthDay(best?.streakStart)
  const streakEndStr = fmtMonthDay(best?.streakEnd)
  const streakStartWin = dayRange(best?.streakStart)
  const streakEndWin = dayRange(best?.streakEnd)
  const lifecyclePts = analytics.lifecycle.points
  const stageSeq = lifecyclePts
    .map((p) => p.stage)
    .filter((s): s is string => !!s)
    .filter((s, i, a) => a[i - 1] !== s)
    .slice(0, 4)

  const streakDetails = streak
    ? [
        streakStartStr && streakEndStr
          ? `${streakStartStr}  至  ${streakEndStr} 每天都有来有回`
          : '这段时间里，每天都有双向回应',
        `全年与 ${label(best!.name, best!.convId)} 双向互动 ${best!.mutualActiveDays} 天`,
        ...(partner === undefined && spark.streakRanking.length > 1
          ? [
              '火花同行：' +
                spark.streakRanking
                  .slice(0, 3)
                  .map((s) => `${label(s.name, s.convId)} ${s.longestMutualStreak}天`)
                  .join(' · '),
            ]
          : stageSeq.length
            ? [`年度关系节拍：${stageSeq.join(' → ')}`]
            : []),
      ]
    : ['还没有同一天双向发言的连续记录']

  const card5: StoryCard = {
    slug: 'streak',
    year,
    heading,
    kicker: '陪伴火花 · 关系轨迹',
    title: sections[4]!,
    value: streak + ' 天',
    note: streak
      ? `与 ${label(best!.name, best!.convId)} 最长连续双向聊天`
      : '细水长流的日常联络，不靠打卡维系',
    curve:
      lifecyclePts.length >= 4
        ? { values: lifecyclePts.map((p) => p.messages), stages: stageSeq }
        : undefined,
    details: streakDetails,
    footer: '本地自然日双方均有发言计 1 天连续火花',
    evidence:
      streakStartWin && streakEndWin
        ? {
            label: `回看连续热聊期 (${streakStartStr}–${streakEndStr})`,
            startTs: streakStartWin.start,
            endTs: Math.min(streakEndWin.end, streakStartWin.start + 14 * 86400),
          }
        : undefined,
  }

  // 06 · 年度关键词与切片（结合结构化画像与本机心象，附高峰月对话切片）
  const prof = !masked ? cleanProfileExcerpt(extra?.profileText) : {}
  const personaKeyword =
    prof.tag ??
    (partner !== undefined
      ? spark.totalLateNightNights >= 12 || lateRatio >= 0.12
        ? '「深夜同频的守夜搭子」'
        : (myReply ?? 999) <= 240 && (rate ?? 0) >= 0.65
          ? '「事事有回应的默契知己」'
          : streak >= 20
            ? '「日日不断联的长情玩伴」'
            : stats.totals.shares >= 40
              ? '「把世界转发给彼此的人」'
              : '「细水长流的安心角落」'
      : lateRatio >= 0.12 || spark.totalLateNightNights >= 25
        ? '「夜晚才开场的灵感捕手」'
        : (rate ?? 0) >= 0.68 && stats.totals.shares >= 100
          ? '「温柔接住每句分享的人」'
          : streak >= 25
            ? '「把时间留给重要的人」'
            : '「热爱记录生活的行动派」')

  const personaSummary =
    prof.summary ??
    (partner !== undefined
      ? `${month} 月写下最密集的对白；全年 ${best?.mutualActiveDays ?? stats.totals.activeDays} 天有来有回，每句分享都有落点。`
      : `${stats.totals.activeDays} 个活跃日、${month} 月达到峰值；那些随口聊起的日常，拼成了你的 ${year}。`)

  const pickedQuotes = highlights(lines, names).map((l) => ({
    sender: l.mine ? '我' : label(l.sender, l.convId),
    text: masked ? l.safe : l.text,
    mine: l.mine,
  }))

  const card6: StoryCard = {
    slug: 'moments',
    year,
    heading,
    kicker: `年度关键词 · ${month} 月对话切片`,
    title: sections[5]!,
    value: personaKeyword,
    note: personaSummary,
    quotes: pickedQuotes,
    details: pickedQuotes.map((q) => `${q.sender}   ${q.text}`),
    footer: masked
      ? '原话已按白名单遮罩，本机关闭脱敏可对照原文'
      : '本机原文复盘视图（开启脱敏后可导出）',
    evidence: {
      label: `回看 ${month} 月代表性对话原话`,
      startTs: peakStart,
      endTs: peakEnd,
    },
  }

  return [card1, card2, card3, card4, card5, card6]
}

// 预览与导出共用同一画布，深色主题下导出的 PNG 也使用深色高对比海报配色，保证所见即所得。
const palettes = {
  light: [
    ['#fff0f3', '#c82d61', '#481b31', '#ffe0e8'],
    ['#eef1ff', '#4353b8', '#1b2252', '#dde3ff'],
    ['#fff4e5', '#b8501e', '#4f2414', '#ffe5c8'],
    ['#ecf5ff', '#2864ad', '#163358', '#d7eaff'],
    ['#ebf7f2', '#1f735f', '#133b34', '#d2efe4'],
    ['#f6effa', '#7c3a9d', '#331945', '#eadbf5'],
  ],
  dark: [
    ['#2a1820', '#f47da3', '#f9e3ea', '#3d222e'],
    ['#14192b', '#879bff', '#e2e7ff', '#202845'],
    ['#2a1d12', '#f3a163', '#f8e6d7', '#3c2919'],
    ['#15212f', '#78b0f5', '#ddeaf9', '#203247'],
    ['#13241f', '#66cba9', '#daf2e9', '#1d362e'],
    ['#221829', '#c98bf0', '#efe2f8', '#33233d'],
  ],
}

export function drawCard(el: HTMLCanvasElement, card: StoryCard, index: number, dark = false) {
  el.width = 1080
  el.height = 880
  const c = el.getContext('2d')!
  c.scale(2, 2)
  const W = 540,
    H = 440
  const [paper, accent, ink, surface] = palettes[dark ? 'dark' : 'light'][index % palettes.light.length]!

  // 1. 海报底色与柔和微光
  c.fillStyle = paper
  c.fillRect(0, 0, W, H)
  const grad = c.createLinearGradient?.(0, 0, W, H)
  if (grad && typeof grad.addColorStop === 'function') {
    grad.addColorStop(0, paper)
    grad.addColorStop(1, surface)
    c.fillStyle = grad
    c.fillRect(0, 0, W, H)
  }
  c.fillStyle = accent + '12'
  c.beginPath()
  c.arc(W - 42, 46, 110, 0, 2 * Math.PI)
  c.fill()

  const fontFam = '"Microsoft YaHei", "PingFang SC", sans-serif'
  function trimToWidth(text: string, max: number) {
    let short = text.slice(0, 110)
    while (short.length > 1 && c.measureText(short).width > max) short = short.slice(0, -1)
    return short + (short.length < text.length ? '…' : '')
  }

  function write(
    text: string,
    x: number,
    y: number,
    size: number,
    color = ink,
    bold = false,
    max = 472,
  ) {
    c.fillStyle = color
    c.font = (bold ? '600 ' : '400 ') + size + 'px ' + fontFam
    if (hasDouyinEmoji(text)) {
      drawTextWithEmojis(c, text, x, y, Math.round(size * 1.25), max)
      return
    }
    c.fillText(trimToWidth(text, max), x, y)
  }

  function writeWrapped(
    text: string,
    x: number,
    y: number,
    size: number,
    lineHeight: number,
    maxLines: number,
    color = ink,
    max = 472,
  ) {
    c.fillStyle = color
    c.font = '400 ' + size + 'px ' + fontFam
    const chars = Array.from(text)
    let cur = '',
      row = 0
    for (let i = 0; i < chars.length; i++) {
      const ch = chars[i]!
      const next = cur + ch
      const isClosingPunct = /^[，。！？、；：）》」]/.test(ch)
      if (c.measureText(next).width > max && cur && !isClosingPunct) {
        if (row === maxLines - 1) {
          c.fillText(trimToWidth(cur + chars.slice(i).join(''), max), x, y + row * lineHeight)
          return row + 1
        }
        c.fillText(cur, x, y + row * lineHeight)
        cur = ch
        row++
      } else {
        cur = next
      }
    }
    if (cur) c.fillText(cur, x, y + row * lineHeight)
    return row + 1
  }

  function box(x: number, y: number, w: number, h: number, r: number, fill: string) {
    c.fillStyle = fill
    c.beginPath()
    c.roundRect(x, y, w, h, r)
    c.fill()
  }

  // 2. 顶部刊头栏
  write(`${card.year}  /  ${card.heading}`, 34, 42, 15, accent, true, 360)
  box(432, 24, 74, 24, 12, accent + '20')
  write(`0${index + 1} / 06`, 447, 41, 13, accent, true, 64)
  c.fillStyle = accent + '2b'
  c.fillRect(34, 58, 472, 1)

  // 3. 章节标题与主视觉记忆数字
  write(`${card.title}  ·  ${card.kicker}`, 34, 88, 14, accent, true, 472)
  const heroSize = card.value.length > 12 ? 28 : card.value.length > 9 ? 33 : 38
  write(card.value, 32, 134, heroSize, ink, true, 476)

  if (card.slug === 'moments') {
    writeWrapped(card.note, 34, 164, 14.5, 21, 2, ink + 'cc', 472)
  } else {
    write(card.note, 34, 166, 14.5, ink + 'cc', false, 472)
  }

  // 4. 六种差异化数据可视化与卡片版式
  if (card.slug === 'trend' && card.bars) {
    const max = Math.max(1, ...card.bars)
    box(34, 184, 472, 144, 14, accent + '10')
    card.bars.forEach((v, i) => {
      const h = Math.max(4, (92 * v) / max)
      const x = 48 + i * 37.5
      const isPeak = i === card.peakIndex && v > 0
      c.fillStyle = isPeak ? accent : accent + '5c'
      c.beginPath()
      c.roundRect(x, 296 - h, 22, h, 5)
      c.fill()
      write(String(i + 1), x + (i + 1 >= 10 ? 3 : 7), 316, 12, isPeak ? accent : ink + 'aa', isPeak)
    })
    card.metrics?.forEach((m, i) => {
      const x = 34 + i * 242
      box(x, 340, 230, 56, 12, accent + '16')
      write(m.label, x + 14, 361, 12, accent, true, 202)
      write(m.value, x + 14, 383, 14.5, ink, true, 202)
    })
  } else if (card.slug === 'night' && card.bars) {
    const max = Math.max(1, ...card.bars)
    box(34, 184, 472, 144, 14, accent + '12')
    write('24 小时活跃谱（高亮为 23:00–04:00 深夜档）', 48, 204, 12, accent, true, 440)
    card.bars.forEach((v, h) => {
      const barH = Math.max(3, (78 * v) / max)
      const x = 48 + h * 18.6
      const isNight = h >= 23 || h <= 4
      c.fillStyle = isNight ? accent : accent + '4d'
      c.beginPath()
      c.roundRect(x, 298 - barH, 12.5, barH, 3)
      c.fill()
      if (h % 6 === 0 || h === 23) {
        write(String(h).padStart(2, '0'), x - 1, 316, 11, ink + '99')
      }
    })
    card.metrics?.forEach((m, i) => {
      const x = 34 + i * 242
      box(x, 340, 230, 56, 12, accent + '18')
      write(m.label, x + 14, 361, 12, accent, true, 202)
      write(m.value, x + 14, 383, 14.5, ink, true, 202)
    })
  } else if (card.slug === 'chemistry' && card.split) {
    box(34, 186, 472, 70, 14, accent + '12')
    write(card.split.leftLabel, 48, 209, 13.5, accent, true, 200)
    c.font = '600 13.5px ' + fontFam
    const rw = c.measureText(card.split.rightLabel).width
    write(card.split.rightLabel, 492 - rw, 209, 13.5, ink, true, 200)
    const totalW = 444
    const leftW = Math.round(totalW * card.split.leftRatio)
    box(48, 222, totalW, 18, 9, accent + '2e')
    box(48, 222, Math.max(16, leftW - 2), 18, 9, accent)

    card.metrics?.forEach((m, i) => {
      const col = i % 2,
        row = Math.floor(i / 2)
      const x = 34 + col * 242,
        y = 268 + row * 66
      box(x, y, 230, 56, 12, accent + '15')
      write(m.label, x + 14, y + 21, 12, accent, true, 202)
      write(m.value, x + 14, y + 43, 15, ink, true, 202)
    })
  } else if (card.slug === 'video' && card.bars) {
    box(34, 186, 472, 92, 14, accent + '12')
    const max = Math.max(1, ...card.bars)
    card.bars.forEach((v, i) => {
      const y = 216 + i * 36
      write((i ? '收到视频  ' : '发出视频  ') + v, 48, y, 14, ink, true, 150)
      box(196, y - 12, 294, 13, 6, accent + '24')
      box(196, y - 12, Math.max(8, (294 * v) / max), 13, 6, accent)
    })
    write('年度高频口头禅与兴趣切片', 36, 304, 12.5, accent, true, 460)
    let px = 34,
      py = 316
    ;(card.pills ?? []).forEach((pill) => {
      c.font = '600 13.5px ' + fontFam
      const measured = hasDouyinEmoji(pill)
        ? measureTextWithEmojis(c, pill, 17)
        : c.measureText(pill).width
      const pw = Math.min(220, Math.ceil(measured) + 26)
      if (px + pw > 506) {
        px = 34
        py += 38
      }
      if (py <= 362) {
        box(px, py, pw, 30, 15, accent + '1e')
        write(pill, px + 13, py + 20, 13.5, ink, true, pw - 18)
        px += pw + 10
      }
    })
  } else if (card.slug === 'streak') {
    let listStartY = 204
    if (card.curve && card.curve.values.length >= 4) {
      box(34, 184, 472, 96, 14, accent + '12')
      const vals = card.curve.values
      const max = Math.max(1, ...vals)
      const stepX = 432 / (vals.length - 1)
      c.strokeStyle = accent
      c.lineWidth = 2.5
      c.beginPath()
      vals.forEach((v, i) => {
        const x = 54 + i * stepX
        const y = 264 - (52 * v) / max
        if (i === 0) c.moveTo(x, y)
        else c.lineTo(x, y)
      })
      c.stroke()
      vals.forEach((v, i) => {
        if (v === max || i === 0 || i === vals.length - 1) {
          const x = 54 + i * stepX
          const y = 264 - (52 * v) / max
          c.fillStyle = accent
          c.beginPath()
          c.arc(x, y, 4, 0, 2 * Math.PI)
          c.fill()
        }
      })
      const stageText = card.curve.stages.length
        ? '关系节奏：' + card.curve.stages.join(' → ')
        : '全年互动热度曲线'
      write(stageText, 48, 203, 12, accent, true, 440)
      listStartY = 298
    }
    const rows = card.details?.length ? card.details : ['暂无可展示的连续记录']
    rows.slice(0, 3).forEach((s, i) => {
      const y = listStartY + i * 36
      box(34, y - 16, 472, 30, 10, accent + '14')
      c.fillStyle = accent
      c.beginPath()
      c.arc(50, y - 1, 4.5, 0, 2 * Math.PI)
      c.fill()
      write(s, 64, y + 4, 14, ink, false, 430)
    })
  } else {
    const quotes = card.quotes?.length
      ? card.quotes
      : [{ sender: '记忆', text: '暂无可展示的对话片段', mine: false }]
    quotes.slice(0, 3).forEach((q, i) => {
      const y = 204 + i * 64
      box(34, y, 472, 54, 12, q.mine ? accent + '20' : accent + '11')
      box(46, y + 14, 68, 24, 12, accent + '2c')
      write(q.sender, 56, y + 31, 12.5, accent, true, 52)
      write(q.text, 126, y + 32, 14.5, ink, false, 366)
    })
  }

  // 5. 底部品牌水印与口径说明
  write(`栖语 · ${card.footer}`, 34, 421, 11.5, ink + '88', false, 472)
}

export function exportCanvas(cards: HTMLCanvasElement[], selection?: number | number[]) {
  if (typeof selection === 'number') return cards[selection]!
  const picked = Array.isArray(selection)
    ? selection.map((i) => cards[i]).filter((c): c is HTMLCanvasElement => !!c)
    : cards
  const list = picked.length ? picked : cards
  if (list.length === 1) return list[0]!
  const page = document.createElement('canvas')
  page.width = list[0]!.width
  page.height = list.reduce((n, c) => n + c.height, 0)
  const ctx = page.getContext('2d')!
  list.forEach((card, i) => ctx.drawImage(card, 0, i * card.height))
  return page
}

// 所有导出按会话 ID 共用编号。同名且来源不明确时，不把原话误归给其中一位。
function contactLabels(stats: StatsData, masked: boolean, pair: boolean) {
  const byId = new Map<string, string>(),
    byName = new Map<string, string>()
  stats.contacts.forEach((c, i) => {
    const alias = '伙伴 ' + String(i + 1).padStart(2, '0')
    byId.set(c.id, alias)
    byName.set(c.name, byName.has(c.name) ? '伙伴' : alias)
  })
  return (name: string, id?: string) => {
    if (!masked) return name || (pair ? 'TA' : '伙伴')
    if (pair) return 'TA'
    return (id ? byId.get(id) : undefined) ?? byName.get(name) ?? '伙伴'
  }
}

export function companions(stats: StatsData, masked: boolean, pair: boolean) {
  const alias = contactLabels(stats, masked, pair)
  return {
    months: (stats.monthlyTopContacts ?? []).map((m) => ({
      month: Number(m.month.split('-')[1]),
      name: alias(m.name, m.convId),
      messages: m.messages,
      percent: Math.round(100 * m.share),
      streak: m.streak,
    })),
    friends: (stats.mostReciprocalContacts ?? []).slice(0, 5).map((m) => ({
      name: alias(m.name, m.convId),
      percent: Math.round(100 * m.reciprocityScore),
      days: m.activeDays,
    })),
  }
}

export function chapterFile(i: number) {
  return String(i + 1).padStart(2, '0') + '-' + sections[i] + '.png'
}

export function pngBlob(canvas: HTMLCanvasElement) {
  return new Promise<Blob>((resolve, reject) =>
    canvas.toBlob((b) => (b ? resolve(b) : reject(Error('无法生成图片'))), 'image/png'),
  )
}

// 保留原卡片全部内容。空余格以封面、接力轴、互动榜和统计摘要补齐。
export function collage(
  tiles: HTMLCanvasElement[],
  cards: StoryCard[],
  stats: StatsData,
  pair: boolean,
  side: 2 | 3,
  portrait: boolean,
) {
  if (!tiles.length || tiles.length > side * side) throw Error('请勾选 1 至 ' + side * side + ' 张卡片')
  const w = 1080,
    h = portrait ? 1440 : 1080,
    canvas = document.createElement('canvas')
  canvas.width = w * side
  canvas.height = h * side
  const ctx = canvas.getContext('2d')!
  const { months, friends } = companions(stats, true, pair)
  const info = [
    ['年度拾光', String(cards[0].year), cards[0].heading],
    [
      '每月陪伴接力',
      ...months.map((m) => m.month + ' 月     ' + m.name + '     ' + m.percent + '%'),
      ...(!months.length ? ['暂无私聊数据'] : []),
    ],
    [
      '有来有往',
      ...friends.map((m) => m.name + '     ' + m.percent + '%     ' + m.days + ' 天'),
      ...(!friends.length ? ['暂无满 50 条的双向私聊'] : []),
    ],
    ['活跃日', stats.totals.activeDays + ' 天'],
    ['视频分享', stats.totals.shares + ' 次'],
    ['照片', stats.totals.images + ' 张'],
    ['语音', stats.totals.voice + ' 条'],
    ['表情', stats.totals.emoji + ' 次'],
  ]
  const slots = side * side
  const offset = tiles.length < slots ? 1 : 0
  for (let n = 0; n < slots; n++) {
    ctx.save()
    ctx.translate((n % side) * w, Math.floor(n / side) * h)
    const idx = n - offset,
      tile = tiles[idx]
    const [bg, accent, ink] = palettes.light[n % 6]!
    ctx.fillStyle = '#ffffff'
    ctx.fillRect(0, 0, w, h)
    ctx.fillStyle = tile ? bg : n % 2 ? accent : ink
    ctx.beginPath()
    ctx.roundRect(10, 10, w - 20, h - 20, 52)
    ctx.fill()
    ctx.clip()
    if (tile) {
      const pad = (h - 880) / 2
      ctx.drawImage(tile, 0, pad)
      if (portrait) {
        ctx.fillStyle = accent
        ctx.font = '700 60px "Microsoft YaHei"'
        ctx.fillText(cards[idx].title, 68, 160)
        ctx.font = '500 38px "Microsoft YaHei"'
        ctx.fillText(cards[idx].kicker, 68, h - 125)
      }
    } else {
      const [title, ...lines] = info[n === 0 ? 0 : n - tiles.length]
      ctx.fillStyle = '#ffffff20'
      ctx.beginPath()
      ctx.arc(w - 58, h * 0.18, 334, 0, Math.PI * 2)
      ctx.fill()
      ctx.fillStyle = '#fff'
      ctx.font = '600 36px "Microsoft YaHei"'
      ctx.fillText('栖语    /    拾光', 75, 116)
      ctx.font = '700 78px "Microsoft YaHei"'
      ctx.fillText(title, 72, 250)
      const gap = Math.min(158, (h - 392) / Math.max(lines.length, 1))
      lines.forEach((line, i) => {
        ctx.font =
          (lines.length <= 2 && i === 0 ? '800 148px' : lines.length > 6 ? '500 39px' : '600 56px') +
          ' "Microsoft YaHei"'
        ctx.fillText(line, 78, (lines.length <= 2 ? h * 0.55 : 360) + i * gap, 920)
      })
    }
    ctx.restore()
  }
  return canvas
}
