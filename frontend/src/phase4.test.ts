// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { mount, flushPromises, enableAutoUnmount } from '@vue/test-utils'
import { invoke } from '@tauri-apps/api/core'
import QuickReply from './views/QuickReply.vue'
import { storyCards, filename } from './story'
import { bridge } from './api/bridge'

vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => false, invoke: vi.fn() }))
vi.mock('@tauri-apps/api/webviewWindow', () => ({
  getCurrentWebviewWindow: () => ({ listen: async () => () => {} }),
}))
enableAutoUnmount(afterEach)
afterEach(() => vi.resetAllMocks())
const ipc = vi.mocked(invoke)
const press = (key: string) => window.dispatchEvent(new KeyboardEvent('keydown', { key }))
const list = [
  { id: 'a', name: '伙伴甲' },
  { id: 'b', name: '伙伴乙' },
]
const result = '1. （自然接话）第一条\n2. 第二条\n3. 第三条'
function setup() {
  return ipc.mockResolvedValueOnce(['s', '剪贴板消息']).mockResolvedValueOnce(list)
}
it('空剪贴板不请求模型，Esc 不写入', async () => {
  ipc.mockResolvedValueOnce(['s', ''])
  const view = mount(QuickReply)
  await flushPromises()
  expect(view.text()).toContain('剪贴板没有文字')
  expect(ipc).toHaveBeenCalledTimes(1)
  press('Escape')
  expect(ipc).toHaveBeenCalledWith('quick_finish', { id: 's', text: undefined })
})
it.each([
  ['1', '第一条'],
  ['2', '第二条'],
  ['3', '第三条'],
  ['Enter', '第二条'],
])('按 %s 只复制正文', async (key, text) => {
  setup().mockResolvedValueOnce(result)
  const view = mount(QuickReply)
  await flushPromises()
  if (key === 'Enter') press('ArrowDown')
  press(key)
  await flushPromises()
  expect(ipc).toHaveBeenLastCalledWith('quick_finish', { id: 's', text })
  expect(view.text()).not.toContain('剪贴板消息')
})
it('切换联系人时丢弃过期结果，复制失败保留候选', async () => {
  let finish!: (s: string) => void
  setup()
    .mockImplementationOnce(
      () =>
        new Promise((r) => {
          finish = r
        }),
    )
    .mockResolvedValueOnce(result)
    .mockRejectedValueOnce('复制失败')
  const view = mount(QuickReply)
  await flushPromises()
  await view.get('select').setValue('b')
  expect(ipc).toHaveBeenLastCalledWith('quick_generate', { id: 's', contact: 'b' })
  finish('旧一\n旧二\n旧三')
  await flushPromises()
  press('2')
  await flushPromises()
  expect(view.text()).toContain('第二条')
  expect(view.text()).toContain('复制失败')
  expect(view.text()).not.toContain('旧一')
})
it('快捷键冲突可改键并重试，且支持恢复默认 Ctrl+Alt+R', async () => {
  ipc
    .mockRejectedValueOnce('快捷键被占用')
    .mockResolvedValueOnce('Ctrl+Shift+R')
    .mockResolvedValueOnce('Ctrl+Alt+R')
  vi.resetModules()
  vi.doMock('./api/bridge', () => ({ demo: false }))
  const component = (await import('./components/QuickSettings.vue')).default
  const view = mount(component)
  await flushPromises()
  expect(view.text()).toContain('被占用')
  await view.get('input').setValue('Ctrl+Shift+R')
  await view.get('button').trigger('click')
  await flushPromises()
  expect(ipc).toHaveBeenLastCalledWith('quick_shortcut', { key: 'Ctrl+Shift+R' })
  expect(view.text()).not.toContain('被占用')
  await view
    .findAll('button')
    .find((b) => b.text() === '恢复默认')!
    .trigger('click')
  await flushPromises()
  expect(ipc).toHaveBeenLastCalledWith('quick_shortcut', { key: 'Ctrl+Alt+R' })
  vi.doUnmock('./api/bridge')
})
const fakeCtx = (fills: string[] = []) =>
  new Proxy(
    { measureText: () => ({ width: 0 }) },
    {
      get: (t, k) => (k in t ? t[k as keyof typeof t] : () => {}),
      set: (_, k, v) => (k === 'fillStyle' && fills.push(v), true),
    },
  )
it('点击双人故事后立即切换模式，未选人时不展示全员卡片也不可导出', async () => {
  HTMLCanvasElement.prototype.getContext = (() => fakeCtx()) as never
  const { createPinia, setActivePinia } = await import('pinia')
  const { useApp } = await import('./stores/app')
  const story = (await import('./components/AnnualStory.vue')).default
  const pinia = createPinia()
  setActivePinia(pinia)
  useApp().availableContacts = [{ id: 'a', name: '伙伴甲', isGroup: false }] as never
  const view = mount(story, { props: { year: 2026 }, global: { plugins: [pinia] } })
  await flushPromises()
  expect(view.find('.story-grid').exists()).toBe(true)
  const [mine, pair] = view.findAll('button[aria-pressed]')
  await pair!.trigger('click')
  expect(pair!.attributes('aria-pressed')).toBe('true')
  expect(mine!.attributes('aria-pressed')).toBe('false')
  expect(view.text()).toContain('选择一位联系人')
  expect(view.find('.story-grid').exists()).toBe(false)
  expect(view.get('button.primary').attributes('disabled')).toBeDefined()
  await view
    .findAll('button')
    .find((b) => b.text() === '取消')!
    .trigger('click')
  expect(mine!.attributes('aria-pressed')).toBe('true')
  expect(view.text()).not.toContain('选择一位联系人')
  expect(view.find('.story-grid').exists()).toBe(true)
})
it('深色主题使用深色画布配色，导出与预览一致', async () => {
  const { drawCard } = await import('./story')
  const fills: string[] = []
  const ctx = fakeCtx(fills)
  const canvas = { getContext: () => ctx } as unknown as HTMLCanvasElement
  const card = { year: 2026, heading: 'h', title: 't', value: 'v', note: 'n', bars: [1], details: [] }
  drawCard(canvas, card as never, 0, true)
  expect(fills[0]).toBe('#2a1820')
  fills.length = 0
  drawCard(canvas, card as never, 0)
  expect(fills[0]).toBe('#fff0f3')
})
it.each([true, false])('六章分享数据仅含代号和通用口头禅，双人模式 %s', async (pair) => {
  const stats = await bridge.getStats(2026)
  const analytics = await bridge.getInteractionAnalytics(2026)
  const name = '虚构昵称'
  const text = '好呀，虚构昵称，https://example.invalid/123，@uid_XY，13800000000，账号甲'
  const lines = [{ mine: false, sender: name, time: '', text }]
  Object.assign(analytics.spark.streakRanking[0]!, { name, convId: 'uid_XY', avatar: '头像地址' })
  Object.assign(analytics.spark.lateNightRanking[0]!, { name, convId: 'uid_XY' })
  stats.busiestDay = { date: '2026-07-18', count: 1240, contact: name }
  stats.latestNight = { time: '03:42', date: '2026-03-14', contact: name }
  stats.words.unshift([name, 999], ['13800000000', 888], ['某某小区3号楼', 777])
  analytics.videoResonance.topics.unshift({
    topic: '@uid_XY',
    sent: 10,
    received: 10,
    sentResponded: 8,
    receivedResponded: 8,
    sentResponseRate: 0.8,
    receivedResponseRate: 0.8,
    sentReplyMedianSecs: 60,
    receivedReplyMedianSecs: 60,
  })
  const extra = {
    profileText: `## 虚构昵称的专属总结\n\n你们常在某某小区3号楼聊 13800000000。`,
  }
  const cards = (masked: boolean) =>
    storyCards(2026, pair ? name : undefined, stats, analytics, lines, masked, extra)
  expect(cards(true)).toHaveLength(6)
  expect(JSON.stringify(cards(false))).toContain(text)
  expect(JSON.stringify(cards(false))).toContain('某某小区3号楼')
  const safe = JSON.stringify(cards(true))
  expect(safe).not.toMatch(/虚构昵称|example|uid_XY|138000|账号甲|头像地址|某某小区/)
  expect(safe).toContain('好呀')
  expect(filename(2026, pair)).toBe('story-2026-' + (pair ? 'pair' : 'all') + '-full.png')
  expect(filename(2026, pair, 1)).toBe('story-2026-' + (pair ? 'pair' : 'all') + '-night.png')
  expect(filename(2026, pair, 2)).toBe('story-2026-' + (pair ? 'pair' : 'all') + '-chemistry.png')
})
it('支持自由勾选切片拼长图，且可点击原文证据在抽屉回看本机原话', async () => {
  HTMLCanvasElement.prototype.getContext = (() => fakeCtx()) as never
  HTMLDialogElement.prototype.showModal ??= () => {}
  const { exportCanvas } = await import('./story')
  const fakeCards = Array.from({ length: 6 }, () => ({ width: 1080, height: 880 })) as never
  const sub = exportCanvas(fakeCards, [0, 2, 5])
  expect(sub.height).toBe(880 * 3)

  const { createPinia, setActivePinia } = await import('pinia')
  const { useApp } = await import('./stores/app')
  const story = (await import('./components/AnnualStory.vue')).default
  const pinia = createPinia()
  setActivePinia(pinia)
  useApp().availableContacts = [{ id: '0', name: '小满', messages: 24680, isGroup: false }]
  const view = mount(story, { props: { year: 2026 }, global: { plugins: [pinia] } })
  await flushPromises()
  expect(view.findAll('canvas')).toHaveLength(6)
  expect(view.get('button.primary').text()).toContain('导出整页长图')

  const checks = view.findAll('.slice-pick input[type="checkbox"]')
  await checks[0]!.trigger('change')
  expect(view.get('button.primary').text()).toContain('导出所选长图 (5/6)')

  const evidenceBtn = view.findAll('button').find((b) => b.text().includes('原文证据'))!
  await evidenceBtn.trigger('click')
  await flushPromises()
  expect(view.text()).toContain('来自本机原始聊天记录')
})
