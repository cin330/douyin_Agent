// @vitest-environment jsdom
import { mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import DotNumber from './DotNumber.vue'
import Trend from './Trend.vue'

const rows = [
  { month: '2026-01', mine: 320, theirs: 680 },
  { month: '2026-02', mine: 1234, theirs: 760 },
  { month: '2026-03', mine: 0, theirs: 0 },
]

describe('按月收发', () => {
  it('默认定位总量峰值，预览移出后恢复选中月份，切换图形保留读数', async () => {
    const wrapper = mount(Trend, { props: { rows } })
    const buttons = wrapper.findAll('.month')
    const values = () => wrapper.findAllComponents(DotNumber).map((n) => n.props('value'))
    expect(values()).toEqual([1234, 760])
    expect(wrapper.get('.reading').text()).toBe('1,994 条')
    await buttons[0].trigger('click')
    expect(values()).toEqual([320, 680])
    expect(wrapper.get('.spot.mine').text()).toContain('32.0%')
    await buttons[1].trigger('pointerenter', { pointerType: 'mouse' })
    expect(values()).toEqual([1234, 760])
    await wrapper.get('.canvas').trigger('pointerleave')
    await wrapper.get('[title="堆叠柱状图"]').trigger('click')
    expect(wrapper.findAll('.column')).toHaveLength(3)
    expect(values()).toEqual([320, 680])
    expect(buttons[0].attributes('aria-pressed')).toBe('true')
  })

  it('键盘可跳转到边界，零值和空列表不出现无效百分比', async () => {
    const wrapper = mount(Trend, { props: { rows } })
    const buttons = wrapper.findAll('.month')
    await buttons[1].trigger('keydown', { key: 'End' })
    expect(buttons[2].attributes('tabindex')).toBe('0')
    expect(wrapper.text()).toContain('当月暂无消息')
    await buttons[2].trigger('keydown', { key: 'ArrowLeft' })
    expect(buttons[1].attributes('tabindex')).toBe('0')
    await wrapper.setProps({ rows: [] })
    expect(wrapper.text()).toContain('暂无月度统计')
    expect(wrapper.find('.reading').exists()).toBe(false)
  })

  it('切换范围后按新峰值显示，跨年份区分同月', async () => {
    const wrapper = mount(Trend, { props: { rows } })
    const prior = { month: '2025-01', mine: 520, theirs: 600 }
    await wrapper.setProps({ rows: [prior, rows[0]] })
    expect(wrapper.get('.spot.mine').text()).toContain('2025.01')
    await wrapper.findAll('.month')[1].trigger('click')
    expect(wrapper.get('.spot.mine').text()).toContain('2026.01')
  })

  it('点阵复用原有圆点，保留可读的千分位文本', async () => {
    const wrapper = mount(DotNumber, { props: { value: 998 } })
    const dots = wrapper.findAll('circle').map((node) => node.element)
    expect(dots).toHaveLength(3 * 5 * 7)
    const lit = wrapper.findAll('.lit').length
    await wrapper.setProps({ value: 999 })
    expect(wrapper.findAll('.lit').length).not.toBe(lit)
    expect(wrapper.findAll('circle').every((node, i) => node.element === dots[i])).toBe(true)
    await wrapper.setProps({ value: 1000 })
    expect(wrapper.text()).toBe('1,000')
    expect(wrapper.findAll('circle').at(-1)?.element).toBe(dots.at(-1))
  })
})
