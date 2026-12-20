import type {
  AppBridge,
  AppConfig,
  AvailableContact,
  ContactGroup,
  DailyMemoryCardsReport,
  DualYearComparison,
  EpisodeItem,
  InteractionAnalyticsReport,
  MemoryItem,
  Original,
  PersonRecord,
  ProfileData,
  ProfileScopeOptions,
  Session,
  StatsData,
  StatsFilterOptions,
  UpdateCheckResult,
  UserFact,
} from './types'

// 浏览器只演示交互，不访问磁盘、登录凭据或外部服务。
const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))
const names = [
  '小满',
  '阿远',
  '橘子汽水',
  '林小夏',
  '周末出逃计划',
  '小鹿',
  '山海之间',
  '可乐',
  '散步搭子,二组',
  '南星',
  '风铃',
  '秋刀鱼',
]
const conversations = names.map((name, i) => ({ id: String(i), name }))
const scales: Record<number, number> = { 2026: 1, 2025: 0.73, 2024: 0.46 }
const years = Object.keys(scales).map(Number).reverse()
const contactWeights = [24680, 18632, 12584, 9860, 7425, 5506, 4912, 4563, 3980, 3670, 3228, 3000]
const availableContactsList: AvailableContact[] = conversations.map((c, i) => ({
  ...c,
  messages: contactWeights[i]!,
  isGroup: c.name.includes('计划') || c.name.includes('二组'),
  platform: i === 3 ? 'wechat' : i === 5 ? 'qq' : i === 7 ? 'telegram' : 'douyin',
}))

let demoPersons: PersonRecord[] = []

function normalizeIds(ids?: string[] | null): string[] | null {
  if (ids == null) return null
  return [...new Set(ids.map((s) => s.trim()).filter(Boolean))].sort()
}

function profileScopeKey(opts?: ProfileScopeOptions): string {
  const norm = normalizeIds(opts?.convIds)
  const y = opts?.year ?? 'all'
  if (norm === null) return `all:${y}`
  if (!norm.length) return `empty:${y}`
  return `${norm.length === 1 ? 'single' : 'multi'}:${norm.join(',')}:${y}`
}

function stats(year: number | null, opts?: StatsFilterOptions): StatsData {
  const selectedIds = normalizeIds(opts?.convIds)
  if (selectedIds !== null && selectedIds.length === 0) {
    return {
      totals: {
        messages: 0,
        mine: 0,
        theirs: 0,
        charsMine: 0,
        charsTheirs: 0,
        contacts: 0,
        activeDays: 0,
        shares: 0,
        voice: 0,
        emoji: 0,
        images: 0,
        videos: 0,
      },
      monthly: [],
      heatmap: Array.from({ length: 7 }, () => Array(24).fill(0)),
      hours: Array(24).fill(0),
      lateNightRatio: 0,
      busiestDay: null,
      latestNight: null,
      contacts: [],
      topics: [],
      authors: [],
      words: [],
      emoji: [],
      commonShares: [],
      availableContacts: availableContactsList,
    }
  }

  const range = year ? [year] : [...years].reverse()
  const baseMonthly = range.flatMap((y) =>
    [6280, 8420, 7340, 10520, 9280, 11745, 15320, 12840, 9725, 12350, 14760, 8510].map((n, i) => {
      const amount = Math.round(n * scales[y]! * (y === 2026 ? 1 : 1 + Math.sin(i + y) * 0.22))
      const mine = Math.round(amount * (0.55 + 0.06 * Math.sin(i + y)))
      return { month: y + '-' + String(i + 1).padStart(2, '0'), mine, theirs: amount - mine }
    }),
  )
  const totalWeight = contactWeights.reduce((a, b) => a + b, 0)
  const selectedSet = selectedIds ? new Set(selectedIds) : null
  const scopeFactor = selectedSet
    ? conversations.reduce((acc, c, i) => acc + (selectedSet.has(c.id) ? contactWeights[i]! : 0), 0) /
      totalWeight
    : 1

  const monthly = baseMonthly.map((m) => {
    const mine = Math.round(m.mine * scopeFactor)
    const theirs = Math.round(m.theirs * scopeFactor)
    return { month: m.month, mine, theirs }
  })
  const messages = monthly.reduce((n, m) => n + m.mine + m.theirs, 0)
  const mineTotal = monthly.reduce((n, m) => n + m.mine, 0)
  const theirsTotal = messages - mineTotal
  const scale = messages / 127090
  const count = (n: number) => Math.round(n * scale)

  const contacts = conversations
    .map((contact, i) => {
      if (selectedSet && !selectedSet.has(contact.id)) return null
      const baseTotal = Math.round(
        contactWeights[i]! * (baseMonthly.reduce((a, b) => a + b.mine + b.theirs, 0) / 127090),
      )
      const mine = Math.round(baseTotal * (0.51 + 0.1 * Math.sin(i)))
      const theirs = baseTotal - mine
      const replySecs = i === 0 ? 180 : 120 + i * 95
      return {
        ...contact,
        messages: baseTotal,
        mine,
        activeDays: Math.round((265 - 13 * i) * range.length * 0.92),
        replyMinutes: Math.round(replySecs / 60),
        isGroup: availableContactsList[i]!.isGroup,
        charsMine: mine * 14,
        charsTheirs: theirs * 13,
        myStarts: Math.max(1, Math.round(baseTotal / 48)),
        theirStarts: Math.max(1, Math.round(baseTotal / 54)),
        myReplyMedianSecs: replySecs,
        theirReplyMedianSecs: replySecs + 45,
        myReplySamples: Math.max(4, Math.round(baseTotal / 30)),
        theirReplySamples: Math.max(4, Math.round(baseTotal / 32)),
        sharesSent: Math.round(baseTotal * 0.03),
        sharesReceived: Math.round(baseTotal * 0.025),
        longestStreak: Math.max(3, 42 - i * 3),
      }
    })
    .filter((x): x is NonNullable<typeof x> => x !== null)

  const weights = Array.from({ length: 168 }, (_, k) => {
    const hour = k % 24
    const base = [
      42, 22, 10, 3, 1, 1, 4, 10, 17, 21, 26, 38, 65, 48, 30, 26, 36, 50, 68, 79, 91, 103, 95, 68,
    ][hour]!
    return base * (1 + 0.33 * Math.sin(k * 9 + scale)) * (k >= 120 ? 1.2 : 1)
  })
  const sum = weights.reduce((a, b) => a + b)
  let left = messages
  const cells = weights.map((w, i) => {
    const n = i === 167 ? left : Math.round((w / sum) * messages)
    left -= n
    return n
  })
  const activeDaysBase = year ? { 2026: 328, 2025: 306, 2024: 254 }[year]! : 888
  const activeDays = selectedSet
    ? Math.min(activeDaysBase, Math.max(...contacts.map((c) => c.activeDays), 0))
    : activeDaysBase

  const heatmap = Array.from({ length: 7 }, (_, i) => cells.slice(24 * i, 24 * i + 24))
  const hours = Array.from({ length: 24 }, (_, h) => heatmap.reduce((acc, row) => acc + row[h]!, 0))
  const lateNightRatio = messages
    ? Number((hours.slice(0, 5).reduce((a, b) => a + b, 0) / messages).toFixed(3))
    : 0
  const topContactName = contacts[0]?.name ?? names[0]!
  const targetYear = year ?? 2026

  return {
    totals: {
      messages,
      mine: mineTotal,
      theirs: theirsTotal,
      charsMine: mineTotal * 14,
      charsTheirs: theirsTotal * 13,
      contacts: selectedSet ? contacts.length : year ? Math.round(86 * scales[year]!) : 119,
      activeDays,
      shares: count(6342),
      voice: count(1420),
      emoji: count(4860),
      images: count(2910),
      videos: count(780),
    },
    monthly,
    monthlyTopContacts: monthly.map((m,i)=>{
      const pool=contacts.filter(c=>!c.isGroup)
      const leader=pool[Math.floor(i/2)%pool.length]??contacts[0]
      const share=pool.length===1?1:.38
      return {month:m.month,convId:leader?.id??'',name:leader?.name??'',messages:Math.round((m.mine+m.theirs)*share),share,streak:pool.length===1?i+1:i%2+1}
    }),
    mostReciprocalContacts:contacts.filter(c=>!c.isGroup&&c.messages>=50).map(c=>({
      convId:c.id,name:c.name,messages:c.messages,activeDays:c.activeDays,reciprocityScore:1-Math.abs(2*c.mine-c.messages)/c.messages
    })).sort((a,b)=>b.reciprocityScore-a.reciprocityScore),
    contacts,
    heatmap,
    hours,
    lateNightRatio,
    busiestDay: messages
      ? {
          date: `${targetYear}-07-18`,
          count: Math.max(28, count(1240)),
          contact: topContactName,
        }
      : null,
    latestNight: messages
      ? {
          time: '03:42',
          date: `${targetYear}-03-14`,
          contact: topContactName,
        }
      : null,
    topics: ['旅行风景', '美食探店', '搞笑日常', '音乐现场', '萌宠趣事', '运动健身'].map((name, i) => ({
      name,
      sent: count(680 - 97 * i),
      received: count(512 - 58 * i),
    })),
    authors: ['追光日记', '一口云朵', '远方来信', '厨房一角'].map((s, i) => [s, count(184 - 37 * i)]),
    words: ['哈哈哈哈', '周末', '收到', '一起', '好呀', '出发', '下班', '好吃', '冲呀', '晚安'].map(
      (s, i) => [s, count(1680 - 148 * i)],
    ),
    emoji: [
      '[憨笑]',
      '[捂脸]',
      '[晚上好-早点睡]',
      '[早上好-太阳]',
      '[流泪]',
      '[晚上好-星星]',
      '[大笑]',
      '[续火花]',
    ].map((s, i) => [s, count(830 - i * 93)]),
    commonShares:
      selectedSet && selectedSet.size === 1
        ? [
            {
              itemId: 'demo-v1',
              title: '傍晚湖边骑行看橘子海日落',
              author: '追光日记',
              topic: '旅行风景',
              countMine: 2,
              countTheirs: 1,
            },
            {
              itemId: 'demo-v2',
              title: '藏在巷子里的手工酸种面包店',
              author: '一口云朵',
              topic: '美食探店',
              countMine: 1,
              countTheirs: 2,
            },
          ]
        : [],
    availableContacts: availableContactsList,
  }
}

const source = { sender: names[0]!, time: '2026-11-07 20:15', chunkId: 'lake' }
const answer = '你和**小满**约好周六去湖边骑车，下午四点在南门碰头，顺路拍日落。[1]'
let sessions: Session[] = [
  '上次约好去哪里玩？',
  '最近常分享的视频',
  '我的聊天习惯',
  '今年聊得最多的人',
].map((title, i) => ({
  id: String(i),
  title,
  messages: [
    { role: 'user', text: title },
    {
      role: 'assistant',
      text: [
        answer,
        '最常分享的是旅行风景和美食探店视频。',
        '你喜欢用短句，晚上八点以后最活跃。',
        '小满排在第一位，你们经常聊起周末计划。[1]',
      ][i]!,
      sources: i === 0 || i === 3 ? [source] : [],
    },
  ],
}))
const lines = [
  '周六去湖边骑车吧，四点南门见，还能拍日落。',
  '好呀，我带相机！',
  '附近有家新开的面包店',
  '等我看看地图',
  '上次去的时候还在装修呢',
  '那我们可以早点出发',
  '路上要不要带些水？',
  '我来准备吧',
]
function originals(before: number, after: number, sender = source.sender): Original[] {
  return Array.from({ length: before + after + 1 }, (_, i) => {
    const k = i - before
    const mine = k % 2 !== 0
    const minute = 1215 + k
    return {
      sender: mine ? '我' : sender,
      time: '2026-11-07 ' + Math.floor(minute / 60) + ':' + String(minute % 60).padStart(2, '0'),
      text: lines[(k + 80) % 8]!,
      mine,
      hit: k === 0,
    }
  })
}
let cfg: AppConfig = {
  llm: { model: 'deepseek-flash', baseUrl: 'https://api.deepseek.com' },
  privacy: { masking: true, includeGroups: false },
  embedding: { model: 'BAAI/bge-small-zh-v1.5', directory: '' },
  notifications: { dailyMemoryEnabled: false, fadingDays: 30 },
}

const initialProfileBody =
  '## 热爱记录的行动派\n\n你喜欢和朋友分享路上的风景，也乐于把随口一提的想法变成具体的周末计划。\n\n### 聊天风格\n\n- 习惯用简短的句子表达关心。\n- 喜欢在晚上分享音乐和旅行视频。'
const profileStore = new Map<
  string,
  { text: string; manualNotes: string; updatedAt: number; title: string }
>([
  [
    'all:all',
    {
      text: initialProfileBody,
      manualNotes: '喜欢骑行和摄影。',
      updatedAt: Math.floor(Date.parse('2026-12-15T19:32:00') / 1000),
      title: '全员心象',
    },
  ],
])
let contactGroups: ContactGroup[] = [
  {
    id: 'demo-g1',
    name: '周末出游搭子',
    convIds: ['0', '1', '3'],
    updatedAt: Math.floor(Date.parse('2026-12-15T19:32:00') / 1000),
  },
]

function scopeTitle(opts?: ProfileScopeOptions): string {
  const norm = normalizeIds(opts?.convIds)
  const suffix = opts?.year ? ` · ${opts.year}年` : ''
  if (norm === null) return `全员心象${suffix}`
  if (!norm.length) return '未选择对象'
  const picked = norm.map((id) => conversations.find((c) => c.id === id)?.name ?? id)
  if (picked.length === 1) return `我和${picked[0]}${suffix}`
  return `${picked.slice(0, 3).join('、')}${picked.length > 3 ? ` 等 ${picked.length} 人` : ''}${suffix}`
}

let builtAt = Date.parse('2026-12-15T19:32:00') / 1000
let demoStoryExportDir: string | null = null
let demoMemoryItems: MemoryItem[] = [
  {
    id: 'mi-demo-1',
    convId: '0',
    contactName: '小满',
    category: 'plan',
    summary: '周六去湖边骑车拍日落，四点南门见',
    quoteMsgId: 'msg-demo-1',
    quoteText: '周六去湖边骑车吧，四点南门见，还能拍日落。',
    ts: Math.floor(Date.parse('2026-10-12T21:16:00') / 1000),
    time: '2026-10-12 21:16',
    status: 'open',
  },
  {
    id: 'mi-demo-2',
    convId: '1',
    contactName: '阿远',
    category: 'promise',
    summary: '下次请你吃火锅，说到做到',
    quoteMsgId: 'msg-demo-2',
    quoteText: '下次请你吃火锅，说到做到！',
    ts: Math.floor(Date.parse('2026-09-20T20:40:00') / 1000),
    time: '2026-09-20 20:40',
    status: 'open',
  },
  {
    id: 'mi-demo-3',
    convId: '2',
    contactName: '橘子汽水',
    category: 'wishlist',
    summary: '种草了巷子口那家酸种面包店，好想去吃',
    quoteMsgId: 'msg-demo-3',
    quoteText: '种草了巷子口那家酸种面包店，好想去吃。',
    ts: Math.floor(Date.parse('2026-08-05T14:22:00') / 1000),
    time: '2026-08-05 14:22',
    status: 'open',
  },
  {
    id: 'mi-demo-4',
    convId: '3',
    contactName: '林小夏',
    category: 'recommendation',
    summary: '强烈推荐你看那部徒步纪录片',
    quoteMsgId: 'msg-demo-4',
    quoteText: '强烈推荐你看那部徒步纪录片，风景太治愈了。',
    ts: Math.floor(Date.parse('2025-11-18T22:10:00') / 1000),
    time: '2025-11-18 22:10',
    status: 'done',
  },
]
let demoUserFacts: UserFact[] = [
  {
    id: 'fact-demo-1',
    convId: '',
    contactName: null,
    content: '偏好清淡饮食，周末更喜欢户外散步或骑行',
    sourceSessionId: 'demo-seed',
    createdAt: Math.floor(Date.parse('2026-10-01T10:00:00') / 1000),
    enabled: true,
  },
]
const running = new Map<string, () => void>()
const mock: AppBridge = {
  async getOverview() {
    return { messages: stats(null).totals.messages, conversations: 119, vectors: 9820, builtAt, years }
  },
  async getStats(year, opts) {
    return stats(year, opts)
  },
  async getSlot(year, weekday, hour, opts) {
    const norm = normalizeIds(opts?.convIds)
    if (norm !== null && norm.length === 0) return []
    const sender = norm?.length
      ? (conversations.find((c) => c.id === norm[0])?.name ?? source.sender)
      : source.sender
    const date = new Date(year ?? 2026, 0, 1)
    date.setDate(1 + ((weekday + 8 - date.getDay()) % 7))
    return originals(0, 6, sender).map((o, i) => ({
      ...o,
      hit: false,
      time: date.toLocaleDateString('zh-CN') + ' ' + String(hour).padStart(2, '0') + ':' + (15 + i),
    }))
  },
  async getConfig() {
    return structuredClone(cfg)
  },
  async saveConfig(value) {
    cfg = {
      ...JSON.parse(JSON.stringify(value)),
      llm: {
        model: value.llm.model,
        baseUrl: value.llm.baseUrl,
        hasKey: !!value.llm.apiKey || value.llm.hasKey,
      },
    }
  },
  async listModels(llm) {
    await wait(300)
    return [...new Set([llm.model, '示例模型 A', '示例模型 B'].filter(Boolean))]
  },
  async testLlmConnection() {
    await wait(460)
    return { ok: true, message: '演示连接成功，未请求真实接口。' }
  },
  async checkUpdate(): Promise<UpdateCheckResult> {
    await wait(240)
    return {
      currentVersion: '0.2.0',
      latestVersion: '0.2.0',
      hasUpdate: false,
      releaseName: '栖语 v0.2.0',
      releaseNotes: '当前已是最新版本（预览模式未请求远端接口）。',
      releaseUrl: 'https://github.com/cin330/douyin_Agent/releases',
      publishedAt: '2026-12-20T08:00:00Z',
      installerAsset: null,
      checkedAt: Math.floor(Date.now() / 1000),
    }
  },
  async openReleaseUrl(url) {
    if (typeof window !== 'undefined') {
      window.open(url, '_blank', 'noopener,noreferrer')
    }
  },
  async getProfile(opts): Promise<ProfileData> {
    const norm = normalizeIds(opts?.convIds)
    if (norm !== null && norm.length === 0) {
      return {
        text: '',
        manualNotes: '',
        estimate: '请先选择至少一位联系人，再生成心象',
        title: '未选择对象',
        scopeType: 'empty',
        updatedAt: null,
        exists: false,
      }
    }
    const key = profileScopeKey(opts)
    const scopeType = norm === null ? 'all' : norm.length === 1 ? 'single' : 'multi'
    const stored = profileStore.get(key)
    const title = stored?.title ?? scopeTitle(opts)
    const estimate =
      scopeType === 'single'
        ? '共 6 段聊天窗口，其中 4 段命中缓存，需新提炼 2 段 · 演示不计费'
        : '共 18 段聊天窗口，其中 12 段命中缓存，需新提炼 6 段 · 演示不计费'
    return {
      text: stored?.text ?? '',
      manualNotes: stored?.manualNotes ?? '',
      estimate,
      title,
      scopeType,
      updatedAt: stored?.updatedAt ?? null,
      exists: !!stored,
    }
  },
  async saveProfile(text, opts) {
    const norm = normalizeIds(opts?.convIds)
    if (norm !== null && norm.length === 0) throw '未选择聊天对象，无法保存心象'
    const key = profileScopeKey(opts)
    const prev = profileStore.get(key)
    profileStore.set(key, {
      text,
      manualNotes: opts?.manualNotes ?? prev?.manualNotes ?? '',
      updatedAt: Math.floor(Date.now() / 1000),
      title: scopeTitle(opts),
    })
  },
  async listContactGroups() {
    return structuredClone(contactGroups)
  },
  async saveContactGroup(name, convIds, id) {
    const trimmed = name.trim()
    const norm = normalizeIds(convIds) ?? []
    if (!trimmed) throw '圈子名称不能为空'
    if (!norm.length) throw '请至少选择一位联系人再保存为圈子'
    const item: ContactGroup = {
      id: id || crypto.randomUUID(),
      name: trimmed,
      convIds: norm,
      updatedAt: Math.floor(Date.now() / 1000),
    }
    contactGroups = [item, ...contactGroups.filter((g) => g.id !== item.id)]
    return structuredClone(item)
  },
  async deleteContactGroup(id) {
    contactGroups = contactGroups.filter((g) => g.id !== id)
  },
  async listPersons() {
    return structuredClone(demoPersons)
  },
  async savePerson(name, convIds, opts) {
    const trimmed = name.trim()
    const norm = normalizeIds(convIds) ?? []
    if (!trimmed) throw '人物名称不能为空'
    if (!norm.length) throw '请至少关联一个平台会话'
    const item: PersonRecord = {
      id: opts?.id || `person:${crypto.randomUUID()}`,
      name: trimmed,
      note: opts?.note?.trim() ?? '',
      convIds: norm,
      conversations: norm.map((cid) => {
        const hit = availableContactsList.find((c) => c.id === cid)
        return {
          convId: cid,
          name: hit?.name ?? cid,
          platform: hit?.platform ?? 'douyin',
          isGroup: !!hit?.isGroup,
          messages: hit?.messages ?? 0,
        }
      }),
      updatedAt: Math.floor(Date.now() / 1000),
    }
    demoPersons = [item, ...demoPersons.filter((p) => p.id !== item.id)]
    return structuredClone(item)
  },
  async deletePerson(id) {
    demoPersons = demoPersons.filter((p) => p.id !== id)
  },
  async getInteractionAnalytics(year, opts): Promise<InteractionAnalyticsReport> {
    const selectedIds = normalizeIds(opts?.convIds)
    const granularity = opts?.granularity === 'month' ? 'month' : 'week'
    if (selectedIds !== null && selectedIds.length === 0) {
      return {
        videoResonance: {
          totalShares: 0,
          sentTotal: 0,
          receivedTotal: 0,
          overallResponseRate: null,
          overallMedianReplySecs: null,
          resonanceIndex: null,
          responseWindowSecs: 1800,
          minSamplesForIndex: 5,
          minSamplesForBadge: 3,
          formulaNote:
            '同频指数（0–100，至少 5 次分享才计算）= 回应率×50% + 双向均衡度×30% + 回应速度分×20%；主题标签需该主题 ≥ 3 次且 30 分钟内回应率 ≥ 50%。',
          caveatNote:
            '时间相邻（同会话 30 分钟内有另一方发言）仅说明有回应，无法证明认同或喜欢该视频。缺少主题的视频归入「未分类」。',
          topics: [],
          members: [],
          matrix: [],
          badges: [],
        },
        lifecycle: {
          granularity,
          sufficientHistory: false,
          minActiveBuckets: 4,
          minMessages: 20,
          currentStage: null,
          summaryNote: '当前筛选范围暂无聊天记录。',
          points: [],
          turningPoints: [],
        },
        spark: {
          localMethodologyNote:
            '以下连续互动天数（按本机自然日双方均有发言计）、深夜陪伴（23:00–次日 03:00，跨午夜计同一夜）与回复速度均由本地聊天记录独立计算，与抖音平台官方火花标识无关。',
          lateNightWindow: '23:00 – 次日 03:00',
          totalLateNightMessages: 0,
          totalLateNightNights: 0,
          streakRanking: [],
          lateNightRanking: [],
          replyComparison: [],
        },
      }
    }

    const baseStats = stats(year, opts)
    const activeContacts = baseStats.contacts
    const topics = [
      {
        topic: '搞笑日常',
        sent: 42,
        received: 38,
        sentResponded: 34,
        receivedResponded: 31,
        sentReplyMedianSecs: 95,
        receivedReplyMedianSecs: 120,
      },
      {
        topic: '美食探店',
        sent: 28,
        received: 26,
        sentResponded: 20,
        receivedResponded: 19,
        sentReplyMedianSecs: 180,
        receivedReplyMedianSecs: 165,
      },
      {
        topic: '旅行风景',
        sent: 24,
        received: 18,
        sentResponded: 16,
        receivedResponded: 12,
        sentReplyMedianSecs: 240,
        receivedReplyMedianSecs: 210,
      },
      {
        topic: '未分类',
        sent: 9,
        received: 6,
        sentResponded: 3,
        receivedResponded: 2,
        sentReplyMedianSecs: 420,
        receivedReplyMedianSecs: 360,
      },
    ].map((t) => ({
      ...t,
      sentResponseRate: t.sent ? Number((t.sentResponded / t.sent).toFixed(3)) : null,
      receivedResponseRate: t.received ? Number((t.receivedResponded / t.received).toFixed(3)) : null,
    }))
    const members = activeContacts.slice(0, 6).map((c, i) => {
      const sent = Math.max(4, Math.round((c.sharesSent ?? 12) * 0.4))
      const received = Math.max(3, Math.round((c.sharesReceived ?? 10) * 0.4))
      const sentResponded = Math.round(sent * (0.78 - i * 0.05))
      const receivedResponded = Math.round(received * (0.74 - i * 0.04))
      const median = 110 + i * 45
      return {
        convId: c.id,
        name: c.name,
        isGroup: !!c.isGroup,
        sent,
        received,
        sentResponded,
        receivedResponded,
        sentResponseRate: Number((sentResponded / sent).toFixed(3)),
        receivedResponseRate: Number((receivedResponded / received).toFixed(3)),
        medianReplySecs: median,
        resonanceIndex: Number((84.2 - i * 5.3).toFixed(1)),
        topTopics: [
          {
            topic: i % 2 === 0 ? '搞笑日常' : '美食探店',
            count: Math.max(4, Math.round((sent + received) * 0.45)),
          },
          { topic: '旅行风景', count: Math.max(3, Math.round((sent + received) * 0.3)) },
        ],
        badges: [
          {
            label: i % 2 === 0 ? '搞笑搭子' : '美食同好',
            topic: i % 2 === 0 ? '搞笑日常' : '美食探店',
            sampleCount: Math.max(4, Math.round((sent + received) * 0.45)),
            responseRate: 0.78,
            reason: `与 ${c.name} 互发 30 分钟内回应率 78%`,
          },
        ],
      }
    })
    const matrix = members.slice(0, 4).flatMap((m) =>
      topics.slice(0, 3).map((t, j) => {
        const s = Math.max(1, Math.round(m.sent / (j + 2)))
        const r = Math.max(1, Math.round(m.received / (j + 2)))
        const resp = Math.round((s + r) * (0.75 - j * 0.08))
        return {
          convId: m.convId,
          contactName: m.name,
          topic: t.topic,
          sent: s,
          received: r,
          responded: resp,
          responseRate: Number((resp / (s + r)).toFixed(3)),
        }
      }),
    )

    const baseYear = year ?? 2026
    const pointCounts =
      granularity === 'month'
        ? [180, 260, 420, 680, 910, 840, 610, 520, 460, 290, 170, 140]
        : [42, 68, 95, 165, 240, 310, 285, 210, 190, 175, 92, 48]
    const stageLabels = [
      '初识',
      '初识',
      '升温',
      '升温',
      '峰值',
      '峰值',
      '平稳',
      '平稳',
      '平稳',
      '平稳',
      '渐淡',
      '渐淡',
    ]
    const points = pointCounts.map((cnt, i) => {
      const start = Math.floor(
        new Date(
          baseYear,
          granularity === 'month' ? i : 0,
          granularity === 'month' ? 1 : 1 + i * 7,
        ).getTime() / 1000,
      )
      const span = granularity === 'month' ? 28 * 86400 : 7 * 86400 - 1
      const mine = Math.round(cnt * (0.48 + 0.08 * Math.sin(i)))
      const myStarts = Math.max(1, Math.round(cnt / 18))
      const theirStarts = Math.max(1, Math.round(cnt / 21))
      const period =
        granularity === 'month'
          ? `${baseYear}-${String(i + 1).padStart(2, '0')}`
          : `${baseYear}-W${String(i + 1).padStart(2, '0')}`
      const isTurning = i === 3 || i === 5 || i === 10
      return {
        period,
        startTs: start,
        endTs: start + span,
        messages: cnt,
        mine,
        theirs: cnt - mine,
        myStarts,
        theirStarts,
        initiativeRatio: Number((myStarts / (myStarts + theirStarts)).toFixed(3)),
        stage: stageLabels[i]!,
        isTurningPoint: isTurning,
        turningNote:
          i === 3
            ? `${period} 消息升至 ${cnt} 条（显著升温）`
            : i === 5
              ? `${period} 达到互动峰值（${cnt} 条消息）`
              : i === 10
                ? `${period} 消息回落至 ${cnt} 条（明显回落）`
                : null,
      }
    })

    const sparkStats = activeContacts.map((c, i) => ({
      convId: c.id,
      name: c.name,
      isGroup: !!c.isGroup,
      messages: c.messages,
      mutualActiveDays: Math.max(4, Math.round(c.activeDays * 0.72)),
      longestMutualStreak: Math.max(3, 38 - i * 4),
      streakStart: `${baseYear}-03-04`,
      streakEnd: `${baseYear}-04-10`,
      lateNightMessages: Math.max(0, Math.round(c.messages * (0.14 - i * 0.01))),
      lateNightMine: Math.max(0, Math.round(c.messages * 0.07)),
      lateNightTheirs: Math.max(0, Math.round(c.messages * 0.06)),
      lateNightNights: Math.max(1, 24 - i * 2),
      lateNightRatio: Number(Math.max(0.02, 0.14 - i * 0.01).toFixed(3)),
      myReplyMedianSecs: c.myReplyMedianSecs ?? 180 + i * 40,
      theirReplyMedianSecs: c.theirReplyMedianSecs ?? 220 + i * 50,
      myReplySamples: c.myReplySamples ?? 25,
      theirReplySamples: c.theirReplySamples ?? 22,
      replyGapSecs: (c.myReplyMedianSecs ?? 180) - (c.theirReplyMedianSecs ?? 220),
    }))

    return {
      videoResonance: {
        totalShares: 193,
        sentTotal: 103,
        receivedTotal: 90,
        overallResponseRate: 0.725,
        overallMedianReplySecs: 145,
        resonanceIndex: 82.6,
        responseWindowSecs: 1800,
        minSamplesForIndex: 5,
        minSamplesForBadge: 3,
        formulaNote:
          '同频指数（0–100，至少 5 次分享才计算）= 回应率×50% + 双向均衡度×30% + 回应速度分×20%；主题标签需该主题 ≥ 3 次且 30 分钟内回应率 ≥ 50%。',
        caveatNote:
          '时间相邻（同会话 30 分钟内有另一方发言）仅说明有回应，无法证明认同或喜欢该视频。缺少主题的视频归入「未分类」。',
        topics,
        members,
        matrix,
        badges: [
          {
            label: '搞笑搭子',
            topic: '搞笑日常',
            sampleCount: 80,
            responseRate: 0.813,
            reason: '「搞笑日常」共互发 80 次，30 分钟内回应 65 次（81%）',
          },
          {
            label: '美食同好',
            topic: '美食探店',
            sampleCount: 54,
            responseRate: 0.722,
            reason: '「美食探店」共互发 54 次，30 分钟内回应 39 次（72%）',
          },
        ],
      },
      lifecycle: {
        granularity,
        sufficientHistory: true,
        minActiveBuckets: 4,
        minMessages: 20,
        currentStage: '渐淡',
        summaryNote: `共覆盖 ${points.length} 个${granularity === 'month' ? '月' : '周'}，峰值在 ${points[5]!.period}（${points[5]!.messages} 条），当前处于「渐淡」阶段。`,
        points,
        turningPoints: points
          .filter((p) => p.isTurningPoint)
          .map((p) => ({
            period: p.period,
            startTs: p.startTs,
            endTs: p.endTs,
            kind: p.turningNote?.includes('峰值')
              ? '互动峰值'
              : p.turningNote?.includes('升温')
                ? '显著升温'
                : '明显回落',
            messages: p.messages,
            note: p.turningNote ?? '',
          })),
      },
      spark: {
        localMethodologyNote:
          '以下连续互动天数（按本机自然日双方均有发言计）、深夜陪伴（23:00–次日 03:00，跨午夜计同一夜）与回复速度均由本地聊天记录独立计算，与抖音平台官方火花标识无关。',
        lateNightWindow: '23:00 – 次日 03:00',
        totalLateNightMessages: sparkStats.reduce((a, b) => a + b.lateNightMessages, 0),
        totalLateNightNights: 42,
        streakRanking: [...sparkStats].sort((a, b) => b.longestMutualStreak - a.longestMutualStreak),
        lateNightRanking: [...sparkStats].sort((a, b) => b.lateNightMessages - a.lateNightMessages),
        replyComparison: sparkStats,
      },
    }
  },
  async getPeriodMessages(startTs, _endTs, opts) {
    const norm = normalizeIds(opts?.convIds)
    if (norm !== null && norm.length === 0) return []
    const sender = norm?.length
      ? (conversations.find((c) => c.id === norm[0])?.name ?? source.sender)
      : source.sender
    const d = new Date(startTs * 1000)
    const dayStr = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`
    return originals(0, 5, sender).map((o, i) => ({
      ...o,
      hit: false,
      time: `${dayStr} 20:${String(10 + i * 2).padStart(2, '0')}`,
    }))
  },
  async getDailyMemoryCards(opts): Promise<DailyMemoryCardsReport> {
    const norm = normalizeIds(opts?.convIds)
    const fadingDays = opts?.fadingDays ?? cfg.notifications?.fadingDays ?? 30
    const today = opts?.referenceDate || new Date().toISOString().slice(0, 10)
    if (norm !== null && norm.length === 0) {
      return {
        referenceDate: today,
        thresholds: { fadingDays, minHistoryMessages: 30, minOnThisDayMessages: 2 },
        onThisDay: [],
        fadingContacts: [],
      }
    }
    const mmdd = today.slice(5)
    const pickName = (id: string) => conversations.find((c) => c.id === id)?.name ?? '小满'
    const otdIds = norm?.length ? norm.slice(0, 2) : ['0', '1']
    const fadeIds = norm?.length ? norm.slice(0, 2) : ['2', '3']
    return {
      referenceDate: today,
      thresholds: { fadingDays, minHistoryMessages: 30, minOnThisDayMessages: 2 },
      onThisDay: otdIds.map((id, i) => {
        const y = 2025 - i
        const startTs = Math.floor(new Date(`${y}-${mmdd}T20:00:00`).getTime() / 1000) || 1735689600
        return {
          id: `otd:${y}-${mmdd}:${id}`,
          year: y,
          yearsAgo: 2026 - y,
          date: `${y}-${mmdd}`,
          isLeapDay: mmdd === '02-29',
          convId: id,
          contactName: pickName(id),
          messageCount: 18 - i * 5,
          startTs,
          endTs: startTs + 3600,
          preview:
            i === 0 ? '周六去湖边骑车吧，四点南门见，还能拍日落。' : '那家新开的面包店居然还在排队！',
        }
      }),
      fadingContacts: fadeIds.map((id, i) => {
        const daysSilent = fadingDays + 12 + i * 19
        const lastTs = Math.floor(Date.now() / 1000) - daysSilent * 86400
        return {
          id: `fade:${id}`,
          convId: id,
          contactName: pickName(id),
          totalMessages: 860 - i * 240,
          lastTs,
          lastDate: new Date(lastTs * 1000).toISOString().slice(0, 10),
          daysSilent,
          lastWindowStartTs: lastTs - 3600,
          lastWindowEndTs: lastTs + 3600,
        }
      }),
    }
  },
  async takePendingDailyReminder() {
    return null
  },
  async listMemoryItems(opts) {
    const ids = normalizeIds(opts?.convIds)
    return structuredClone(
      demoMemoryItems.filter((it) => {
        if (ids !== null && !ids.includes(it.convId)) return false
        if (opts?.category && it.category !== opts.category) return false
        if (opts?.status && it.status !== opts.status) return false
        return true
      }),
    ).slice(0, opts?.limit ?? 100)
  },
  async updateMemoryItemStatus(id, status) {
    const hit = demoMemoryItems.find((it) => it.id === id)
    if (hit) hit.status = status
  },
  async deleteMemoryItem(id) {
    demoMemoryItems = demoMemoryItems.filter((it) => it.id !== id)
  },
  async extractMemoryItems() {
    await wait(240)
    return 0
  },
  async listEpisodes(year, opts): Promise<EpisodeItem[]> {
    const ids = normalizeIds(opts?.convIds)
    const all: EpisodeItem[] = [
      {
        id: 'ep-demo-1',
        convId: '0',
        contactName: '小满',
        startTs: Math.floor(Date.parse('2026-10-12T21:10:00') / 1000),
        endTs: Math.floor(Date.parse('2026-10-12T21:40:00') / 1000),
        startTime: '2026-10-12 21:10',
        endTime: '2026-10-12 21:40',
        msgCount: 14,
        title: '2026-10-12 · 湖边 / 骑车 / 日落',
        summary: '小满: 周六去湖边骑车吧，四点南门见；我: 好呀，顺路带相机拍日落',
      },
      {
        id: 'ep-demo-2',
        convId: '1',
        contactName: '阿远',
        startTs: Math.floor(Date.parse('2025-09-20T20:20:00') / 1000),
        endTs: Math.floor(Date.parse('2025-09-20T21:05:00') / 1000),
        startTime: '2025-09-20 20:20',
        endTime: '2025-09-20 21:05',
        msgCount: 11,
        title: '2025-09-20 · 火锅 / 周末 / 咖啡',
        summary: '阿远: 下次请你吃火锅，说到做到；我: 那我先挑家安静的店',
      },
    ]
    return all.filter((ep) => {
      if (ids !== null && !ids.includes(ep.convId)) return false
      if (year && !ep.startTime.startsWith(String(year))) return false
      return true
    })
  },
  async compareYears(yearA, yearB, opts): Promise<DualYearComparison> {
    const a = stats(yearA, opts)
    const b = stats(yearB, opts)
    const msgDiff = b.totals.messages - a.totals.messages
    const pct = a.totals.messages > 0 ? Math.round((msgDiff / a.totals.messages) * 1000) / 10 : null
    const keyA = profileScopeKey({ convIds: opts?.convIds, year: yearA })
    const keyB = profileScopeKey({ convIds: opts?.convIds, year: yearB })
    const profA = profileStore.get(keyA)
    const profB = profileStore.get(keyB)
    const missingProfileYears: number[] = []
    if (!profA && a.totals.messages > 0) missingProfileYears.push(yearA)
    if (!profB && b.totals.messages > 0) missingProfileYears.push(yearB)
    const contactName =
      opts?.convIds?.length === 1
        ? (conversations.find((c) => c.id === opts.convIds?.[0])?.name ?? '小满')
        : '小满'
    const cid = opts?.convIds?.[0] ?? '0'
    return {
      yearA,
      yearB,
      statsA: {
        year: yearA,
        messages: a.totals.messages,
        mine: Math.round(a.totals.messages * 0.48),
        theirs: Math.round(a.totals.messages * 0.52),
        activeDays: a.totals.activeDays,
        contacts: a.totals.contacts,
        shares: a.totals.shares,
        lateNightRatio: 0.14,
        topWords: a.words.slice(0, 6),
        topTopics: a.topics.slice(0, 4).map((t) => [t.name, t.sent + t.received]),
      },
      statsB: {
        year: yearB,
        messages: b.totals.messages,
        mine: Math.round(b.totals.messages * 0.51),
        theirs: Math.round(b.totals.messages * 0.49),
        activeDays: b.totals.activeDays,
        contacts: b.totals.contacts,
        shares: b.totals.shares,
        lateNightRatio: 0.11,
        topWords: b.words.slice(0, 6),
        topTopics: b.topics.slice(0, 4).map((t) => [t.name, t.sent + t.received]),
      },
      delta: {
        messagesDiff: msgDiff,
        messagesPct: pct,
        activeDaysDiff: b.totals.activeDays - a.totals.activeDays,
        sharesDiff: b.totals.shares - a.totals.shares,
        lateNightRatioDiff: -0.03,
      },
      profileA: profA
        ? {
            year: yearA,
            title: profA.title,
            contentMd: profA.text,
            manualNotes: profA.manualNotes,
            updatedAt: profA.updatedAt,
          }
        : null,
      profileB: profB
        ? {
            year: yearB,
            title: profB.title,
            contentMd: profB.text,
            manualNotes: profB.manualNotes,
            updatedAt: profB.updatedAt,
          }
        : null,
      missingProfileYears,
      highlightsA: [
        {
          convId: cid,
          contactName,
          sender: contactName,
          ts: Math.floor(Date.parse(`${yearA}-05-12T21:15:00`) / 1000),
          time: `${yearA}-05-12 21:15`,
          text: `${yearA} 年初夏聊起第一次去湖边散步的计划。`,
          mine: false,
        },
      ],
      highlightsB: [
        {
          convId: cid,
          contactName,
          sender: '我',
          ts: Math.floor(Date.parse(`${yearB}-10-12T21:18:00`) / 1000),
          time: `${yearB}-10-12 21:18`,
          text: `${yearB} 年秋天已经养成一起骑车看日落的默契。`,
          mine: true,
        },
      ],
    }
  },
  async listUserFacts(opts) {
    return structuredClone(
      demoUserFacts.filter((f) => {
        if (opts?.convId !== undefined && f.convId !== opts.convId) return false
        if (opts?.includeDisabled === false && !f.enabled) return false
        return true
      }),
    )
  },
  async saveUserFact(input) {
    const content = input.content.trim()
    if (!content) throw '事实内容不能为空'
    const cid = input.convId?.trim() ?? ''
    const existing = input.id ? demoUserFacts.find((f) => f.id === input.id) : undefined
    const contactName = cid ? (conversations.find((c) => c.id === cid)?.name ?? cid) : null
    if (existing) {
      existing.convId = cid
      existing.contactName = contactName
      existing.content = content
      existing.enabled = input.enabled ?? existing.enabled
      return structuredClone(existing)
    }
    const created: UserFact = {
      id: crypto.randomUUID(),
      convId: cid,
      contactName,
      content,
      sourceSessionId: input.sourceSessionId ?? '',
      createdAt: Math.floor(Date.now() / 1000),
      enabled: input.enabled ?? true,
    }
    demoUserFacts = [created, ...demoUserFacts]
    return structuredClone(created)
  },
  async toggleUserFact(id, enabled) {
    const hit = demoUserFacts.find((f) => f.id === id)
    if (hit) hit.enabled = enabled
  },
  async deleteUserFact(id) {
    demoUserFacts = demoUserFacts.filter((f) => f.id !== id)
  },
  async getReport(year) {
    const data = stats(year)
    return `<!doctype html><html lang="zh-CN"><meta charset="utf-8"><title>拾光 · ${year}（演示）</title>
   <style>body{margin:auto;padding:7%;max-width:750px;font:16px/1.8 system-ui;color:#30232c;background:linear-gradient(#ffe1ee,white)}b{color:#b92360}section{display:flex;align-items:end;height:160px;gap:2%}div{flex:1;text-align:center;color:#806372;font-size:12px}i{display:block;background:#3987e5;border-radius:5px}@media(prefers-color-scheme:dark){html{background:#131313}body{color:#eee;background:linear-gradient(#29191f,#131313)}b{color:#ffa3c4}div{color:#bbb}}</style>
   <small>栖语 · 拾光 · 演示数据</small><h1>${year}，写在对话里的时光</h1>
   <p>这一年，你在 <b>${data.totals.activeDays}</b> 天里，与 <b>${data.totals.contacts}</b> 位朋友交换了 <b>${data.totals.messages.toLocaleString()}</b> 条消息，分享了 <b>${data.totals.shares}</b> 次视频。</p>
   <h3>每月消息</h3><section>${data.monthly.map((m, i) => `<div title="${m.mine + m.theirs} 条"><i style="height:${(m.mine + m.theirs) / 120}px"></i>${i + 1}月</div>`).join('')}</section>
   <h3>最常联系的人</h3>${data.contacts
     .slice(0, 3)
     .map((c) => c.name + ' · ' + c.messages + ' 条')
     .join('　')}
   <p>愿你在新的一年里，依然有说走就走的勇气，也有随时分享好心情的朋友。</p></html>`
  },
  async exportReport(year) {
    const a = document.createElement('a')
    a.href = URL.createObjectURL(new Blob([await mock.getReport(year)], { type: 'text/html' }))
    a.download = `拾光-${year}-演示.html`
    a.click()
    setTimeout(() => URL.revokeObjectURL(a.href), 3000)
    return `拾光-${year}-演示.html`
  },
  async getStoryExportDir() {
    return {
      customDir: demoStoryExportDir,
      effectiveDir: demoStoryExportDir ?? '浏览器默认下载目录',
      defaultDir: '浏览器默认下载目录',
    }
  },
  async setStoryExportDir(dir) {
    demoStoryExportDir = dir?.trim() ? dir.trim() : null
    return {
      customDir: demoStoryExportDir,
      effectiveDir: demoStoryExportDir ?? '浏览器默认下载目录',
      defaultDir: '浏览器默认下载目录',
    }
  },
  async chooseDirectory() {
    return null
  },
  async listSessions() {
    return structuredClone(sessions)
  },
  async deleteSession(id) {
    sessions = sessions.filter((s) => s.id !== id)
  },
  async getChunkContext(id, b = 0, a = 0) {
    return originals(b, a, id.split(':')[1])
  },
  async askStream(req, emit) {
    const name = conversations.find((c) => c.id === req.contacts?.[0])?.name ?? source.sender
    const sources = [{ ...source, sender: name, chunkId: 'lake:' + name }]
    const reply = req.replyInStyle
      ? '可以这样回：\n\n1. 好呀，四点见！\n2. 走起，我带相机～\n3. 好！一起去拍日落吧。'
      : answer.replace(source.sender, name)
    const entry = sessions.find((s) => s.id === req.sessionId) ?? {
      id: req.sessionId,
      title: req.question.slice(0, 20),
      messages: [],
    }
    sessions = [entry, ...sessions.filter((s) => s !== entry)]
    entry.messages.push({ role: 'user', text: req.question })
    emit({ type: 'meta', sources, skills: req.skills, note: '示例回答，未调用模型' })
    let index = 0
    const timer = setInterval(() => {
      emit({ type: 'delta', text: reply.slice(index, (index += 2)) })
      if (index >= reply.length) {
        clearInterval(timer)
        entry.messages.push({ role: 'assistant', text: reply, sources, skills: req.skills })
        if (!req.replyInStyle && /记住|记一下|其实我|我现在在|我不吃/.test(req.question)) {
          emit({
            type: 'memorySuggestion',
            suggestionId: crypto.randomUUID(),
            convId: req.contacts?.length === 1 ? req.contacts[0]! : '',
            content:
              req.question.replace(/^(请|帮我)?(记住|记一下)[：:，,]?/, '').trim() || req.question,
            reason: '你主动补充了一条背景事实',
            sourceSessionId: req.sessionId,
          })
        }
        emit({ type: 'done', messageId: crypto.randomUUID() })
      }
    }, 65)
    return () => clearInterval(timer)
  },
  async login() {
    await wait(520)
  },
  async listConversations() {
    return conversations
  },
  async chooseFiles() {
    return []
  },
  async startTask(req, emit) {
    const taskId = crypto.randomUUID()
    let progress = 0
    const totalChunks = 3900
    const timer = setInterval(() => {
      progress += 4
      const done = progress >= 100
      const clamped = Math.min(100, progress)
      if (done) {
        clearInterval(timer)
        running.delete(taskId)
        if (req.kind === 'profile') {
          const opts = { convIds: req.convIds, year: req.year }
          const key = profileScopeKey(opts)
          const prev = profileStore.get(key)
          const title = scopeTitle(opts)
          profileStore.set(key, {
            text: `# ${title}\n\n${initialProfileBody}`,
            manualNotes: prev?.manualNotes ?? '',
            updatedAt: Math.floor(Date.now() / 1000),
            title,
          })
        } else builtAt = Date.now() / 1000
      }
      if (req.kind === 'profile') {
        const steps = ['提取聊天片段', '总结聊天习惯', '生成心象']
        emit({
          taskId,
          progress: clamped,
          status: done ? 'done' : 'running',
          step: done ? '心象已生成' : steps[Math.min(2, Math.floor(clamped / 34))]!,
          remaining: done ? undefined : '约 ' + Math.ceil((100 - clamped) / 16) + ' 秒',
        })
        return
      }
      const phase = done
        ? 'ready'
        : clamped < 24
          ? 'importing'
          : clamped < 40
            ? 'fts_ready'
            : 'embedding'
      const processed = Math.round((clamped / 100) * totalChunks)
      const step = done
        ? '记忆空间已全部就绪'
        : phase === 'importing'
          ? req.kind === 'sync'
            ? '正在同步抖音会话'
            : '正在导入本地消息'
          : phase === 'fts_ready'
            ? '关键词索引已就绪，正在切分对话片段'
            : '正在构建语义向量索引'
      emit({
        taskId,
        progress: clamped,
        status: done ? 'done' : 'running',
        step,
        phase,
        done: phase === 'embedding' || done ? processed : undefined,
        total: phase === 'embedding' || done ? totalChunks : undefined,
        speed: phase === 'embedding' ? '65.2 个片段/秒' : undefined,
        remaining: done ? undefined : '约 ' + Math.ceil((100 - clamped) / 10) + ' 秒',
        hint:
          phase === 'fts_ready'
            ? '已可查看统计与关键词检索'
            : phase === 'embedding'
              ? '已完成部分语义检索，你可以继续浏览记忆空间'
              : undefined,
      })
    }, 120)
    running.set(taskId, () => {
      clearInterval(timer)
      emit({
        taskId,
        progress,
        status: 'cancelled',
        step: '任务已安全停止（已完成进度已保存，可随时断点续跑）',
        phase: progress >= 40 ? 'embedding' : progress >= 24 ? 'fts_ready' : 'importing',
      })
    })
    return taskId
  },
  async cancelTask(taskId) {
    running.get(taskId)?.()
    running.delete(taskId)
  },
  // Phase 8 & 自定义数据存放位置（演示桩实现）
  async getDataLocation() {
    return {
      currentDir: demoDataLocation.currentDir,
      defaultDir: 'data',
      customDir: demoDataLocation.customDir,
      envOverridden: false,
    }
  },
  async changeDataLocation(targetDir, migrate) {
    const prev = demoDataLocation.currentDir
    demoDataLocation.currentDir = targetDir
    demoDataLocation.customDir = targetDir
    return {
      currentDir: targetDir,
      previousDir: prev,
      migratedFiles: migrate ? 18 : 0,
      migratedBytes: migrate ? 42_800_000 : 0,
      requiresRestart: false,
    }
  },
  async resetDataLocation(migrate) {
    const prev = demoDataLocation.currentDir
    demoDataLocation.currentDir = 'data'
    demoDataLocation.customDir = null
    return {
      currentDir: 'data',
      previousDir: prev,
      migratedFiles: migrate ? 18 : 0,
      migratedBytes: migrate ? 42_800_000 : 0,
      requiresRestart: false,
    }
  },
  async getAppLockStatus() {
    return { ...demoLockState }
  },
  async setAppLockPassword(opts) {
    if (demoLockState.configured && demoLockPassword && opts.currentPassword !== demoLockPassword) {
      throw '当前应用锁密码不正确'
    }
    if ((opts.newPassword ?? '').length < 4) throw '应用锁密码长度至少需要 4 个字符'
    demoLockPassword = opts.newPassword
    demoLockState.configured = true
    demoLockState.locked = false
    if (opts.autoLockMinutes !== undefined) demoLockState.autoLockMinutes = opts.autoLockMinutes
    if (opts.windowsHelloEnabled !== undefined) {
      demoLockState.windowsHelloEnabled = opts.windowsHelloEnabled
    }
    return { ...demoLockState }
  },
  async updateAppLockSettings(autoLockMinutes, windowsHelloEnabled) {
    demoLockState.autoLockMinutes = autoLockMinutes
    demoLockState.windowsHelloEnabled = windowsHelloEnabled
    return { ...demoLockState }
  },
  async disableAppLock(currentPassword) {
    if (demoLockPassword && currentPassword !== demoLockPassword) throw '当前应用锁密码不正确'
    demoLockPassword = ''
    demoLockState.configured = false
    demoLockState.locked = false
    return { ...demoLockState }
  },
  async lockApp() {
    if (!demoLockState.configured) throw '尚未设置应用锁密码'
    demoLockState.locked = true
    return { ...demoLockState }
  },
  async unlockAppWithPassword(password) {
    if (demoLockPassword && password !== demoLockPassword) throw '应用锁密码不正确，请重新输入'
    demoLockState.locked = false
    return { ...demoLockState }
  },
  async unlockAppWithWindowsHello() {
    demoLockState.locked = false
    return { ...demoLockState }
  },
  async forgotAppLockReset(confirmed) {
    if (!confirmed) throw '请先确认重置提示'
    demoLockPassword = ''
    demoLockState.configured = false
    demoLockState.locked = false
    return { clearedSecrets: true, clearedCollector: true, preservedDatabase: true }
  },
  async getGovernanceSettings() {
    return structuredClone(demoGovernance)
  },
  async saveGovernanceSettings(settings) {
    demoGovernance = structuredClone(settings)
    return structuredClone(demoGovernance)
  },
  async applyWindowCloseAction() {},
  async getStorageUsage() {
    return {
      dataDir: demoDataLocation.currentDir,
      totalBytes: 186_400_000 + demoReclaimableBytes,
      reclaimableBytes: demoReclaimableBytes,
      categories: [
        {
          id: 'db',
          label: '主数据库与向量索引',
          description: 'app.db（聊天记录、心象、承诺与向量索引，受保护不可自动清理）',
          path: `${demoDataLocation.currentDir}/app.db`,
          bytes: 48_200_000,
          fileCount: 1,
          reclaimable: false,
        },
        {
          id: 'media',
          label: '本地照片与表情包',
          description: 'SHA-256 去重缓存的图片与贴纸（受保护不可自动清理）',
          path: `${demoDataLocation.currentDir}/media`,
          bytes: 16_500_000,
          fileCount: 142,
          reclaimable: false,
        },
        {
          id: 'models',
          label: '本地 Candle 向量模型',
          description: '本地语义检索模型权重文件',
          path: `${demoDataLocation.currentDir}/models`,
          bytes: 95_400_000,
          fileCount: 3,
          reclaimable: false,
        },
        {
          id: 'collector',
          label: '采集配置与中转缓存',
          description: '浏览器登录态与采集导出中转文件',
          path: `${demoDataLocation.currentDir}/collector`,
          bytes: 18_300_000,
          fileCount: 24,
          reclaimable: true,
        },
        {
          id: 'reports',
          label: '拾光导出与离线报告',
          description: '已导出的年度海报、分享图与离线 HTML 报告',
          path: `${demoDataLocation.currentDir}/reports`,
          bytes: 8_000_000,
          fileCount: 6,
          reclaimable: false,
        },
        {
          id: 'logs',
          label: '运行日志与临时文件',
          description: '诊断日志、更新包缓存与原子写临时文件（可安全一键清理）',
          path: `${demoDataLocation.currentDir}/logs`,
          bytes: demoReclaimableBytes,
          fileCount: demoReclaimableBytes > 0 ? 5 : 0,
          reclaimable: true,
        },
      ],
    }
  },
  async clearReclaimableCache() {
    const freed = demoReclaimableBytes
    demoReclaimableBytes = 0
    return {
      removedFiles: freed > 0 ? 5 : 0,
      freedBytes: freed,
      remainingReclaimableBytes: 0,
    }
  },
  async runDiagnostics() {
    return {
      checkedAt: Math.floor(Date.now() / 1000),
      overall: 'ok',
      items: [
        {
          id: 'storage_db',
          title: '数据目录读写与数据库完整性',
          status: 'ok',
          summary: '数据目录可写，app.db 完整性检查通过',
          detail: `当前目录：${demoDataLocation.currentDir}`,
          fixHint: '',
        },
        {
          id: 'local_model',
          title: '本地 Candle 向量模型与精度',
          status: 'ok',
          summary: 'BAAI/bge-small-zh-v1.5（配置精度：FP32，FP32 权重就绪）',
          detail: '演示环境模拟就绪',
          fixHint: '',
        },
        {
          id: 'collector_sidecar',
          title: '采集 Sidecar Python 与运行库',
          status: 'ok',
          summary: '独立采集 Python 运行时与核心 DLL 校验通过',
          detail: '演示环境模拟就绪',
          fixHint: '',
        },
        {
          id: 'network_llm',
          title: '网络代理与对话模型连通性',
          status: 'ok',
          summary: '对话模型连接正常（演示模式）',
          detail: `代理策略：${demoGovernance.network.mode}`,
          fixHint: '',
        },
        {
          id: 'global_shortcut',
          title: '随手帮回全局快捷键',
          status: 'ok',
          summary: '已成功注册全局快捷键：Ctrl+Alt+R',
          detail: '演示模式模拟就绪',
          fixHint: '',
        },
      ],
    }
  },
  async downloadUpdateInstaller(asset, expectedSha256, onProgress) {
    for (const pct of [20, 55, 85, 100]) {
      onProgress({
        downloadedBytes: Math.round((asset.size * pct) / 100),
        totalBytes: asset.size,
        percent: pct,
        sourceLabel: 'GitHub 官方直连（演示）',
        status: pct === 100 ? '下载完成，SHA-256 校验通过' : '正在下载…',
      })
      await wait(140)
    }
    return {
      filePath: `data/updates/${asset.name}`,
      fileName: asset.name,
      bytes: asset.size,
      sha256: expectedSha256 || 'demo'.repeat(16),
      verified: true,
      sourceLabel: 'GitHub 官方直连（演示）',
    }
  },
  async launchUpdateInstaller() {},
  async listSyncSchedules() {
    return structuredClone(demoSchedules)
  },
  async saveSyncSchedule(input) {
    const now = Math.floor(Date.now() / 1000)
    const id = input.id || `sched-${crypto.randomUUID().slice(0, 8)}`
    const rec = {
      id,
      name: input.name,
      convNames: [...input.convNames],
      frequency: input.frequency,
      hour: input.hour,
      weekday: input.frequency === 'weekly' ? (input.weekday ?? 1) : null,
      enabled: input.enabled,
      autoBuild: input.autoBuild,
      lastRunAt: null,
      nextRunAt: now + 3600 * 6,
      updatedAt: now,
    }
    const idx = demoSchedules.findIndex((s) => s.id === id)
    if (idx >= 0) demoSchedules[idx] = rec
    else demoSchedules.unshift(rec)
    return structuredClone(rec)
  },
  async toggleSyncSchedule(id, enabled) {
    const found = demoSchedules.find((s) => s.id === id)
    if (!found) return false
    found.enabled = enabled
    return true
  },
  async deleteSyncSchedule(id) {
    const idx = demoSchedules.findIndex((s) => s.id === id)
    if (idx < 0) return false
    demoSchedules.splice(idx, 1)
    return true
  },
  async listSyncRuns() {
    return structuredClone(demoSyncRuns)
  },
  async retrySyncRunFailed(runId, onProgress) {
    const run = demoSyncRuns.find((r) => r.id === runId)
    const failed = run?.attempts.filter((a) => a.status !== 'ok').map((a) => a.convName) ?? []
    if (!failed.length) throw '该次同步记录没有失败的会话需要重试'
    return mock.startTask({ kind: 'sync', ids: failed, incremental: true }, onProgress)
  },
  async retrySyncConversation(convName, onProgress) {
    return mock.startTask({ kind: 'sync', ids: [convName], incremental: true }, onProgress)
  },
  async getDouyinRituals(year, opts) {
    const selected = opts?.convIds?.length ? opts.convIds : null
    const name = selected?.length === 1 ? (names[Number(selected[0])] ?? '小满') : '小满'
    const y = year ?? 2026
    return {
      longestStreakDays: selected?.length === 1 ? 42 : 68,
      streakStart: `${y}-05-12`,
      streakEnd: `${y}-07-18`,
      streakContact: name,
      streakConvId: selected?.[0] ?? '0',
      morningCount: 244,
      nightCount: 357,
      sparkCount: 87,
      earliestMorning: {
        time: '06:08',
        date: `${y}-06-15`,
        contact: name,
        convId: selected?.[0] ?? '0',
        msgId: 'demo-morning',
        preview: '[早上好-太阳] 今天早起去看日出啦',
      },
      latestNight: {
        time: '02:47',
        date: `${y}-08-22`,
        contact: name,
        convId: selected?.[0] ?? '0',
        msgId: 'demo-night',
        preview: '[晚上好-早点睡] 别熬夜啦明天还要上班',
      },
      topContacts: [
        { convId: '0', name: names[0]!, streakDays: 68, morning: 126, night: 184, spark: 52 },
        { convId: '1', name: names[1]!, streakDays: 31, morning: 64, night: 98, spark: 21 },
        { convId: '2', name: names[2]!, streakDays: 19, morning: 54, night: 75, spark: 14 },
      ],
    }
  },
}

const demoDataLocation: { currentDir: string; customDir: string | null } = {
  currentDir: 'data',
  customDir: null,
}
let demoLockPassword = ''
const demoLockState = {
  configured: false,
  locked: false,
  autoLockMinutes: 0,
  windowsHelloEnabled: false,
  windowsHelloSupported: true,
}
let demoGovernance: import('./types').GovernanceSettings = {
  desktop: { closeAction: 'ask', launchOnStartup: false },
  network: { mode: 'system', proxyUrl: '' },
  updater: { mirrors: [], verifySha256: true },
}
let demoReclaimableBytes = 6_450_000
const demoSchedules: import('./types').SyncSchedule[] = [
  {
    id: 'sched-demo-1',
    name: '每晚同步常联系好友',
    convNames: ['林小夏', '陈默'],
    frequency: 'daily',
    hour: 22,
    weekday: null,
    enabled: true,
    autoBuild: true,
    lastRunAt: Math.floor(Date.now() / 1000) - 86400,
    nextRunAt: Math.floor(Date.now() / 1000) + 18000,
    updatedAt: Math.floor(Date.now() / 1000) - 86400,
  },
]
const demoSyncRuns: import('./types').SyncRunRecord[] = [
  {
    id: 'run-demo-1',
    scheduleId: 'sched-demo-1',
    startedAt: Math.floor(Date.now() / 1000) - 7200,
    finishedAt: Math.floor(Date.now() / 1000) - 7120,
    status: 'partial',
    totalConvs: 2,
    okConvs: 1,
    failedConvs: 1,
    summary: '部分完成：1 个成功（新增 16 条），1 个失败（可在同步记录中仅重试失败会话）',
    attempts: [
      {
        id: 'att-demo-1',
        runId: 'run-demo-1',
        convName: '林小夏',
        status: 'ok',
        addedMessages: 16,
        errorMessage: '',
        finishedAt: Math.floor(Date.now() / 1000) - 7160,
      },
      {
        id: 'att-demo-2',
        runId: 'run-demo-1',
        convName: '陈默',
        status: 'failed',
        addedMessages: 0,
        errorMessage: '抖音页面加载超时：网络可能比较慢，请稍后再试',
        finishedAt: Math.floor(Date.now() / 1000) - 7120,
      },
    ],
  },
]
export default mock
