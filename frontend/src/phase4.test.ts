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
it('快捷键冲突可改键并重试', async () => {
  ipc.mockRejectedValueOnce('快捷键被占用').mockResolvedValueOnce('Ctrl+Alt+R')
  vi.resetModules()
  vi.doMock('./api/bridge', () => ({ demo: false }))
  const component = (await import('./components/QuickSettings.vue')).default
  const view = mount(component)
  await flushPromises()
  expect(view.text()).toContain('被占用')
  await view.get('input').setValue('Ctrl+Alt+R')
  await view.get('button').trigger('click')
  await flushPromises()
  expect(ipc).toHaveBeenLastCalledWith('quick_shortcut', { key: 'Ctrl+Alt+R' })
  expect(view.text()).not.toContain('被占用')
  vi.doUnmock('./api/bridge')
})
it.each([true, false])('分享数据仅含代号和统计，双人模式 %s', async (pair) => {
  const stats = await bridge.getStats(2026)
  const analytics = await bridge.getInteractionAnalytics(2026)
  const name = '虚构昵称'
  const text = '好呀，虚构昵称，https://example.invalid/123，@uid_XY，13800000000，账号甲'
  const lines = [{ mine: false, sender: name, time: '', text }]
  Object.assign(analytics.spark.streakRanking[0]!, { name, convId: 'uid_XY', avatar: '头像地址' })
  const cards = (masked: boolean) =>
    storyCards(2026, pair ? name : undefined, stats, analytics, lines, masked)
  expect(JSON.stringify(cards(false))).toContain(text)
  const safe = JSON.stringify(cards(true))
  expect(safe).not.toMatch(/虚构昵称|example|uid_XY|138000|账号甲|头像地址/)
  expect(safe).toContain('好呀')
  expect(filename(2026, pair)).toBe('story-2026-' + (pair ? 'pair' : 'all') + '-full.png')
})
