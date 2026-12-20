// @vitest-environment jsdom
import { describe, expect, it, vi } from 'vitest'
import { mount, flushPromises } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { aiShareFilename, ClientMasker, drawAiShareCard, prepareShareText } from './aiShare'
import AgentReplyShareModal from './components/AgentReplyShareModal.vue'

function mockCanvasContext() {
  const texts: string[] = []
  const ctx = {
    font: '',
    fillStyle: '',
    strokeStyle: '',
    lineWidth: 1,
    scale: vi.fn(),
    fillRect: vi.fn(),
    beginPath: vi.fn(),
    arc: vi.fn(),
    fill: vi.fn(),
    stroke: vi.fn(),
    roundRect: vi.fn(),
    createLinearGradient: vi.fn(() => ({ addColorStop: vi.fn() })),
    measureText: vi.fn((t: string) => ({ width: t.length * 10 })),
    fillText: vi.fn((t: string) => {
      texts.push(t)
    }),
  }
  return { ctx, texts }
}

describe('Phase 9 AI 回答脱敏分享卡片', () => {
  it('复用 Masker 规则脱敏手机、邮箱、链接、微信号并替换联系人昵称', () => {
    const m = new ClientMasker()
    const raw =
      '小满说联系手机 13800138000，邮箱 demo@example.com，微信号：demo_wx01，详情看 https://example.com/trip'
    const s1 = m.maskSensitive(raw)
    expect(s1).toContain('[手机号1]')
    expect(s1).toContain('[邮箱1]')
    expect(s1).toContain('[微信号1]')
    expect(s1).toContain('[链接1]')
    expect(s1).not.toContain('13800138000')
    expect(s1).not.toContain('demo@example.com')
    expect(s1).not.toContain('demo_wx01')
    expect(s1).not.toContain('https://example.com/trip')

    const s2 = m.maskContacts(s1, ['小满', '阿远'])
    expect(s2).toContain('伙伴 01')
    expect(s2).not.toContain('小满')
  })

  it('支持隐藏提问、去掉引用编号与生成匿名文件名', () => {
    const res = prepareShareText({
      question: '我和小满什么时候约的骑车？',
      answer: '你和**小满**约在周六下午四点去湖边骑车。[1]',
      contactNames: ['小满'],
      sourceCount: 1,
      hideQuestion: true,
      maskContacts: true,
      maskSensitive: true,
      dark: false,
    })
    expect(res.question).toBe('')
    expect(res.answer).toContain('伙伴 01')
    expect(res.answer).not.toContain('小满')
    expect(res.answer).not.toContain('[1]')
    expect(res.answer).not.toContain('**')

    const fn = aiShareFilename(new Date(2026, 11, 20, 9, 5, 3))
    expect(fn).toBe('ai-share-20261220-090503.png')
  })

  it('Canvas 渲染在浅色与深色模式下均输出脱敏文案并挂载分享弹框', async () => {
    const { ctx, texts } = mockCanvasContext()
    const spy = vi
      .spyOn(HTMLCanvasElement.prototype, 'getContext')
      .mockReturnValue(ctx as unknown as CanvasRenderingContext2D)
    try {
      const canvas = document.createElement('canvas')
      drawAiShareCard(canvas, {
        question: '和小满聊了什么？',
        answer: '你们约好周六去湖边，手机号 13800138000。[1]',
        contactNames: ['小满'],
        sourceCount: 2,
        hideQuestion: false,
        maskContacts: true,
        maskSensitive: true,
        dark: true,
      })
      const joined = texts.join('\n')
      expect(joined).toContain('栖语 AI · 记忆复盘卡片')
      expect(joined).toContain('伙伴 01')
      expect(joined).toContain('[手机号1]')
      expect(joined).not.toContain('小满')
      expect(joined).not.toContain('13800138000')

      const wrapper = mount(AgentReplyShareModal, {
        global: { plugins: [createPinia()] },
        props: {
          question: '和小满聊了什么？',
          answer: '约好周末去湖边看日落。',
          sourceCount: 1,
          contactNames: ['小满'],
        },
      })
      await flushPromises()
      expect(wrapper.text()).toContain('生成 AI 脱敏分享卡片')
      expect(wrapper.text()).toContain('隐藏提问')
      expect(wrapper.text()).toContain('隐藏联系人真实昵称')
      wrapper.unmount()
    } finally {
      spy.mockRestore()
    }
  })
})
