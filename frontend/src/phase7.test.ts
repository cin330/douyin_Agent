// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { mount, flushPromises, enableAutoUnmount } from '@vue/test-utils'
import { createPinia } from 'pinia'
import AnnualStory from './components/AnnualStory.vue'
import StoryExport from './components/StoryExport.vue'
import { storyFiles, bridge } from './api/bridge'
import { companions, chapterFile, collage } from './story'
import { beatGrid, chapterTimes } from './reel/audio'
import { sizes } from './reel/frame'

enableAutoUnmount(afterEach)
afterEach(() => vi.restoreAllMocks())
HTMLDialogElement.prototype.showModal ??= () => {}
function canvas() {
  const ctx = new Proxy(
    { measureText: () => ({ width: 0 }) },
    { get: (o, k) => Reflect.get(o, k) ?? (() => {}) },
  )
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(ctx as never)
}
it('保存位置仅在点击导出后读取，取消不保存，单张和批量入口独立', async () => {
  canvas()
  const read = vi.spyOn(storyFiles, 'directory').mockResolvedValue('拾光 验收')
  const save = vi.spyOn(storyFiles, 'save')
  const view = mount(AnnualStory, { props: { year: 2026 }, global: { plugins: [createPinia()] } })
  await flushPromises()
  expect(read).not.toHaveBeenCalled()
  expect(view.find('dialog').exists()).toBe(false)
  await view.get('button.primary').trigger('click')
  await flushPromises()
  expect(view.get('dialog').text()).toContain('拾光 验收')
  expect(view.get('dialog').text()).toContain('短片')
  await view.get('dialog .actions button').trigger('click')
  expect(view.find('dialog').exists()).toBe(false)
  expect(save).not.toHaveBeenCalled()
  await view.get('.card-actions > button').trigger('click')
  await flushPromises()
  expect(view.get('dialog').text()).toContain('导出单张卡片')
  expect(view.get('dialog').text()).not.toContain('短片')
})
it('四宫格选超量时明确阻止导出，改用九宫格可确认', async () => {
  const view = mount(StoryExport, { props: { count: 6, busy: false } })
  await flushPromises()
  await view.findAll('.options button')[2].trigger('click')
  await view.get('select').setValue('2')
  expect(view.get('.primary').attributes('disabled')).toBeDefined()
  await view.get('select').setValue('3')
  await view.get('.primary').trigger('click')
  expect(view.emitted('confirm')).toEqual([['grid', 3, false]])
})
it('拼图按卡片画幅生成，代号和固定文件名不传递真实身份', async () => {
  canvas()
  const stats = await bridge.getStats(2026)
  const safe = JSON.stringify(companions(stats, true, false))
  for (const item of stats.contacts) expect(safe).not.toContain(item.name)
  expect(safe).not.toContain('convId')
  expect(chapterFile(0)).toBe('01-年度足迹.png')
  for (const side of [2, 3] as const) {
    const tiles = Array.from({ length: side ** 2 }, () => document.createElement('canvas'))
    const cards = tiles.map(() => ({
      year: 2026,
      heading: '年度',
      title: '标题',
      kicker: '简述',
    })) as never
    const grid = collage(tiles, cards, stats, false, side, side === 3)
    expect([grid.width, grid.height]).toEqual([side * 1080, side === 3 ? 4320 : 2160])
  }
})
it('节拍检测和 15 到 30 秒章节边界保持单调，兼容四种画幅', () => {
  const signal = new Float32Array(48000 * 8)
  for (let i = 0; i < signal.length; i += 24000) signal[i] = 0.8
  expect(beatGrid(signal, 48000).bpm).toBe(120)
  expect(sizes['9:16']).toEqual([1080, 1920])
  expect(Object.keys(sizes)).toHaveLength(4)
  for (const duration of [15, 18, 24, 30]) {
    const t = chapterTimes(6, duration, 120, 0.1)
    expect(t[0]).toBe(0)
    expect(t.at(-1)).toBe(duration)
    expect(t.slice(1).every((n, i) => n > t[i])).toBe(true)
  }
})
