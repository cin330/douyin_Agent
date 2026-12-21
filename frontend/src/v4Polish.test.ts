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
import ChatView from './views/ChatView.vue'
import ChangelogModal from './components/ChangelogModal.vue'
import DisclaimerModal from './components/DisclaimerModal.vue'
import {
  DISCLAIMER_STORAGE_KEY,
  DISCLAIMER_VERSION,
  acceptDisclaimer,
  shouldShowDisclaimer,
} from './disclaimer'
import { bridge, storyFiles, type StreamEvent } from './api/bridge'
import { useChat } from './stores/chat'
import { router } from './router'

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

it('作者介绍页展示 mytu、GitHub、联系邮箱、MIT 协议与永久免费防骗声明', async () => {
  const view = mount(AboutView, { global: { plugins: [createPinia()] } })
  await flushPromises()
  expect(view.text()).toContain('mytu')
  expect(view.text()).toContain('https://github.com/cin330/douyin_Agent')
  expect(view.text()).toContain('qi_yu@immytu.shop')
  expect(view.text()).toContain('MIT')
  expect(view.text()).toContain('付费的都是骗子')
  expect(view.text()).toContain('100% 本地离线隐私承诺')
})

it('首次启动免责声明弹窗要求勾选后方可同意，并持久化状态', async () => {
  localStorage.removeItem(DISCLAIMER_STORAGE_KEY)
  expect(shouldShowDisclaimer()).toBe(true)
  const view = mount(DisclaimerModal, { props: { required: true } })
  await flushPromises()
  expect(view.text()).toContain('付费的都是骗子')
  expect(view.text()).toContain('MIT')
  const okBtn = view.get('button.primary')
  expect(okBtn.attributes('disabled')).toBeDefined()
  await view.get('input[type="checkbox"]').setValue(true)
  expect(okBtn.attributes('disabled')).toBeUndefined()
  await okBtn.trigger('click')
  expect(view.emitted('accept')).toHaveLength(1)
  acceptDisclaimer()
  expect(localStorage.getItem(DISCLAIMER_STORAGE_KEY)).toBe(DISCLAIMER_VERSION)
  expect(shouldShowDisclaimer()).toBe(false)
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

it('离开栖语 AI 页面或切换其他标签不会中断正在进行的回答生成', async () => {
  const pinia = createPinia()
  setActivePinia(pinia)
  const chat = useChat()
  let emit!: (e: StreamEvent) => void
  const stop = vi.fn()
  vi.spyOn(bridge, 'listSessions').mockResolvedValue([])
  vi.spyOn(bridge, 'askStream').mockImplementation(async (_, onEvent) => {
    emit = onEvent
    return stop
  })
  vi.spyOn(window, 'scrollTo').mockImplementation(() => {})

  await router.push('/chat')
  await router.isReady()
  const view = mount(ChatView, { global: { plugins: [pinia, router] } })
  await flushPromises()

  await chat.send({ question: '最近和谁聊得最多？', skills: [], replyInStyle: false })
  const sid = chat.current
  expect(chat.streaming).toBe(true)
  expect(chat.streamingSessionId).toBe(sid)

  // 模拟用户离开「栖语 AI」页面切去其他页面：不应中止生成
  view.unmount()
  expect(stop).not.toHaveBeenCalled()
  expect(chat.streaming).toBe(true)
  expect(chat.streamingSessionId).toBe(sid)

  // 后台继续收到流式分片与完成事件
  emit({ type: 'delta', text: '**最近**聊得最多的是小夏。' })
  emit({ type: 'done', messageId: 'm-bg-1' })

  expect(chat.streaming).toBe(false)
  expect(chat.streamingSessionId).toBe('')
  const session = chat.sessions.find((s) => s.id === sid)
  expect(session?.messages[1]?.text).toBe('**最近**聊得最多的是小夏。')
  expect(session?.messages[1]?.note).toBeUndefined()
})

it('关于页与更新公告弹窗完整渲染 Markdown 更新日志而非原始符号', async () => {
  const pinia = createPinia()
  setActivePinia(pinia)
  vi.spyOn(bridge, 'checkUpdate').mockResolvedValue({
    currentVersion: '0.2.1',
    latestVersion: '0.2.2',
    hasUpdate: true,
    releaseName: '栖语 v0.2.2',
    releaseNotes: '> **永久完全免费**：详见 [MIT 协议](https://github.com/cin330/douyin_Agent/blob/main/LICENSE)\n\n- 修复 `Markdown` 渲染',
    releaseUrl: 'https://github.com/cin330/douyin_Agent/releases/tag/v0.2.2',
    publishedAt: '2026-12-21T08:00:00Z',
    installerAsset: null,
    checkedAt: 1766304000,
  })

  const about = mount(AboutView, { global: { plugins: [pinia] } })
  const checkBtn = about.findAll('button').find((b) => b.text().includes('检查更新'))!
  await checkBtn.trigger('click')
  await flushPromises()
  expect(about.find('.update-box blockquote strong').text()).toBe('永久完全免费')
  expect(about.find('.update-box code').text()).toBe('Markdown')
  expect(about.find('.update-box').text()).not.toContain('**')
  expect(about.find('.update-box').text()).not.toContain('](https://')

  const modal = mount(ChangelogModal, { global: { plugins: [pinia] } })
  const modalCheck = modal.findAll('button').find((b) => b.text().includes('检查更新'))!
  await modalCheck.trigger('click')
  await flushPromises()
  expect(modal.find('.update-banner blockquote strong').text()).toBe('永久完全免费')
  expect(modal.find('.update-banner').text()).not.toContain('**')
})
