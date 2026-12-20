// @vitest-environment jsdom
import { defineAsyncComponent, h, ref } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import { describe, expect, it } from 'vitest'
import ViewSwitch from './ViewSwitch.vue'

describe('页面切换', () => {
  it('同页更新保留输入框，换页后才重建', async () => {
    const wrapper = mount(ViewSwitch, {
      props: { viewKey: '/chat/:id?' },
      slots: { default: () => h('input') },
    })
    const input = wrapper.get('input').element
    await wrapper.setProps({ viewKey: '/chat/:id?' })
    expect(wrapper.get('input').element).toBe(input)
    await wrapper.setProps({ viewKey: '/setup' })
    expect(wrapper.get('input').element).not.toBe(input)
    wrapper.unmount()
  })

  it('等待异步标签时保留当前内容，快速改选后忽略迟到的组件', async () => {
    const tab = ref(0)
    let finish!: () => void
    const waiting = new Promise<void>((resolve) => (finish = resolve))
    const lazy = defineAsyncComponent(async () => {
      await waiting
      return () => h('div', '互动分析')
    })
    const wrapper = mount({
      setup: () => () =>
        h(ViewSwitch, { viewKey: tab.value }, () =>
          tab.value === 2 ? h(lazy) : h('div', tab.value === 0 ? '聊天概览' : '羁绊'),
        ),
    })
    tab.value = 2
    await flushPromises()
    expect(wrapper.text()).toBe('聊天概览')
    tab.value = 1
    await flushPromises()
    finish()
    await flushPromises()
    expect(wrapper.text()).toBe('羁绊')
    tab.value = 2
    await flushPromises()
    expect(wrapper.text()).toBe('互动分析')
    wrapper.unmount()
  })
})
