import { Channel, invoke, isTauri } from '@tauri-apps/api/core'
import type {
  AppBridge,
  AppConfig,
  DailyNotificationPayload,
  LlmConfig,
  ProfileScopeOptions,
  StatsFilterOptions,
  StreamEvent,
  TaskProgressEvent,
  UpdateDownloadProgress,
} from './types'

export type * from './types'
export const demo = !isTauri() && !('__TAURI_INTERNALS__' in globalThis)
export const uid = () => crypto.randomUUID()

export function normalizeBaseUrl(raw: string) {
  let url = raw.trim().replace(/\/+$/, '')
  if (url && !/^[a-zA-Z][a-zA-Z\d+.-]*:\/\//.test(url)) url = 'https://' + url
  return url
}

function statsFilterArgs(opts?: StatsFilterOptions) {
  const extra: Record<string, unknown> = {}
  if (opts?.convIds !== undefined && opts.convIds !== null) extra.convIds = opts.convIds
  if (opts?.since != null) extra.since = opts.since
  if (opts?.until != null) extra.until = opts.until
  return extra
}

function profileScopeArgs(opts?: ProfileScopeOptions) {
  const extra: Record<string, unknown> = {}
  if (opts?.convIds !== undefined && opts.convIds !== null) extra.convIds = opts.convIds
  if (opts?.year !== undefined && opts.year !== null) extra.year = opts.year
  if (opts?.personId) extra.personId = opts.personId
  return extra
}

// 宿主可能在未传密钥时回用旧配置。切换服务或清除密钥后，先保存再发起无密钥请求。
async function checkStoredKey(cfg: LlmConfig) {
  if (cfg.apiKey?.trim()) return
  const { llm } = await desktop.getConfig()
  if (llm.hasKey && (normalizeBaseUrl(cfg.baseUrl) !== normalizeBaseUrl(llm.baseUrl) || !cfg.hasKey)) {
    throw '为避免沿用原来的密钥，请填写新密钥，或先保存设置再试。'
  }
}

// 桌面端始终走 IPC。命令缺失时显示错误，避免把示例统计混入真实记忆空间。
const desktop: AppBridge = {
  getOverview: () => invoke('get_overview'),
  async getConfig() {
    const cfg = await invoke<AppConfig>('get_config')
    const { baseUrl, model, hasKey } = cfg.llm
    return { ...cfg, llm: { baseUrl, model, hasKey: !!hasKey } }
  },
  async saveConfig(cfg) {
    const llm = { ...cfg.llm }
    if (!llm.apiKey?.trim()) {
      delete llm.apiKey
      if (llm.hasKey) await checkStoredKey(llm)
      llm.hasKey = !!llm.hasKey
    }
    return invoke('save_config', { cfg: { ...cfg, llm } })
  },
  async testLlmConnection(cfg) {
    await checkStoredKey(cfg)
    return invoke('test_llm_connection', { cfg })
  },
  async listModels(cfg) {
    await checkStoredKey(cfg)
    return invoke('list_models', { cfg })
  },
  checkUpdate: () => invoke('check_update'),
  openReleaseUrl: (url) => invoke('open_release_url', { url }),
  getStats: (year, opts) => invoke('get_stats', { year, ...statsFilterArgs(opts) }),
  getDouyinRituals: (year, opts) =>
    invoke('get_douyin_rituals', { year, ...statsFilterArgs(opts) }),
  getSlot: (year, weekday, hour, opts) =>
    invoke('get_slot', { year, weekday, hour, ...statsFilterArgs(opts) }),
  getProfile: (opts) => invoke('get_profile', profileScopeArgs(opts)),
  saveProfile: (text, opts) => {
    const args: Record<string, unknown> = { text, ...profileScopeArgs(opts) }
    if (opts?.manualNotes !== undefined) args.manualNotes = opts.manualNotes
    return invoke('save_profile', args)
  },
  listContactGroups: () => invoke('list_contact_groups'),
  saveContactGroup: (name, convIds, id) =>
    invoke('save_contact_group', { ...(id ? { id } : {}), name, convIds }),
  deleteContactGroup: (id) => invoke('delete_contact_group', { id }),
  listPersons: () => invoke('list_persons'),
  savePerson: (name, convIds, opts) =>
    invoke('save_person', {
      ...(opts?.id ? { id: opts.id } : {}),
      name,
      ...(opts?.note !== undefined ? { note: opts.note } : {}),
      convIds,
    }),
  deletePerson: (id) => invoke('delete_person', { id }),
  getInteractionAnalytics: (year, opts) =>
    invoke('get_interaction_analytics', {
      year,
      ...statsFilterArgs(opts),
      ...(opts?.granularity ? { granularity: opts.granularity } : {}),
    }),
  getPeriodMessages: (startTs, endTs, opts) =>
    invoke('get_period_messages', {
      startTs,
      endTs,
      ...(opts?.convIds !== undefined && opts.convIds !== null ? { convIds: opts.convIds } : {}),
      ...(opts?.limit != null ? { limit: opts.limit } : {}),
    }),
  getDailyMemoryCards: (opts) => {
    const args: Record<string, unknown> = {}
    if (opts?.convIds !== undefined && opts.convIds !== null) args.convIds = opts.convIds
    if (opts?.referenceDate) args.referenceDate = opts.referenceDate
    if (opts?.fadingDays != null) args.fadingDays = opts.fadingDays
    return invoke('get_daily_memory_cards', args)
  },
  takePendingDailyReminder: () => invoke('take_pending_daily_reminder'),
  listMemoryItems: (opts) => {
    const args: Record<string, unknown> = {}
    if (opts?.convIds !== undefined && opts.convIds !== null) args.convIds = opts.convIds
    if (opts?.category) args.category = opts.category
    if (opts?.status) args.status = opts.status
    if (opts?.limit != null) args.limit = opts.limit
    return invoke('list_memory_items', args)
  },
  updateMemoryItemStatus: (id, status) => invoke('update_memory_item_status', { id, status }),
  deleteMemoryItem: (id) => invoke('delete_memory_item', { id }),
  extractMemoryItems: (useLlm = false) => invoke('extract_memory_items', { useLlm }),
  listEpisodes: (year, opts) =>
    invoke('list_episodes', {
      year,
      ...statsFilterArgs(opts),
      ...(opts?.limit != null ? { limit: opts.limit } : {}),
    }),
  compareYears: (yearA, yearB, opts) =>
    invoke('compare_years', {
      yearA,
      yearB,
      ...(opts?.convIds !== undefined && opts.convIds !== null ? { convIds: opts.convIds } : {}),
    }),
  listUserFacts: (opts) =>
    invoke('list_user_facts', {
      ...(opts?.convId !== undefined ? { convId: opts.convId } : {}),
      ...(opts?.includeDisabled !== undefined ? { includeDisabled: opts.includeDisabled } : {}),
    }),
  saveUserFact: (input) => invoke('save_user_fact', input),
  toggleUserFact: (id, enabled) => invoke('toggle_user_fact', { id, enabled }),
  deleteUserFact: (id) => invoke('delete_user_fact', { id }),
  getReport: (year) => invoke('get_report', { year }),
  exportReport: (year, dir) =>
    invoke('export_report', dir ? { year, dir } : { year }),
  getStoryExportDir: () => invoke('get_story_export_dir'),
  setStoryExportDir: (dir) => invoke('set_story_export_dir', { dir }),
  chooseDirectory: (title) => invoke('choose_directory', title ? { title } : {}),
  listSessions: () => invoke('list_sessions'),
  deleteSession: (sessionId) => invoke('delete_session', { sessionId }),
  getChunkContext: (chunkId, before = 0, after = 0) =>
    invoke('get_chunk_context', { chunkId, before, after }),
  async askStream(req, onEvent) {
    const channel = new Channel<StreamEvent>()
    channel.onmessage = onEvent
    const taskId = await invoke<string>('ask_stream', {
      req: { ...req, contacts: req.contacts?.length ? req.contacts : undefined },
      onEvent: channel,
    })
    return () => desktop.cancelTask(taskId)
  },
  login: (cookie) => invoke('login', { cookie }),
  listConversations: () => invoke('list_conversations'),
  chooseFiles: () => invoke('choose_files'),
  startTask(req, onProgress) {
    const channel = new Channel<TaskProgressEvent>()
    channel.onmessage = onProgress
    return invoke('start_task', { req, onProgress: channel })
  },
  cancelTask: (taskId) => invoke('cancel_task', { taskId }),
  // Phase 8 & 自定义数据存放位置
  getDataLocation: () => invoke('get_data_location'),
  changeDataLocation: (targetDir, migrate) =>
    invoke('change_data_location', { targetDir, migrate }),
  resetDataLocation: (migrate) => invoke('reset_data_location', { migrate }),
  getAppLockStatus: () => invoke('get_app_lock_status'),
  setAppLockPassword: (opts) =>
    invoke('set_app_lock_password', {
      currentPassword: opts.currentPassword ?? null,
      newPassword: opts.newPassword,
      autoLockMinutes: opts.autoLockMinutes ?? null,
      windowsHelloEnabled: opts.windowsHelloEnabled ?? null,
    }),
  updateAppLockSettings: (autoLockMinutes, windowsHelloEnabled) =>
    invoke('update_app_lock_settings', { autoLockMinutes, windowsHelloEnabled }),
  disableAppLock: (currentPassword) => invoke('disable_app_lock', { currentPassword }),
  lockApp: () => invoke('lock_app'),
  unlockAppWithPassword: (password) => invoke('unlock_app_with_password', { password }),
  unlockAppWithWindowsHello: () => invoke('unlock_app_with_windows_hello'),
  forgotAppLockReset: (confirmed) => invoke('forgot_app_lock_reset', { confirmed }),
  getGovernanceSettings: () => invoke('get_governance_settings'),
  saveGovernanceSettings: (settings) => invoke('save_governance_settings', { settings }),
  applyWindowCloseAction: (action, remember) =>
    invoke('apply_window_close_action', { action, remember }),
  getStorageUsage: () => invoke('get_storage_usage'),
  clearReclaimableCache: () => invoke('clear_reclaimable_cache'),
  runDiagnostics: () => invoke('run_diagnostics'),
  downloadUpdateInstaller(asset, expectedSha256, onProgress) {
    const channel = new Channel<UpdateDownloadProgress>()
    channel.onmessage = onProgress
    return invoke('download_update_installer', {
      asset,
      expectedSha256: expectedSha256 ?? null,
      onProgress: channel,
    })
  },
  launchUpdateInstaller: (filePath) => invoke('launch_update_installer', { filePath }),
  listSyncSchedules: () => invoke('list_sync_schedules'),
  saveSyncSchedule: (input) => invoke('save_sync_schedule', { input }),
  toggleSyncSchedule: (id, enabled) => invoke('toggle_sync_schedule', { id, enabled }),
  deleteSyncSchedule: (id) => invoke('delete_sync_schedule', { id }),
  listSyncRuns: (limit = 20) => invoke('list_sync_runs', { limit }),
  retrySyncRunFailed(runId, onProgress) {
    const channel = new Channel<TaskProgressEvent>()
    channel.onmessage = onProgress
    return invoke('retry_sync_run_failed', { runId, onProgress: channel })
  },
  retrySyncConversation(convName, onProgress) {
    const channel = new Channel<TaskProgressEvent>()
    channel.onmessage = onProgress
    return invoke('retry_sync_conversation', { convName, onProgress: channel })
  },
}

export async function onFileDrop(receive: (paths: string[]) => void) {
  if (demo) return () => {}
  const { getCurrentWebview } = await import('@tauri-apps/api/webview')
  return getCurrentWebview().onDragDropEvent(({ payload }) => {
    if (payload.type === 'drop') receive(payload.paths)
  })
}

export async function onDailyMemoryOpen(receive: (payload: DailyNotificationPayload) => void) {
  if (demo) return () => {}
  const { listen } = await import('@tauri-apps/api/event')
  return listen<DailyNotificationPayload>('open-daily-memory', (event) => {
    if (event.payload) receive(event.payload)
  })
}

export async function onAppLocked(receive: (locked: boolean) => void) {
  if (demo) return () => {}
  const { listen } = await import('@tauri-apps/api/event')
  return listen<boolean>('app-locked', (event) => {
    receive(Boolean(event.payload))
  })
}

export async function onAppCloseRequested(receive: () => void) {
  if (demo) return () => {}
  const { listen } = await import('@tauri-apps/api/event')
  return listen('app-close-requested', () => receive())
}
export const bridge: AppBridge = demo ? (await import('./demo')).default : desktop

export interface ArchiveContact {
  id: string
  name: string
  messages: number
  lastTs: number
  platform: string
  excluded: boolean
  reason: string
  avatarSha?: string | null
  gender?: string
}
export interface ArchiveMessage {
  msgId: string
  convId: string
  contact: string
  platform: string
  ts: number
  mine: boolean
  sender: string
  text: string
  kind: string
  sha?: string
  mediaKind?: string
  label?: string
  title?: string
  author?: string
  previous?: string
  next?: string
}
export interface ArchiveQuery {
  convId?: string
  convIds?: string[]
  msgId?: string
  dateFilter?: string
  kindFilter?: string
  query?: string
  direction?: string
  cursorId?: string
  cursorTs?: number
  page?: number
  limit?: number
  sort?: string
  filterPlatform?: string
  genderFilter?: string
  since?: number
  until?: number
  year?: number
}
const rows = <T>(name: string, q: ArchiveQuery) =>
  demo ? Promise.resolve<T[]>([]) : invoke<T[]>(name, { q })
export const archive = {
  contacts: (q: ArchiveQuery) => rows<ArchiveContact>('list_archive_conversations', q),
  messages: (q: ArchiveQuery) => rows<ArchiveMessage>('list_archive_messages', q),
  search: (q: ArchiveQuery) => rows<ArchiveMessage>('search_archive_messages', q),
  locate: (q: ArchiveQuery) => rows<ArchiveMessage>('locate_message_context', q),
  wall: (q: ArchiveQuery) => rows<ArchiveMessage>('list_media_wall', q),
  days: (convId: string) =>
    rows<{ date: string; count: number }>('get_conversation_day_counts', { convId }),
  excluded: () => rows<ArchiveContact>('list_excluded_conversations', {}),
  exclude: (convId: string, excluded: boolean, reason?: string) =>
    demo
      ? Promise.reject('请在桌面端管理排除名单')
      : invoke<void>('set_conversation_excluded', { convId, excluded, reason }),
  setGender: (convId: string, gender: string) =>
    demo
      ? Promise.resolve()
      : invoke<void>('set_conversation_gender', { convId, gender }),
  exportArchive: (convId: string, format: 'html' | 'md', emojiMap?: Record<string, string>) =>
    demo
      ? Promise.reject('请在桌面端导出单人聊天档案')
      : invoke<string | null>('export_conversation_archive', { convId, format, emojiMap }),
  media: async (sha: string) => new Blob([await invoke<ArrayBuffer>('read_media', { sha })]),
  save: (sha: string) => invoke<boolean>('save_media', { sha }),
}

// 浏览器演示仅保留本次页面会话获准的目录句柄，桌面版由 Rust 调用系统选择器。
type PickerWindow = Window & {
  showDirectoryPicker?: (opts: { mode: 'readwrite' }) => Promise<FileSystemDirectoryHandle>
}
let browserFolder: FileSystemDirectoryHandle | undefined
async function writeBrowserFile(folder: FileSystemDirectoryHandle, name: string, blob: Blob) {
  const dot = name.lastIndexOf('.')
  for (let i = 0; i < 1000; i++) {
    const candidate = i ? name.slice(0, dot) + '-' + i + name.slice(dot) : name
    try {
      await folder.getFileHandle(candidate)
      continue
    } catch (e) {
      if (!(e instanceof DOMException) || e.name !== 'NotFoundError') throw e
    }
    const handle = await folder.getFileHandle(candidate, { create: true })
    const writer = await handle.createWritable()
    try {
      await writer.write(blob)
      await writer.close()
    } catch (e) {
      await writer.abort().catch(() => {})
      throw e
    }
    return folder.name + '/' + candidate
  }
  throw Error('同名文件过多，请换一个目录')
}

export const storyFiles = {
  canChoose: !demo || typeof (window as PickerWindow).showDirectoryPicker === 'function',
  directory: () =>
    demo ? Promise.resolve(browserFolder?.name ?? '浏览器下载目录') : invoke<string>('story_directory'),
  async choose(reset = false) {
    if (!demo) return invoke<string | null>('choose_story_directory', { reset })
    if (reset) {
      browserFolder = undefined
      return '浏览器下载目录'
    }
    try {
      browserFolder = await (window as PickerWindow).showDirectoryPicker!({ mode: 'readwrite' })
      return browserFolder.name
    } catch (e) {
      if (e instanceof DOMException && e.name === 'AbortError') return null
      throw e
    }
  },
  mask: (lines: string[]) =>
    demo ? Promise.resolve(lines) : invoke<string[]>('mask_story_lines', { lines }),
  async save(name: string, blob: Blob, chapter?: number, demoName?: string) {
    if (demo) {
      if (browserFolder) return writeBrowserFile(browserFolder, demoName ?? name, blob)
      const a = document.createElement('a')
      a.href = URL.createObjectURL(blob)
      a.download = demoName ?? name
      a.click()
      setTimeout(() => URL.revokeObjectURL(a.href), 30000)
      return a.download
    }
    const headers: Record<string, string> = { 'x-story-file': name }
    if (chapter !== undefined) headers['x-story-chapter'] = String(chapter)
    return invoke<string>('export_story', new Uint8Array(await blob.arrayBuffer()), { headers })
  },
}
