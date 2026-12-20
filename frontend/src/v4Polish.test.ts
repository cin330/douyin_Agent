// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { mount, flushPromises, enableAutoUnmount } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { resolveDouyinEmoji, tokenizeDouyinEmoji } from './utils/douyinEmoji'
import { filename } from './story'
import { useApp } from './stores/app'
import AnnualStory from './components/AnnualStory.vue'
import StoryExport from './components/StoryExport.vue'
import AboutView from './views/AboutView.vue'
import { storyFiles } from './api/bridge'

enableAutoUnmount(afterEach)
afterEach(() => vi.restoreAllMocks())
HTMLDialogElement.prototype.showModal ??= () => {}

function mockCanvas() {
  const ctx = new Proxy(
    { measureText: () => ({ width: 0 }) },
    { get: (o, k) => Reflect.get(o, k) ?? (() => {}) },
  )
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(ctx as never)
}

it('解析抖音真实官方表情与互动复合表情编码', () => {
  expect(resolveDouyinEmoji('[憨笑]')).toBe('./douyin-emojis/hanxiao.png')
  expect(resolveDouyinEmoji('[捂脸]')).toBe('./douyin-emojis/wulian.png')
  expect(resolveDouyinEmoji('[晚上好-早点睡]')).toBe('./douyin-emojis/hanshui.png')
  expect(resolveDouyinEmoji('[早上好-太阳]')).toBe('./douyin-emojis/taiyang.png')
  expect(resolveDouyinEmoji('[晚上好-星星]')).toBe('./douyin-emojis/yueliang.png')
  expect(resolveDouyinEmoji('[续火花]')).toBe('./douyin-emojis/xuhuohuaba.png')
  expect(resolveDouyinEmoji('[流泪]')).toBe('./douyin-emojis/liulei.png')
  expect(resolveDouyinEmoji('[赞]')).toBe('./douyin-emojis/zan.png')
  expect(resolveDouyinEmoji('[不存在的随机码xyz]')).toBeNull()

  const tokens = tokenizeDouyinEmoji('早安[早上好-太阳]记得[续火花]哦')
  expect(tokens).toEqual([
    { type: 'text', value: '早安' },
    { type: 'emoji', value: '[早上好-太阳]', src: './douyin-emojis/taiyang.png' },
    { type: 'text', value: '记得' },
    { type: 'emoji', value: '[续火花]', src: './douyin-emojis/xuhuohuaba.png' },
    { type: 'text', value: '哦' },
  ])
})

it('关闭脱敏预览后同样允许导出原版拾光，并提示仅本机留念', async () => {
  mockCanvas()
  vi.spyOn(storyFiles, 'directory').mockResolvedValue('拾光原版目录')
  const view = mount(AnnualStory, { props: { year: 2026 }, global: { plugins: [createPinia()] } })
  await flushPromises()
  const switchInput = view.get('input[role="switch"]')
  await switchInput.setValue(false)
  await flushPromises()
  const exportBtn = view.get('button.primary')
  expect(exportBtn.attributes('disabled')).toBeUndefined()
  expect(exportBtn.text()).toContain('导出原版拾光')
  await exportBtn.trigger('click')
  await flushPromises()
  expect(view.get('dialog').text()).toContain('当前为未脱敏原版')
  expect(filename(2026, true, undefined, false)).toBe('story-2026-pair-private-full.png')
  expect(filename(2026, true, undefined, true)).toBe('story-2026-pair-full.png')

  const dlg = mount(StoryExport, { props: { count: 6, masked: false, busy: false } })
  await flushPromises()
  expect(dlg.text()).toContain('未脱敏原版')
})

it('作者介绍页展示 mytu、GitHub 与 QQ 邮箱信息', async () => {
  const view = mount(AboutView, { global: { plugins: [createPinia()] } })
  await flushPromises()
  expect(view.text()).toContain('mytu')
  expect(view.text()).toContain('https://github.com/cin330/douyin_Agent')
  expect(view.text()).toContain('1326576365@qq.com')
  expect(view.text()).toContain('100% 本地离线隐私承诺')
})

it('隐身脱敏模式稳定替换联系人昵称并可随时退出', () => {
  setActivePinia(createPinia())
  const app = useApp()
  app.stealth = false
  expect(app.displayName('林夏', 'douyin:1')).toBe('林夏')
  app.toggleStealth()
  expect(app.stealth).toBe(true)
  const masked1 = app.displayName('林夏', 'douyin:1')
  expect(masked1).toMatch(/^好友 \d{2}$/)
  expect(app.displayName('林夏', 'douyin:1')).toBe(masked1)
  expect(app.displayName('周末群', 'douyin:g1', true)).toMatch(/^群聊 \d{2}$/)
  app.toggleStealth()
  expect(app.stealth).toBe(false)
  expect(app.displayName('林夏', 'douyin:1')).toBe('林夏')
})
