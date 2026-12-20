// @vitest-environment jsdom
import { beforeEach, afterEach, describe, it, expect, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { flushPromises, mount } from '@vue/test-utils'
import Profile from './components/Profile.vue'
import CitationDrawer from './components/CitationDrawer.vue'
import TaskBanner from './components/TaskBanner.vue'
import SyncView from './views/SyncView.vue'
import SetupView from './views/SetupView.vue'
import ChatView from './views/ChatView.vue'
import MarkdownStream from './components/MarkdownStream.vue'
import ChangelogModal from './components/ChangelogModal.vue'
import {
  CHANGELOG_STORAGE_KEY,
  LATEST_ANNOUNCEMENT,
  shouldShowChangelog,
  markChangelogSeen,
} from './changelog'
import { router } from './router'
import { useChat } from './stores/chat'
import { useApp, failure, formatReplyDuration } from './stores/app'
import { bridge, type StreamEvent, type TaskProgressEvent, type StatsData } from './api/bridge'

beforeEach(() => {
  setActivePinia(createPinia())
})
afterEach(() => vi.restoreAllMocks())

describe('聊天流', () => {
  const question = { question: '周六去哪里？', skills: ['回忆往事'], replyInStyle: false }
  it('保留引用与技能，完成时提交剩余分片，丢弃结束后的事件', async () => {
    const chat = useChat()
    vi.spyOn(bridge, 'askStream').mockImplementation(async (_, emit) => {
      emit({
        type: 'meta',
        sources: [{ chunkId: 'c1', sender: '示例', time: '周六' }],
        skills: ['回忆往事'],
      })
      emit({ type: 'delta', text: '湖' })
      emit({ type: 'delta', text: '边[1]' })
      emit({ type: 'done', messageId: 'm1' })
      emit({ type: 'delta', text: '过期' })
      return vi.fn<() => void>()
    })
    await chat.send(question)
    expect(chat.active?.messages[1]).toMatchObject({
      text: '湖边[1]',
      messageId: 'm1',
      skills: ['回忆往事'],
      sources: [{ chunkId: 'c1' }],
    })
    expect(chat.streaming).toBe(false)
  })
  it('取消并切换会话后忽略上一个任务的片段与错误', async () => {
    const chat = useChat()
    const events: ((e: StreamEvent) => void)[] = []
    const stop = vi.fn()
    vi.spyOn(bridge, 'askStream').mockImplementation(async (_, emit) => {
      events.push(emit)
      return stop
    })
    const first = chat.send(question)
    chat.cancel()
    chat.current = ''
    await chat.send(question)
    await first
    events[0]!({ type: 'delta', text: '旧消息' })
    events[0]!({ type: 'error', message: '旧错误' })
    expect(stop).toHaveBeenCalledOnce()
    expect(chat.streaming).toBe(true)
    events[1]!({ type: 'error', message: '请重新连接' })
    expect(chat.active?.messages[1]).toMatchObject({ text: '', note: '请重新连接' })
    expect(chat.streaming).toBe(false)
  })
  it('引用分片拼齐后可点击，并过滤外部资源和伪造按钮', async () => {
    const source = { chunkId: 'abc', sender: '<b>示例</b>', time: '周六' }
    const wrapper = mount(MarkdownStream, { props: { sources: [source], text: '**示例**[1' } })
    expect(wrapper.find('button').exists()).toBe(false)
    await wrapper.setProps({
      text: '**示例**[1] [2] <button>伪造</button><img src="/tracker"><script>1</script>',
    })
    expect(wrapper.find('strong').text()).toBe('示例')
    expect(wrapper.find('img,script,b').exists()).toBe(false)
    expect(wrapper.findAll('button')).toHaveLength(1)
    await wrapper.get('button').trigger('click')
    expect(wrapper.emitted('cite')).toEqual([[source]])
  })
})

describe('记忆空间和同步', () => {
  it('按年份校验指标、月度与时段合计', async () => {
    for (const year of [null, 2024, 2025, 2026]) {
      const s = await bridge.getStats(year)
      expect(s.monthly.reduce((a, b) => a + b.mine + b.theirs, 0)).toBe(s.totals.messages)
      expect(s.heatmap.flat().reduce((a, b) => a + b)).toBe(s.totals.messages)
    }
  })
  it('旧年份的迟到响应不会覆盖新选择', async () => {
    const app = useApp()
    const value = await bridge.getStats(2025)
    let resolve!: (s: StatsData) => void
    vi.spyOn(bridge, 'getStats').mockImplementationOnce(() => new Promise((done) => (resolve = done)))
    const earlier = app.load(2025)
    await app.load(2026)
    resolve(value)
    await earlier
    expect(app.stats?.monthly[0]?.month).toBe('2026-01')
  })
  it('保留命令返回前的进度，只响应当前任务 ID 并等待取消确认', async () => {
    const app = useApp()
    const event: TaskProgressEvent = { status: 'running', progress: 35, step: '同步', taskId: 'a' }
    let emit!: (e: TaskProgressEvent) => void
    vi.spyOn(bridge, 'startTask').mockImplementation(async (_, update) => {
      emit = update
      emit(event)
      return 'a'
    })
    const cancel = vi.spyOn(bridge, 'cancelTask').mockResolvedValue()
    await app.start({ kind: 'build' })
    emit({ ...event, taskId: 'b', status: 'done' })
    expect(app.task).toMatchObject(event)
    await app.cancel()
    expect(cancel).toHaveBeenCalledWith('a')
    expect(app.busy).toBe(true)
    emit({ ...event, status: 'cancelled' })
    expect(app.busy).toBe(false)
  })
  it('浏览器演示不回传或持久化密钥', async () => {
    const cfg = await bridge.getConfig()
    cfg.llm.apiKey = '仅测试'
    await bridge.saveConfig(cfg)
    expect((await bridge.getConfig()).llm.apiKey).toBeUndefined()
    expect(JSON.stringify(localStorage)).not.toContain('仅测试')
  })
})

describe('桌面概览', () => {
  it('只有只读概览可用时保留库统计，不回落到演示数据', async () => {
    const info = { messages: 2345, conversations: 11, vectors: 38, builtAt: null, years: [2025] }
    vi.spyOn(bridge, 'getOverview').mockResolvedValue(info)
    vi.spyOn(bridge, 'getStats').mockRejectedValue('missing command')
    const app = useApp()
    await app.refresh()
    expect(app.overview).toEqual(info)
    expect(app.stats).toBeUndefined()
    expect(app.error).toContain('重试')
  })
  it('空库不请求图表统计', async () => {
    vi.spyOn(bridge, 'getOverview').mockResolvedValue({
      messages: 0,
      conversations: 0,
      vectors: 0,
      builtAt: null,
      years: [],
    })
    const stats = vi.spyOn(bridge, 'getStats')
    const app = useApp()
    await app.refresh()
    expect(stats).not.toHaveBeenCalled()
    expect(app.loading).toBe(false)
    expect(app.error).toBe('')
  })
})

describe('页面交互与错误恢复', () => {
  it('取消失败不影响之后的任务，进度取整且终态不再发送取消请求', async () => {
    const app = useApp()
    const listeners: ((e: TaskProgressEvent) => void)[] = []
    vi.spyOn(bridge, 'startTask').mockImplementation(async (_, fn) => {
      listeners.push(fn)
      return String(listeners.length)
    })
    let rejectCancel!: (message: string) => void
    const cancel = vi
      .spyOn(bridge, 'cancelTask')
      .mockImplementationOnce(() => new Promise((_, reject) => (rejectCancel = reject)))
      .mockResolvedValue()
    await app.start({ kind: 'build' })
    listeners[0]!({ taskId: '1', status: 'running', step: '建库', progress: 12.765 })
    expect(app.task?.progress).toBe(13)
    const first = app.cancel()
    listeners[0]!({ taskId: '1', status: 'cancelled', step: '停止', progress: 13 })
    await app.cancel()
    expect(cancel).toHaveBeenCalledTimes(1)
    await app.start({ kind: 'build' })
    await app.cancel()
    rejectCancel('旧请求失败')
    await first
    expect(app.cancelling).toBe(true)
    expect(app.notice).toBe('')
  })
  it('画像草稿跨页面保留，保存失败可重试，恢复操作不写入磁盘', async () => {
    const app = useApp()
    vi.spyOn(bridge, 'getProfile').mockResolvedValue({ text: '已保存的内容', estimate: '测试估算' })
    const save = vi.spyOn(bridge, 'saveProfile').mockRejectedValue('保存失败，请重试')
    const first = mount(Profile)
    await flushPromises()
    await first.get('textarea').setValue('未保存的示例')
    first.unmount()
    const next = mount(Profile)
    await flushPromises()
    expect(next.get('textarea').element.value).toBe('未保存的示例')
    await next.get('button.primary').trigger('click')
    await flushPromises()
    expect(app.profileDraft).toBe('未保存的示例')
    expect(app.notice).toContain('请重试')
    await next.get('.quiet').trigger('click')
    expect(next.get('textarea').element.value).toBe('已保存的内容')
    expect(save).toHaveBeenCalledTimes(1)
    expect(JSON.stringify(localStorage)).not.toContain('未保存的示例')
    next.unmount()
  })
  it('筛选后全选只影响匹配会话，保留其他选择和逗号', async () => {
    const app = useApp()
    const start = vi.spyOn(app, 'start').mockResolvedValue()
    vi.spyOn(bridge, 'listConversations').mockResolvedValue([
      { id: 'one', name: '小组' },
      { id: 'two,three', name: '示例,二组' },
    ])
    const wrapper = mount(SyncView)
    const button = (label: string) => wrapper.findAll('button').find((b) => b.text().includes(label))!
    await button('刷新会话列表').trigger('click')
    await flushPromises()
    await wrapper.get('.checklist input').setValue(true)
    await wrapper.get('[type=search]').setValue('示例,二')
    await button('全选搜索结果').trigger('click')
    await wrapper.get('.stack label.row:not(.checklist label) input').setValue(false)
    await button('采集并建库').trigger('click')
    expect(start).toHaveBeenCalledWith({ kind: 'sync', ids: ['one', 'two,three'], incremental: false })
    await button('取消全选搜索结果').trigger('click')
    expect(wrapper.text()).toContain('已选 1 个会话')
    wrapper.unmount()
  })
  it('变更群聊设置后刷新统计，切换预设时清除密钥输入', async () => {
    const app = useApp()
    const refresh = vi.spyOn(app, 'refresh').mockResolvedValue()
    const cfg = await bridge.getConfig()
    cfg.llm.hasKey = false
    vi.spyOn(bridge, 'getConfig').mockResolvedValue(cfg)
    const save = vi.spyOn(bridge, 'saveConfig').mockResolvedValue()
    const wrapper = mount(SetupView)
    await flushPromises()
    await wrapper.get('input[type=password]').setValue('仅用于测试')
    await wrapper.get('select').setValue('1')
    expect((wrapper.get('input[type=password]').element as HTMLInputElement).value).toBe('')
    await wrapper.findAll('[role=switch]')[1]!.setValue(!cfg.privacy.includeGroups)
    await wrapper.get('button.primary').trigger('click')
    await flushPromises()
    expect(save.mock.calls[0]![0].llm.hasKey).toBe(false)
    expect(refresh).toHaveBeenCalledOnce()
    wrapper.unmount()
  })
  it('代码块中的 [1] 不被误渲染为引用按钮', () => {
    const source = { chunkId: 'c1', sender: '小林', time: '2025-01-01 10:00' }
    const wrapper = mount(MarkdownStream, {
      props: { sources: [source], text: '代码 `arr[1]` 不替换，正文引用[1]可点击。' },
    })
    expect(wrapper.get('code').text()).toBe('arr[1]')
    expect(wrapper.findAll('button.citation')).toHaveLength(1)
  })
  it('CitationDrawer 切换引用块时重新加载新上下文', async () => {
    const ctx = vi
      .spyOn(bridge, 'getChunkContext')
      .mockResolvedValueOnce([{ sender: '甲', time: '10:00', text: '第一段', mine: false, hit: true }])
      .mockResolvedValueOnce([{ sender: '乙', time: '11:00', text: '第二段', mine: false, hit: true }])
    const origShow = HTMLDialogElement.prototype.showModal
    HTMLDialogElement.prototype.showModal = vi.fn()
    try {
      const wrapper = mount(CitationDrawer, {
        props: { source: { chunkId: 'c1', sender: '甲', time: '10:00' } },
      })
      await flushPromises()
      expect(wrapper.text()).toContain('第一段')
      await wrapper.setProps({ source: { chunkId: 'c2', sender: '乙', time: '11:00' } })
      await flushPromises()
      expect(ctx).toHaveBeenNthCalledWith(2, 'c2', 0, 0)
      expect(wrapper.text()).toContain('第二段')
      wrapper.unmount()
    } finally {
      HTMLDialogElement.prototype.showModal = origShow
    }
  })
  it('SetupView 允许局域网地址且编辑接口尾斜杠不误清已保存密钥', async () => {
    const cfg = await bridge.getConfig()
    cfg.llm = { baseUrl: 'https://api.deepseek.com', model: 'deepseek-flash', hasKey: true }
    vi.spyOn(bridge, 'getConfig').mockResolvedValue(cfg)
    const save = vi.spyOn(bridge, 'saveConfig').mockResolvedValue()
    const wrapper = mount(SetupView)
    await flushPromises()
    const urlInput = wrapper.get('input[placeholder="https://…"]')
    await urlInput.setValue('https://api.deepseek.com/')
    await wrapper.get('button.primary').trigger('click')
    await flushPromises()
    expect(save).toHaveBeenCalledTimes(1)
    expect(save.mock.calls[0]![0].llm.baseUrl).toBe('https://api.deepseek.com')
    expect(save.mock.calls[0]![0].llm.hasKey).toBe(true)

    await urlInput.setValue('http://192.168.1.20:11434/v1')
    await wrapper.get('input[type=password]').setValue('test-lan-key')
    await wrapper.get('button.primary').trigger('click')
    await flushPromises()
    expect(save).toHaveBeenCalledTimes(2)
    expect(save.mock.calls[1]![0].llm.baseUrl).toBe('http://192.168.1.20:11434/v1')
    wrapper.unmount()
  })
  it('分阶段建库进度、速度与预计剩余时间展示，支持收起及断点续跑恢复', async () => {
    const app = useApp()
    const overviewSpy = vi.spyOn(bridge, 'getOverview').mockResolvedValue({
      messages: 1200,
      conversations: 8,
      vectors: 2418,
      builtAt: null,
      years: [2025],
    })
    vi.spyOn(bridge, 'getStats').mockResolvedValue(await bridge.getStats(2025))
    const listeners: ((e: TaskProgressEvent) => void)[] = []
    const startedReqs: unknown[] = []
    vi.spyOn(bridge, 'startTask').mockImplementation(async (req, fn) => {
      startedReqs.push(req)
      listeners.push(fn)
      return 't-' + listeners.length
    })
    vi.spyOn(window, 'scrollTo').mockImplementation(() => {})
    await router.push('/sync')
    await router.isReady()
    const wrapper = mount(TaskBanner, { global: { plugins: [router] } })

    await app.start({ kind: 'import', paths: ['/tmp/demo.jsonl'] })
    listeners[0]!({
      taskId: 't-1',
      status: 'running',
      step: '正在构建语义向量索引',
      progress: 62,
      phase: 'embedding',
      done: 2418,
      total: 3900,
      speed: '65.2 个片段/秒',
      remaining: '约 23 秒',
    })
    await flushPromises()
    expect(app.readiness).toBe('partial')
    expect(overviewSpy).toHaveBeenCalledTimes(1)
    expect(wrapper.text()).toContain('2,418 / 3,900 个片段')
    expect(wrapper.text()).toContain('65.2 个片段/秒')
    expect(wrapper.text()).toContain('约 23 秒')
    expect(wrapper.text()).toContain('浏览记忆空间')

    // 支持收起与展开迷你条
    await wrapper.get('button[title="收起为迷你条"]').trigger('click')
    expect(app.taskMinimized).toBe(true)
    expect(wrapper.text()).not.toContain('2,418 / 3,900 个片段')
    await wrapper.get('button[title="展开任务详情"]').trigger('click')
    expect(app.taskMinimized).toBe(false)

    // 建库阶段出错后提供断点续跑，点击后调用 build 而非重跑 import
    listeners[0]!({
      taskId: 't-1',
      status: 'error',
      step: '向量化中断',
      progress: 62,
      phase: 'embedding',
      hint: '连接超时，已完成部分已保存',
    })
    await flushPromises()
    const resumeBtn = wrapper.findAll('button').find((b) => b.text().includes('断点续跑建库'))!
    await resumeBtn.trigger('click')
    await flushPromises()
    expect(startedReqs[1]).toEqual({ kind: 'build' })
    wrapper.unmount()
  })
  it('后端未传 speed/remaining 时自动从 step 片段计数推算实时速度与剩余时间', async () => {
    const app = useApp()
    vi.spyOn(app, 'refresh').mockResolvedValue()
    let emit!: (e: TaskProgressEvent) => void
    vi.spyOn(bridge, 'startTask').mockImplementation(async (_, fn) => {
      emit = fn
      return 't-eta'
    })
    const nowSpy = vi.spyOn(Date, 'now')
    nowSpy.mockReturnValue(10_000)
    await app.start({ kind: 'build' })
    emit({ taskId: 't-eta', status: 'running', step: '向量化 (100/500)', progress: 20 })
    nowSpy.mockReturnValue(12_000)
    emit({ taskId: 't-eta', status: 'running', step: '向量化 (200/500)', progress: 40 })
    expect(app.taskCounts).toEqual({ done: 200, total: 500 })
    expect(app.taskSpeed).toBe('50.0 个片段/秒')
    expect(app.taskRemaining).toBe('约 6 秒')
  })
  it('failure 保留中文 Error 文案并屏蔽英文底层报错', () => {
    expect(failure(new Error('旧版对话记录格式损坏，请从备份恢复'))).toBe(
      '旧版对话记录格式损坏，请从备份恢复',
    )
    expect(failure(new Error('ECONNREFUSED 127.0.0.1'))).toContain('桌面服务未响应')
    expect(failure('连接超时，请检查网络后重试')).toBe('连接超时，请检查网络后重试')
  })
  it('对话重试在按语气回复未选联系人时不丢失原消息，且联系人搜索忽略大小写', async () => {
    const chat = useChat()
    const stats = await bridge.getStats(null)
    vi.spyOn(bridge, 'getStats').mockResolvedValue({
      ...stats,
      contacts: [
        { id: 'c-alice', name: 'Alice小夏', messages: 12, mine: 6, activeDays: 3, replyMinutes: 2 },
      ],
    })
    vi.spyOn(bridge, 'listSessions').mockResolvedValue([
      {
        id: 's1',
        title: '周末计划',
        messages: [
          { role: 'user', text: '周末去哪玩？' },
          { role: 'assistant', text: '', note: '模型超时，请重试' },
        ],
      },
    ])
    const origShow = HTMLDialogElement.prototype.showModal
    HTMLDialogElement.prototype.showModal = vi.fn()
    vi.spyOn(window, 'scrollTo').mockImplementation(() => {})
    try {
      await router.push('/chat/s1')
      await router.isReady()
      const wrapper = mount(ChatView, { global: { plugins: [router] } })
      await flushPromises()
      // 切换「按我的语气回复」但不选联系人，点击重试时应弹出联系人选择且保留原对话
      const replyBtn = wrapper.findAll('button').find((b) => b.text().includes('按我的语气回复'))!
      await replyBtn.trigger('click')
      await flushPromises()
      // 先关闭弹窗，验证重试按钮会拦截且不删掉消息
      const dialog = wrapper.get('dialog')
      const closeBtn = dialog.findAll('button').find((b) => b.text().includes('完成'))
      expect(closeBtn?.attributes('disabled')).toBeDefined()
      await dialog.trigger('cancel')
      await flushPromises()
      const retryBtn = wrapper.findAll('button').find((b) => b.text().includes('重试这条提问'))!
      await retryBtn.trigger('click')
      await flushPromises()
      expect(chat.active?.messages).toHaveLength(2)
      // 搜索框忽略大小写匹配 Alice小夏
      const searchInput = dialog.get('input[placeholder="搜索联系人"]')
      await searchInput.setValue('alice')
      expect(dialog.text()).toContain('Alice小夏')
      wrapper.unmount()
    } finally {
      HTMLDialogElement.prototype.showModal = origShow
    }
  })
  it('Phase 1 统一筛选、零秒回复展示、圈子预设与范围化心象草稿隔离', async () => {
    expect(formatReplyDuration(null)).toBe('暂无数据')
    expect(formatReplyDuration(undefined)).toBe('暂无数据')
    expect(formatReplyDuration(0)).toBe('0 秒')
    expect(formatReplyDuration(45)).toBe('45 秒')
    expect(formatReplyDuration(180)).toBe('3 分钟')
    expect(formatReplyDuration(5400)).toBe('1.5 小时')

    const app = useApp()
    await app.refresh()
    expect(app.scopeMode).toBe('all')
    expect(app.availableContacts.length).toBeGreaterThan(0)

    // 显式空数组范围返回 0 条且不报错
    await app.setScope('multi', [])
    expect(app.stats?.totals.messages).toBe(0)
    expect(app.error).toBe('')

    // 单人范围加载双边指标与共同分享视频，并保存圈子预设
    await app.setScope('single', ['0'])
    expect(app.stats?.contacts).toHaveLength(1)
    expect(app.stats?.commonShares?.length).toBeGreaterThan(0)

    const savedGroup = await app.saveContactGroup('测试圈子', ['1', '0'])
    expect(savedGroup.convIds).toEqual(['0', '1'])
    await app.setScope('multi', savedGroup.convIds)
    expect(app.scopeLabel).toContain('测试圈子')
    await app.deleteContactGroup(savedGroup.id)
    expect(app.contactGroups.some((g) => g.id === savedGroup.id)).toBe(false)

    // 范围化心象：按范围隔离草稿与人工补充
    await app.setScope('single', ['0'])
    app.profileDraft = '小满草稿'
    app.profileManualDraft = '小满备注'
    await app.setScope('all')
    expect(app.profileDraft).toBeUndefined()
    expect(app.profileManualDraft).toBeUndefined()
    await app.setScope('single', ['0'])
    expect(app.profileDraft).toBe('小满草稿')
    expect(app.profileManualDraft).toBe('小满备注')
  })
  it('Phase 2 本地互动分析、空范围处理、那年今日与每日提醒设置保存', async () => {
    // 1. 显式空数组返回空互动分析与空记忆卡
    const emptyAnalytics = await bridge.getInteractionAnalytics(2025, { convIds: [] })
    expect(emptyAnalytics.videoResonance.totalShares).toBe(0)
    expect(emptyAnalytics.videoResonance.resonanceIndex).toBeNull()
    expect(emptyAnalytics.lifecycle.sufficientHistory).toBe(false)
    expect(emptyAnalytics.spark.streakRanking).toHaveLength(0)

    const emptyCards = await bridge.getDailyMemoryCards({ convIds: [] })
    expect(emptyCards.onThisDay).toHaveLength(0)
    expect(emptyCards.fadingContacts).toHaveLength(0)

    // 2. 全员与单人互动分析包含明确口径说明、标签依据与原话查询
    const full = await bridge.getInteractionAnalytics(2026, { granularity: 'week' })
    expect(full.videoResonance.caveatNote).toContain('无法证明认同')
    expect(full.spark.localMethodologyNote).toContain('官方火花标识无关')
    expect(full.lifecycle.points.length).toBeGreaterThan(0)

    const cards = await bridge.getDailyMemoryCards({ referenceDate: '2026-02-28', fadingDays: 30 })
    expect(cards.onThisDay.length).toBeGreaterThan(0)
    expect(cards.fadingContacts.length).toBeGreaterThan(0)
    const periodMsgs = await bridge.getPeriodMessages(
      cards.onThisDay[0]!.startTs,
      cards.onThisDay[0]!.endTs,
      { convIds: [cards.onThisDay[0]!.convId] },
    )
    expect(periodMsgs.length).toBeGreaterThan(0)

    // 3. SetupView 可切换每日托盘提醒并保存渐淡天数阈值
    const cfg = await bridge.getConfig()
    cfg.notifications = { dailyMemoryEnabled: false, fadingDays: 30 }
    vi.spyOn(bridge, 'getConfig').mockResolvedValue(cfg)
    const save = vi.spyOn(bridge, 'saveConfig').mockResolvedValue()
    const wrapper = mount(SetupView)
    await flushPromises()
    const switches = wrapper.findAll('fieldset [role=switch]')
    expect(switches).toHaveLength(3)
    await switches[2]!.setValue(true)
    await flushPromises()
    await wrapper.get('input[aria-label="渐淡提醒天数阈值"]').setValue('45')
    await wrapper.get('button.primary').trigger('click')
    await flushPromises()
    expect(save).toHaveBeenCalledTimes(1)
    expect(save.mock.calls[0]![0].notifications).toEqual({
      dailyMemoryEnabled: true,
      fadingDays: 45,
    })
    wrapper.unmount()
  })
  it('Phase 3 记忆提议须用户确认后入库、记忆卡片启停删除、承诺清单与双年度对比', async () => {
    const chat = useChat()
    const saveFactSpy = vi.spyOn(bridge, 'saveUserFact')
    vi.spyOn(bridge, 'listSessions').mockResolvedValue([])
    vi.spyOn(bridge, 'askStream').mockImplementation(async (req, onEvent) => {
      onEvent({ type: 'meta', sources: [], skills: [] })
      onEvent({ type: 'delta', text: '收到啦！' })
      onEvent({
        type: 'memorySuggestion',
        suggestionId: 'sug-1',
        convId: '0',
        content: '现在住在杭州',
        reason: '你主动补充了个人背景事实',
        sourceSessionId: req.sessionId,
      })
      onEvent({ type: 'done', messageId: 'm-p3' })
      return () => {}
    })

    const origShow = HTMLDialogElement.prototype.showModal
    HTMLDialogElement.prototype.showModal = vi.fn()
    vi.spyOn(window, 'scrollTo').mockImplementation(() => {})
    try {
      await router.push('/chat')
      await router.isReady()
      const wrapper = mount(ChatView, { global: { plugins: [router] } })
      await flushPromises()
      await chat.send({ question: '记住我现在住在杭州', skills: [], replyInStyle: false })
      await flushPromises()

      // 未确认前绝不自动写库
      expect(saveFactSpy).not.toHaveBeenCalled()
      expect(wrapper.text()).toContain('是否记住这条事实')

      // 点击「确认记住」才调用 saveUserFact
      const confirmBtn = wrapper.findAll('button').find((b) => b.text().includes('确认记住'))!
      await confirmBtn.trigger('click')
      await flushPromises()
      expect(saveFactSpy).toHaveBeenCalledTimes(1)
      expect(saveFactSpy.mock.calls[0]![0].content).toBe('现在住在杭州')

      // 记忆卡片启停与删除
      const facts = await bridge.listUserFacts({ includeDisabled: true })
      const created = facts.find((f) => f.content === '现在住在杭州')!
      expect(created.enabled).toBe(true)
      await bridge.toggleUserFact(created.id, false)
      const enabledOnly = await bridge.listUserFacts({ includeDisabled: false })
      expect(enabledOnly.some((f) => f.id === created.id)).toBe(false)
      await bridge.deleteUserFact(created.id)
      const afterDelete = await bridge.listUserFacts({ includeDisabled: true })
      expect(afterDelete.some((f) => f.id === created.id)).toBe(false)
      wrapper.unmount()
    } finally {
      HTMLDialogElement.prototype.showModal = origShow
    }

    // 承诺清单状态切换、事件摘要与双年度对比
    const items = await bridge.listMemoryItems({ status: 'open' })
    expect(items.length).toBeGreaterThan(0)
    await bridge.updateMemoryItemStatus(items[0]!.id, 'done')
    const openAfter = await bridge.listMemoryItems({ status: 'open' })
    expect(openAfter.some((x) => x.id === items[0]!.id)).toBe(false)
    await bridge.updateMemoryItemStatus(items[0]!.id, 'open')

    const eps = await bridge.listEpisodes(null)
    expect(eps.length).toBeGreaterThan(0)

    const cmp = await bridge.compareYears(2025, 2026)
    expect(cmp.yearA).toBe(2025)
    expect(cmp.yearB).toBe(2026)
    expect(cmp.delta.messagesDiff).toBe(cmp.statsB.messages - cmp.statsA.messages)
    expect(cmp.missingProfileYears).toContain(2025)
  })

  it('Phase 5：跨平台人物合并、单人聚合视图与拆分恢复', async () => {
    const app = useApp()
    await app.refresh()
    await app.loadPersons(true)

    const saved = await app.savePerson('林夏跨平台', ['0', '3'], { note: '抖音+微信' })
    expect(saved.convIds).toEqual(['0', '3'])
    expect(saved.conversations.map((c) => c.platform)).toContain('wechat')

    await app.selectPerson(saved.id)
    expect(app.scopeMode).toBe('single')
    expect(app.activePersonId).toBe(saved.id)
    expect(app.activeConvIds).toEqual(['0', '3'])
    expect(app.scopeLabel).toContain('林夏跨平台')

    await app.deletePerson(saved.id)
    expect(app.persons.some((p) => p.id === saved.id)).toBe(false)
    expect(app.activePersonId).toBeNull()
    expect(app.activeConvIds?.length).toBe(1)
  })

  it('更新公告弹框首次自动展示全部更新点，关闭后记录已读，并支持检查更新', async () => {
    localStorage.removeItem(CHANGELOG_STORAGE_KEY)
    expect(shouldShowChangelog()).toBe(true)

    const spyCheck = vi.spyOn(bridge, 'checkUpdate').mockResolvedValue({
      currentVersion: '0.2.0',
      latestVersion: '0.3.0',
      hasUpdate: true,
      releaseName: '栖语 v0.3.0',
      releaseNotes: '- 新增功能测试说明',
      releaseUrl: 'https://github.com/cin330/douyin_Agent/releases/tag/v0.3.0',
      publishedAt: '2026-12-21T08:00:00Z',
      installerAsset: {
        name: 'qiyu_0.3.0_x64-setup.exe',
        size: 83886080,
        downloadUrl:
          'https://github.com/cin330/douyin_Agent/releases/download/v0.3.0/qiyu_0.3.0_x64-setup.exe',
      },
      checkedAt: 1766304000,
    })
    const spyOpen = vi.spyOn(bridge, 'openReleaseUrl').mockResolvedValue()

    // 1. 公告弹框展示全部更新分组，且支持在弹框内直接检查更新与下载
    const modal = mount(ChangelogModal)
    expect(modal.text()).toContain(LATEST_ANNOUNCEMENT.headline)
    expect(modal.text()).toContain('软件检查更新与版本公告')
    expect(modal.text()).toContain('本地只读 MCP')
    expect(modal.text()).toContain('随手帮回')

    const checkBtn = modal.findAll('button').find((b) => b.text().includes('检查更新'))!
    await checkBtn.trigger('click')
    await flushPromises()
    expect(spyCheck).toHaveBeenCalledTimes(1)
    expect(modal.text()).toContain('发现新版本 v0.3.0')

    const dlBtn = modal.findAll('button').find((b) => b.text().includes('下载安装包'))!
    await dlBtn.trigger('click')
    expect(spyOpen).toHaveBeenCalledWith(
      'https://github.com/cin330/douyin_Agent/releases/download/v0.3.0/qiyu_0.3.0_x64-setup.exe',
    )
    modal.unmount()

    // 2. 标记已读后不再重复自动弹出
    markChangelogSeen()
    expect(shouldShowChangelog()).toBe(false)

    // 3. 在模型设置页可点击「检查更新」与「查看本次更新公告」
    const setup = mount(SetupView)
    await flushPromises()
    const setupCheckBtn = setup.findAll('button').find((b) => b.text().includes('检查更新'))!
    await setupCheckBtn.trigger('click')
    await flushPromises()
    expect(setup.text()).toContain('栖语 v0.3.0')

    const app = useApp()
    expect(app.changelogOpen).toBe(false)
    const reopenBtn = setup.findAll('button').find((b) => b.text().includes('查看本次更新公告'))!
    await reopenBtn.trigger('click')
    expect(app.changelogOpen).toBe(true)
    setup.unmount()
  })
})
