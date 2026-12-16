import type { AppBridge, AppConfig, Session, StatsData, Original } from './types'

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
function stats(year: number | null): StatsData {
  const range = year ? [year] : [...years].reverse()
  const monthly = range.flatMap((y) =>
    [6280, 8420, 7340, 10520, 9280, 11745, 15320, 12840, 9725, 12350, 14760, 8510].map((n, i) => {
      const amount = Math.round(n * scales[y] * (y === 2026 ? 1 : 1 + Math.sin(i + y) * 0.22))
      const mine = Math.round(amount * (0.55 + 0.06 * Math.sin(i + y)))
      return { month: y + '-' + String(i + 1).padStart(2, '0'), mine, theirs: amount - mine }
    }),
  )
  const messages = monthly.reduce((n, m) => n + m.mine + m.theirs, 0)
  const scale = messages / 127090
  const count = (n: number) => Math.round(n * scale)
  const contacts = conversations.map((contact, i) => {
    const total = count([24680, 18632, 12584, 9860, 7425, 5506, 4912, 4563, 3980, 3670, 3228, 3000][i]!)
    return {
      ...contact,
      messages: total,
      mine: Math.round(total * (0.51 + 0.1 * Math.sin(i))),
      activeDays: Math.round((265 - 13 * i) * range.length * 0.92),
      replyMinutes: 3 + i * 2,
    }
  })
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
  return {
    totals: {
      messages,
      contacts: year ? Math.round(86 * scales[year]) : 119,
      activeDays: year ? { 2026: 328, 2025: 306, 2024: 254 }[year]! : 888,
      shares: count(6342),
    },
    monthly,
    contacts,
    heatmap: Array.from({ length: 7 }, (_, i) => cells.slice(24 * i, 24 * i + 24)),
    topics: ['旅行风景', '美食探店', '搞笑日常', '音乐现场', '萌宠趣事', '运动健身'].map((name, i) => ({
      name,
      sent: count(680 - 97 * i),
      received: count(512 - 58 * i),
    })),
    authors: ['追光日记', '一口云朵', '远方来信', '厨房一角'].map((s, i) => [s, count(184 - 37 * i)]),
    words: ['哈哈哈哈', '周末', '收到', '一起', '好呀', '出发', '下班', '好吃', '冲呀', '晚安'].map(
      (s, i) => [s, count(1680 - 148 * i)],
    ),
    emoji: ['😂', '🥰', '👍', '🥳', '🤩', '🥹', '😆', '🤝'].map((s, i) => [s, count(830 - i * 93)]),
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
}
const initialProfile =
  '## 热爱记录的行动派\n\n你喜欢和朋友分享路上的风景，也乐于把随口一提的想法变成具体的周末计划。\n\n### 聊天风格\n\n- 习惯用简短的句子表达关心。\n- 喜欢在晚上分享音乐和旅行视频。\n\n### 手动补充\n\n喜欢骑行和摄影。'
let profile = initialProfile
let builtAt = Date.parse('2026-12-15T19:32:00') / 1000
const running = new Map<string, () => void>()
const mock: AppBridge = {
  async getOverview() {
    return { messages: stats(null).totals.messages, conversations: 119, vectors: 9820, builtAt, years }
  },
  async getStats(year) {
    return stats(year)
  },
  async getSlot(year, weekday, hour) {
    const date = new Date(year ?? 2026, 0, 1)
    date.setDate(1 + ((weekday + 8 - date.getDay()) % 7))
    return originals(0, 6).map((o, i) => ({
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
  async getProfile() {
    return { text: profile, estimate: '约 12,600 Token · 演示不计费' }
  },
  async saveProfile(text) {
    profile = text
  },
  async getReport(year) {
    const data = stats(year)
    return `<!doctype html><html lang="zh-CN"><meta charset="utf-8"><title>${year} 年度报告（演示）</title>
   <style>body{margin:auto;padding:7%;max-width:750px;font:16px/1.8 system-ui;color:#30232c;background:linear-gradient(#ffe1ee,white)}b{color:#b92360}section{display:flex;align-items:end;height:160px;gap:2%}div{flex:1;text-align:center;color:#806372;font-size:12px}i{display:block;background:#3987e5;border-radius:5px}@media(prefers-color-scheme:dark){html{background:#131313}body{color:#eee;background:linear-gradient(#29191f,#131313)}b{color:#ffa3c4}div{color:#bbb}}</style>
   <small>抖音记忆助手 · 演示数据</small><h1>${year}，写在对话里的时光</h1>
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
    a.download = year + '-记忆年度报告-演示.html'
    a.click()
    setTimeout(() => URL.revokeObjectURL(a.href), 3000)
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
        if (req.kind === 'profile')
          profile =
            initialProfile.split('### 手动补充')[0] +
            '### 手动补充' +
            (profile.split('### 手动补充')[1] ?? '')
        else builtAt = Date.now() / 1000
      }
      if (req.kind === 'profile') {
        const steps = ['提取聊天片段', '总结聊天习惯', '撰写个人画像']
        emit({
          taskId,
          progress: clamped,
          status: done ? 'done' : 'running',
          step: done ? '个人画像已生成' : steps[Math.min(2, Math.floor(clamped / 34))]!,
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
        ? '本地记忆库已全部就绪'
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
              ? '已完成部分语义检索，你可以继续浏览记忆库'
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
}
export default mock
