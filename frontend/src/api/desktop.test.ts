// @vitest-environment jsdom
import { beforeEach, afterEach, describe, expect, it, vi } from 'vitest'
import { mount, flushPromises } from '@vue/test-utils'
import { createPinia } from 'pinia'
import { createMemoryHistory, createRouter } from 'vue-router'
import { mockIPC, clearMocks } from '@tauri-apps/api/mocks'
import type { Channel } from '@tauri-apps/api/core'
import type { AppConfig, StreamEvent, TaskProgressEvent } from './types'

// 桌面环境必须在桥接模块初始化之前存在，避免误测到浏览器演示实现。
mockIPC(() => {})
const { bridge, demo } = await import('./bridge')
const { default: App } = await import('../App.vue')
const { default: MemoryView } = await import('../views/MemoryView.vue')

const info = { messages: 2304, conversations: 8, vectors: 107, builtAt: null, years: [2026, 2025] }
const config: AppConfig = {
  llm: { baseUrl: 'https://original.invalid', model: '示例', hasKey: true },
  privacy: { masking: true, includeGroups: false },
  embedding: { model: '示例本地模型', directory: '' },
}
const calls = vi.fn()
beforeEach(() => {
  calls.mockReset()
  mockIPC(calls)
})
afterEach(clearMocks)

describe('桌面 IPC 隔离与概览', () => {
  it('首屏只发出只读命令，统计不可用时保留旧库概览，明确操作后才读取会话', async () => {
    expect(demo).toBe(false)
    calls.mockImplementation((name) => {
      if (name === 'get_app_lock_status')
        return {
          configured: false,
          locked: false,
          autoLockMinutes: 0,
          windowsHelloEnabled: false,
          windowsHelloSupported: false,
        }
      if (name === 'get_overview') return info
      if (name === 'list_sessions') return [{ id: 'one', title: '虚构历史', messages: [] }]
      throw 'missing command'
    })
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [
        { path: '/memory', component: MemoryView },
        { path: '/:pathMatch(.*)*', component: { template: '<div/>' } },
      ],
    })
    await router.push('/memory')
    const wrapper = mount(App, { global: { plugins: [createPinia(), router] } })
    try {
      await flushPromises()
      const dataCalls = calls.mock.calls.filter(([name]) => !String(name).startsWith('plugin:'))
      expect(dataCalls).toEqual([
        ['get_app_lock_status', {}],
        ['get_overview', {}],
        ['get_stats', { year: 2026 }],
      ])
      expect(wrapper.find('.hero').text()).toContain('2,304')
      expect(wrapper.findAll('nav a').map((link) => link.text())).toEqual([
        '记忆空间', '聊天档案', '栖语 AI', '记忆同步', '模型设置', '关于作者',
      ])
      expect(wrapper.text()).toContain('详细统计尚不可用')
      expect(wrapper.text()).not.toContain('演示数据')
      await wrapper.get('.load-history').trigger('click')
      await flushPromises()
      const afterClickDataCalls = calls.mock.calls.filter(
        ([name]) => !String(name).startsWith('plugin:'),
      )
      expect(afterClickDataCalls.at(-1)).toEqual(['list_sessions', {}])
      expect(wrapper.text()).toContain('虚构历史')
    } finally {
      wrapper.unmount()
    }
  })
  it('概览异常直接传递给调用方，不启用演示库', async () => {
    calls.mockRejectedValue('无法打开本机数据库，请检查数据目录。')
    await expect(bridge.getOverview()).rejects.toContain('检查数据目录')
  })
})

describe('配置与凭据边界', () => {
  it('只向页面提供有无密钥的状态，读取结果中不保留密钥字段', async () => {
    calls.mockResolvedValue({ ...config, llm: { ...config.llm, apiKey: '占位' } })
    expect(await bridge.getConfig()).toEqual(config)
  })
  it('原接口有密钥时，阻止新接口无密钥测试和拉取模型列表', async () => {
    calls.mockResolvedValue(config)
    const changed = { ...config.llm, baseUrl: 'https://another.invalid', hasKey: false }
    await expect(bridge.testLlmConnection(changed)).rejects.toContain('先保存')
    await expect(bridge.listModels(changed)).rejects.toContain('先保存')
    expect(calls.mock.calls.map((c) => c[0])).toEqual(['get_config', 'get_config'])
  })
  it('更换服务并移除旧密钥时显式提交 hasKey=false', async () => {
    const cfg = { ...config, llm: { baseUrl: 'http://localhost:11434/v1', model: '本地模型' } }
    await bridge.saveConfig(cfg)
    expect(calls).toHaveBeenCalledWith('save_config', {
      cfg: { ...cfg, llm: { ...cfg.llm, hasKey: false } },
    })
  })
  it('原地址保留凭据时可以测试及拉取列表', async () => {
    calls.mockImplementation((name) => (name === 'get_config' ? config : undefined))
    await bridge.testLlmConnection(config.llm)
    await bridge.listModels(config.llm)
    expect(calls).toHaveBeenCalledWith('test_llm_connection', { cfg: config.llm })
    expect(calls).toHaveBeenCalledWith('list_models', { cfg: config.llm })
  })
})

describe('请求参数和 Channel', () => {
  it('空联系人表示不限制范围，取消时传回问答任务 ID', async () => {
    const received = vi.fn()
    calls.mockImplementation((name, args) => {
      if (name === 'ask_stream') {
        const channel = args.onEvent as Channel<StreamEvent>
        channel.onmessage({ type: 'meta', sources: [], skills: [] })
        channel.onmessage({ type: 'delta', text: '片段' })
        return 'ask-id'
      }
    })
    const req = {
      sessionId: 'session',
      question: '测试问答',
      sinceTs: 20,
      untilTs: 40,
      skills: ['闲聊'],
      replyInStyle: false,
    }
    const cancel = await bridge.askStream({ ...req, contacts: [] }, received)
    expect(JSON.parse(JSON.stringify(calls.mock.calls[0]![1].req))).toEqual(req)
    expect(received.mock.calls).toEqual([
      [{ type: 'meta', sources: [], skills: [] }],
      [{ type: 'delta', text: '片段' }],
    ])
    await cancel()
    expect(calls).toHaveBeenLastCalledWith('cancel_task', { taskId: 'ask-id' })
  })
  it('同步任务保留含逗号的完整会话 ID，进度和取消对应同一个任务', async () => {
    const received = vi.fn()
    const event: TaskProgressEvent = {
      taskId: 'sync-id',
      step: '整理消息',
      progress: 25,
      status: 'running',
    }
    calls.mockImplementation((name, args) => {
      if (name === 'start_task') {
        const channel = args.onProgress as Channel<TaskProgressEvent>
        channel.onmessage(event)
        return event.taskId
      }
    })
    const req = { kind: 'sync', ids: ['示例,一组', '二组'], incremental: true } as const
    const id = await bridge.startTask({ ...req, ids: [...req.ids] }, received)
    expect(calls.mock.calls[0]![1].req).toEqual(req)
    expect(received).toHaveBeenCalledWith(event)
    await bridge.cancelTask(id)
    expect(calls).toHaveBeenLastCalledWith('cancel_task', { taskId: 'sync-id' })
  })
  it('下钻、预览、导出、登录和历史管理保持约定的参数名', async () => {
    await bridge.getSlot(null, 6, 23)
    await bridge.getProfile()
    await bridge.saveProfile('示例')
    await bridge.getReport(2025)
    await bridge.exportReport(2025)
    await bridge.getChunkContext('片段', 20, 20)
    await bridge.deleteSession('对话')
    await bridge.login()
    await bridge.listConversations()
    await bridge.chooseFiles()
    expect(calls.mock.calls).toEqual([
      ['get_slot', { year: null, weekday: 6, hour: 23 }],
      ['get_profile', {}],
      ['save_profile', { text: '示例' }],
      ['get_report', { year: 2025 }],
      ['export_report', { year: 2025 }],
      ['get_chunk_context', { chunkId: '片段', before: 20, after: 20 }],
      ['delete_session', { sessionId: '对话' }],
      ['login', { cookie: undefined }],
      ['list_conversations', {}],
      ['choose_files', {}],
    ])
  })
  it('Phase 1 范围筛选、圈子管理与范围化心象透传约定参数名', async () => {
    await bridge.getStats(2025, { convIds: ['c_a', 'c_b'] })
    await bridge.getStats(null, { convIds: ['c_a'], since: 100, until: 200 })
    await bridge.getSlot(2025, 2, 20, { convIds: ['c_a', 'c_b'] })
    await bridge.getProfile({ convIds: ['c_a'], year: 2025 })
    await bridge.saveProfile('正文', { manualNotes: '备注', convIds: ['c_a'], year: 2025 })
    await bridge.listContactGroups()
    await bridge.saveContactGroup('大学室友', ['c_a', 'c_b'], 'g1')
    await bridge.deleteContactGroup('g1')
    expect(calls.mock.calls).toEqual([
      ['get_stats', { year: 2025, convIds: ['c_a', 'c_b'] }],
      ['get_stats', { year: null, convIds: ['c_a'], since: 100, until: 200 }],
      ['get_slot', { year: 2025, weekday: 2, hour: 20, convIds: ['c_a', 'c_b'] }],
      ['get_profile', { convIds: ['c_a'], year: 2025 }],
      ['save_profile', { text: '正文', manualNotes: '备注', convIds: ['c_a'], year: 2025 }],
      ['list_contact_groups', {}],
      ['save_contact_group', { id: 'g1', name: '大学室友', convIds: ['c_a', 'c_b'] }],
      ['delete_contact_group', { id: 'g1' }],
    ])
  })
  it('Phase 2 互动分析、区间原话与每日记忆提醒透传约定参数名', async () => {
    await bridge.getInteractionAnalytics(2025, { convIds: ['c_a'], granularity: 'month' })
    await bridge.getPeriodMessages(1000, 2000, { convIds: ['c_a'], limit: 40 })
    await bridge.getDailyMemoryCards({ convIds: ['c_a'], referenceDate: '2025-02-28', fadingDays: 45 })
    await bridge.takePendingDailyReminder()
    expect(calls.mock.calls).toEqual([
      ['get_interaction_analytics', { year: 2025, convIds: ['c_a'], granularity: 'month' }],
      ['get_period_messages', { startTs: 1000, endTs: 2000, convIds: ['c_a'], limit: 40 }],
      [
        'get_daily_memory_cards',
        { convIds: ['c_a'], referenceDate: '2025-02-28', fadingDays: 45 },
      ],
      ['take_pending_daily_reminder', {}],
    ])
  })
  it('Phase 5 跨平台人物合并拆分与单人视图 personId 透传约定参数名', async () => {
    await bridge.listPersons()
    await bridge.savePerson('林夏', ['douyin:1001', 'wechat:1001'], { id: 'p1', note: '同窗' })
    await bridge.getProfile({ convIds: ['douyin:1001', 'wechat:1001'], year: 2025, personId: 'p1' })
    await bridge.saveProfile('正文', {
      manualNotes: '备注',
      convIds: ['douyin:1001', 'wechat:1001'],
      year: 2025,
      personId: 'p1',
    })
    await bridge.deletePerson('p1')
    expect(calls.mock.calls).toEqual([
      ['list_persons', {}],
      ['save_person', { id: 'p1', name: '林夏', note: '同窗', convIds: ['douyin:1001', 'wechat:1001'] }],
      ['get_profile', { convIds: ['douyin:1001', 'wechat:1001'], year: 2025, personId: 'p1' }],
      [
        'save_profile',
        {
          text: '正文',
          manualNotes: '备注',
          convIds: ['douyin:1001', 'wechat:1001'],
          year: 2025,
          personId: 'p1',
        },
      ],
      ['delete_person', { id: 'p1' }],
    ])
  })
  it('检查更新与打开官方发布页透传约定命令与参数', async () => {
    await bridge.checkUpdate()
    await bridge.openReleaseUrl('https://github.com/cin330/douyin_Agent/releases')
    expect(calls.mock.calls).toEqual([
      ['check_update', {}],
      ['open_release_url', { url: 'https://github.com/cin330/douyin_Agent/releases' }],
    ])
  })
  it('自定义拾光导出位置透传目录选择、读写与报告导出参数', async () => {
    await bridge.getStoryExportDir()
    await bridge.chooseDirectory('选择拾光导出位置')
    await bridge.setStoryExportDir('D:\\拾光导出')
    await bridge.exportReport(2026, 'D:\\拾光导出')
    await bridge.setStoryExportDir(null)
    expect(calls.mock.calls).toEqual([
      ['get_story_export_dir', {}],
      ['choose_directory', { title: '选择拾光导出位置' }],
      ['set_story_export_dir', { dir: 'D:\\拾光导出' }],
      ['export_report', { year: 2026, dir: 'D:\\拾光导出' }],
      ['set_story_export_dir', { dir: null }],
    ])
  })
  it('Phase 8 系统治理、应用锁、自定义数据存放位置与定时同步透传约定命令', async () => {
    await bridge.getDataLocation()
    await bridge.changeDataLocation('D:\\QiyuData', true)
    await bridge.resetDataLocation(false)
    await bridge.getAppLockStatus()
    await bridge.setAppLockPassword({
      currentPassword: null,
      newPassword: 'secret-2026',
      autoLockMinutes: 15,
      windowsHelloEnabled: true,
    })
    await bridge.lockApp()
    await bridge.unlockAppWithPassword('secret-2026')
    await bridge.forgotAppLockReset(true)
    await bridge.getGovernanceSettings()
    await bridge.saveGovernanceSettings({
      desktop: { closeAction: 'tray', launchOnStartup: true },
      network: { mode: 'custom', proxyUrl: 'socks5://127.0.0.1:1080' },
      updater: { mirrors: ['https://ghfast.top'], verifySha256: true },
    })
    await bridge.applyWindowCloseAction('tray', true)
    await bridge.getStorageUsage()
    await bridge.clearReclaimableCache()
    await bridge.runDiagnostics()
    await bridge.listSyncSchedules()
    await bridge.saveSyncSchedule({
      name: '每晚同步',
      convNames: ['小王'],
      frequency: 'daily',
      hour: 22,
      weekday: null,
      enabled: true,
      autoBuild: true,
    })
    await bridge.toggleSyncSchedule('s1', false)
    await bridge.deleteSyncSchedule('s1')
    await bridge.listSyncRuns(10)

    expect(calls.mock.calls.map(([cmd]) => cmd)).toEqual([
      'get_data_location',
      'change_data_location',
      'reset_data_location',
      'get_app_lock_status',
      'set_app_lock_password',
      'lock_app',
      'unlock_app_with_password',
      'forgot_app_lock_reset',
      'get_governance_settings',
      'save_governance_settings',
      'apply_window_close_action',
      'get_storage_usage',
      'clear_reclaimable_cache',
      'run_diagnostics',
      'list_sync_schedules',
      'save_sync_schedule',
      'toggle_sync_schedule',
      'delete_sync_schedule',
      'list_sync_runs',
    ])
  })
})

it('临时输入的密钥保留在同一服务，更换接口时立即清空', async () => {
  calls.mockImplementation((name) =>
    name === 'get_config'
      ? { ...config, llm: { ...config.llm, baseUrl: 'https://original.invalid/' } }
      : undefined,
  )
  const { default: SetupView } = await import('../views/SetupView.vue')
  const wrapper = mount(SetupView, { global: { plugins: [createPinia()] } })
  try {
    await flushPromises()
    const address = wrapper.get('input[placeholder="https://…"]')
    const field = wrapper.get('input[type=password]')
    await field.setValue('临时测试')
    await address.setValue('original.invalid')
    expect((field.element as HTMLInputElement).value).toBe('临时测试')
    await address.setValue('https://another.invalid')
    expect((field.element as HTMLInputElement).value).toBe('')
    await bridge.listModels(config.llm)
    expect(calls).toHaveBeenLastCalledWith('list_models', { cfg: config.llm })
  } finally {
    wrapper.unmount()
  }
})
