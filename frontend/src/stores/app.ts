import { computed, ref, watch } from 'vue'
import { defineStore } from 'pinia'
import {
  bridge,
  type AppLockStatus,
  type AvailableContact,
  type ContactGroup,
  type DailyNotificationPayload,
  type IndexPhase,
  type OverviewData,
  type PersonRecord,
  type ScopeMode,
  type StatsData,
  type StatsFilterOptions,
  type TaskProgressEvent,
  type TaskStartRequest,
} from '../api/bridge'
import { markChangelogSeen } from '../changelog'
import { acceptDisclaimer } from '../disclaimer'

export const fmt = (n: number) => n.toLocaleString('zh-CN')
export const failure = (err: unknown) => {
  const text = typeof err === 'string' ? err : err instanceof Error ? err.message : ''
  return /[\u4e00-\u9fa5]/.test(text) ? text : '桌面服务未响应，请确认对应功能已接入后重试。'
}

export function formatReplyDuration(secs?: number | null): string {
  if (secs == null) return '暂无数据'
  if (secs === 0) return '0 秒'
  if (secs < 60) return `${secs} 秒`
  if (secs < 3600) return `${Math.round(secs / 60)} 分钟`
  return `${(secs / 3600).toFixed(1)} 小时`
}

export function parseCounts(step: string): { done?: number; total?: number } {
  const m = step.match(/(\d+)\s*\/\s*(\d+)/)
  if (!m) return {}
  const done = Number(m[1])
  const total = Number(m[2])
  return total > 0 ? { done, total } : {}
}

export function inferPhase(
  event: TaskProgressEvent | undefined,
  kind?: TaskStartRequest['kind'],
): IndexPhase | undefined {
  if (!event || !kind || kind === 'profile') return undefined
  if (event.phase) return event.phase
  if (event.status === 'done') return 'ready'
  const text = `${event.step} ${event.hint ?? ''}`
  if (/向量|embed|语义|索引与向量/i.test(text)) return 'embedding'
  if (/fts|关键词|切块|建立索引|更新索引/i.test(text)) return 'fts_ready'
  if (/导入完成|整理新消息|整理消息/i.test(text)) return 'imported'
  if (/采集|同步|读取文件|导入|准备/i.test(text)) return 'importing'
  if (event.progress >= 70) return 'embedding'
  if (event.progress >= 45) return 'fts_ready'
  return 'importing'
}

export function formatRemaining(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return ''
  const s = Math.ceil(seconds)
  if (s < 60) return `约 ${s} 秒`
  const m = Math.floor(s / 60)
  const rem = s % 60
  return rem ? `约 ${m} 分 ${rem} 秒` : `约 ${m} 分钟`
}

export type Readiness = 'empty' | 'imported' | 'partial' | 'ready'

function normalizeIds(ids: string[]): string[] {
  return [...new Set(ids.map((s) => s.trim()).filter(Boolean))].sort()
}

export const useApp = defineStore('app', () => {
  const dark = ref(localStorage.theme === 'dark')
  watch(
    dark,
    (v) => {
      document.documentElement.dataset.theme = v ? 'dark' : 'light'
      localStorage.theme = v ? 'dark' : 'light'
    },
    { immediate: true },
  )
  const stealth = ref(localStorage.stealth === '1')
  watch(
    stealth,
    (v) => {
      document.documentElement.dataset.stealth = v ? '1' : '0'
      localStorage.stealth = v ? '1' : '0'
    },
    { immediate: true },
  )
  const stealthAliasMap = new Map<string, string>()
  function toggleStealth() {
    stealth.value = !stealth.value
    toast(
      stealth.value
        ? '已开启隐身脱敏展示：昵称、头像与聊天原话已隐藏（Ctrl+Shift+H 退出）'
        : '已退出隐身脱敏模式',
    )
  }
  function displayName(name: string, id?: string, isGroup = false): string {
    if (!stealth.value) return name
    const key = (id || name || '').trim()
    if (!key) return isGroup ? '群聊' : '好友'
    const existing = stealthAliasMap.get(key)
    if (existing) return existing
    const idx = String(stealthAliasMap.size + 1).padStart(2, '0')
    const alias = `${isGroup ? '群聊' : '好友'} ${idx}`
    stealthAliasMap.set(key, alias)
    return alias
  }
  const overview = ref<OverviewData>()
  const year = ref<number | null>(null)
  const scopeMode = ref<ScopeMode>('all')
  const selectedConvIds = ref<string[]>([])
  const customSince = ref<number | null>(null)
  const customUntil = ref<number | null>(null)
  const availableContacts = ref<AvailableContact[]>([])
  const contactGroups = ref<ContactGroup[]>([])
  const groupsLoaded = ref(false)
  const persons = ref<PersonRecord[]>([])
  const personsLoaded = ref(false)
  const activePersonId = ref<string | null>(null)
  const pendingReminderTarget = ref<DailyNotificationPayload | null>(null)
  const archiveTarget = ref<{
    convId?: string
    msgId?: string
    date?: string
    kind?: string
    query?: string
  }>()
  const stats = ref<StatsData>()
  const error = ref('')
  const loading = ref(false)
  const notice = ref('')
  const changelogOpen = ref(false)
  const disclaimerOpen = ref(false)
  const disclaimerRequired = ref(false)
  const lockStatus = ref<AppLockStatus>({
    configured: false,
    locked: false,
    autoLockMinutes: 0,
    windowsHelloEnabled: false,
    windowsHelloSupported: false,
  })
  async function refreshLockStatus() {
    try {
      const next = await bridge.getAppLockStatus()
      if (next && typeof next === 'object') lockStatus.value = next
    } catch {
      // 忽略首次读取异常
    }
    return lockStatus.value
  }
  async function lockNow() {
    if (!lockStatus.value.configured) {
      toast('尚未设置应用锁密码，请先在「模型设置 › 应用锁与安全」中启用')
      return
    }
    try {
      lockStatus.value = await bridge.lockApp()
    } catch (e) {
      toast(failure(e))
    }
  }
  function openChangelog() {
    changelogOpen.value = true
  }
  function dismissChangelog() {
    changelogOpen.value = false
    markChangelogSeen()
  }
  function openDisclaimer(required = false) {
    disclaimerRequired.value = required
    disclaimerOpen.value = true
  }
  function closeDisclaimer() {
    if (disclaimerRequired.value) return
    disclaimerOpen.value = false
  }
  function confirmDisclaimer() {
    acceptDisclaimer()
    disclaimerRequired.value = false
    disclaimerOpen.value = false
  }
  let timeout: number
  function toast(msg: string) {
    notice.value = msg
    clearTimeout(timeout)
    timeout = window.setTimeout(() => (notice.value = ''), 3800)
  }

  const activePerson = computed<PersonRecord | null>(() =>
    activePersonId.value
      ? (persons.value.find((p) => p.id === activePersonId.value) ?? null)
      : null,
  )

  const activeConvIds = computed<string[] | undefined>(() => {
    if (scopeMode.value === 'all') return undefined
    const norm = normalizeIds(selectedConvIds.value)
    if (scopeMode.value === 'single') {
      if (activePersonId.value && norm.length) return norm
      return norm.slice(0, 1)
    }
    return norm
  })

  const hasCustomDateRange = computed(
    () => year.value === null && (customSince.value != null || customUntil.value != null),
  )

  const scopeKey = computed(() => {
    const ids = activeConvIds.value === undefined ? 'all' : activeConvIds.value.join(',')
    return `${scopeMode.value}|${activePersonId.value ?? ''}|${ids}|${year.value ?? 'all'}|${customSince.value ?? ''}|${customUntil.value ?? ''}`
  })

  const profileScopeKey = computed(() => {
    const ids = activeConvIds.value === undefined ? 'all' : activeConvIds.value.join(',')
    return `${scopeMode.value}|${activePersonId.value ?? ''}|${ids}|${year.value ?? 'all'}`
  })

  const statsFilterOpts = computed<StatsFilterOptions | undefined>(() => {
    const convIds = activeConvIds.value
    const since = year.value === null ? customSince.value : null
    const until = year.value === null ? customUntil.value : null
    if (convIds === undefined && since == null && until == null) return undefined
    return {
      ...(convIds !== undefined ? { convIds } : {}),
      ...(since != null ? { since } : {}),
      ...(until != null ? { until } : {}),
    }
  })

  const scopeLabel = computed(() => {
    const timePart = year.value
      ? `${year.value} 年`
      : hasCustomDateRange.value
        ? '自定义区间'
        : '全部年份'
    if (scopeMode.value === 'all') return `全员 · ${timePart}`
    if (scopeMode.value === 'single' && activePerson.value) {
      return `我和 ${activePerson.value.name}（${activePerson.value.convIds.length} 平台会话） · ${timePart}`
    }
    const ids = activeConvIds.value ?? []
    if (!ids.length) return `未选择对象 · ${timePart}`
    const byId = new Map(availableContacts.value.map((c) => [c.id, c.name]))
    const matchedGroup = contactGroups.value.find(
      (g) =>
        g.convIds.length === ids.length &&
        normalizeIds(g.convIds).every((gid, idx) => gid === ids[idx]),
    )
    if (matchedGroup) return `${matchedGroup.name}（${ids.length} 人） · ${timePart}`
    const names = ids.map((id) => byId.get(id) ?? id)
    if (ids.length === 1) return `我和 ${names[0]} · ${timePart}`
    const head = names.slice(0, 2).join('、')
    return `${head}${names.length > 2 ? ` 等 ${names.length} 人` : ''} · ${timePart}`
  })

  const cache = new Map<string, StatsData>()
  let serial = 0
  async function load(y: number | null) {
    const token = ++serial
    year.value = y
    if (y !== null) {
      customSince.value = null
      customUntil.value = null
    }
    const key = scopeKey.value
    const opts = statsFilterOpts.value
    loading.value = true
    error.value = ''
    stats.value = undefined
    try {
      const result = cache.get(key) ?? (await bridge.getStats(y, opts))
      if (serial !== token) return
      cache.set(key, result)
      stats.value = result
      if (result.availableContacts?.length) {
        availableContacts.value = result.availableContacts
      } else if (scopeMode.value === 'all' && result.contacts.length && !availableContacts.value.length) {
        availableContacts.value = result.contacts.map((c) => ({
          id: c.id,
          name: c.name,
          messages: c.messages,
          isGroup: !!c.isGroup,
        }))
      }
    } catch (e) {
      if (serial === token) error.value = failure(e)
    } finally {
      if (serial === token) loading.value = false
    }
  }

  async function setScope(mode: ScopeMode, ids?: string[], personId?: string | null) {
    scopeMode.value = mode
    activePersonId.value = mode === 'single' ? (personId ?? null) : null
    if (mode === 'all') {
      selectedConvIds.value = []
    } else if (ids !== undefined) {
      const norm = normalizeIds(ids)
      selectedConvIds.value =
        mode === 'single' && !activePersonId.value ? norm.slice(0, 1) : norm
    } else if (mode === 'single') {
      if (selectedConvIds.value.length > 1) {
        selectedConvIds.value = selectedConvIds.value.slice(0, 1)
      } else if (!selectedConvIds.value.length && availableContacts.value.length) {
        selectedConvIds.value = [availableContacts.value[0]!.id]
      }
    }
    await load(year.value)
  }

  async function selectPerson(personId: string) {
    const found = persons.value.find((p) => p.id === personId)
    if (!found) return
    await setScope('single', found.convIds, found.id)
  }

  async function loadPersons(force = false) {
    if (personsLoaded.value && !force) return
    try {
      persons.value = await bridge.listPersons()
      personsLoaded.value = true
    } catch {
      // 人物映射加载失败不阻断统计主视图
    }
  }

  async function savePerson(name: string, convIds: string[], opts?: { id?: string; note?: string }) {
    const saved = await bridge.savePerson(name, convIds, opts)
    persons.value = [saved, ...persons.value.filter((p) => p.id !== saved.id)]
    personsLoaded.value = true
    return saved
  }

  async function deletePerson(id: string) {
    await bridge.deletePerson(id)
    persons.value = persons.value.filter((p) => p.id !== id)
    if (activePersonId.value === id) {
      activePersonId.value = null
      selectedConvIds.value = selectedConvIds.value.slice(0, 1)
      await load(year.value)
    }
  }

  async function setCustomRange(since: number | null, until: number | null) {
    year.value = null
    customSince.value = since
    customUntil.value = until
    await load(null)
  }

  async function loadContactGroups(force = false) {
    if (groupsLoaded.value && !force) return
    try {
      contactGroups.value = await bridge.listContactGroups()
      groupsLoaded.value = true
    } catch {
      // 圈子列表失败不阻断统计主视图
    }
  }

  async function saveContactGroup(name: string, convIds: string[], id?: string) {
    const saved = await bridge.saveContactGroup(name, convIds, id)
    contactGroups.value = [saved, ...contactGroups.value.filter((g) => g.id !== saved.id)]
    groupsLoaded.value = true
    return saved
  }

  async function deleteContactGroup(id: string) {
    await bridge.deleteContactGroup(id)
    contactGroups.value = contactGroups.value.filter((g) => g.id !== id)
  }

  async function refresh() {
    const token = ++serial
    loading.value = true
    error.value = ''
    try {
      const info = await bridge.getOverview()
      if (serial !== token) return
      const first = !overview.value
      overview.value = info
      cache.clear()
      if (info.messages) {
        const missingYear = year.value !== null && !info.years.includes(year.value)
        const nextYear = first || missingYear ? (info.years[0] ?? null) : year.value
        await load(nextYear)
      } else {
        stats.value = undefined
        loading.value = false
      }
    } catch (e) {
      if (serial === token) {
        error.value = failure(e)
        loading.value = false
      }
    }
  }

  const task = ref<TaskProgressEvent>()
  const taskKind = ref<TaskStartRequest['kind']>()
  const lastTaskReq = ref<TaskStartRequest>()
  const taskMinimized = ref(false)
  const busy = computed(() => task.value?.status === 'running')
  const cancelling = ref(false)
  const profileVersion = ref(0)
  // 按范围键隔离保存内存草稿，避免切换对象或年份时串稿，同时兼容原有 profileDraft 接口。
  const profileDraftMap = ref<Record<string, string | undefined>>({})
  const profileManualDraftMap = ref<Record<string, string | undefined>>({})
  const profileDraft = computed<string | undefined>({
    get: () => profileDraftMap.value[profileScopeKey.value],
    set: (v) => {
      if (v === undefined) delete profileDraftMap.value[profileScopeKey.value]
      else profileDraftMap.value[profileScopeKey.value] = v
    },
  })
  const profileManualDraft = computed<string | undefined>({
    get: () => profileManualDraftMap.value[profileScopeKey.value],
    set: (v) => {
      if (v === undefined) delete profileManualDraftMap.value[profileScopeKey.value]
      else profileManualDraftMap.value[profileScopeKey.value] = v
    },
  })
  const savingProfile = ref(false)

  // 运行时基于真实进度采样估算速度与剩余时间（后端未提供 speed/remaining 时自动兜底）
  let progressSample: { done: number; at: number } | undefined
  const derivedSpeed = ref('')
  const derivedRemaining = ref('')

  const taskPhase = computed<IndexPhase | undefined>(() => inferPhase(task.value, taskKind.value))
  const taskCounts = computed(() => {
    const t = task.value
    if (!t) return {}
    if (t.done != null && t.total != null && t.total > 0) return { done: t.done, total: t.total }
    return parseCounts(t.step)
  })
  const taskSpeed = computed(() => task.value?.speed || derivedSpeed.value)
  const taskRemaining = computed(() => task.value?.remaining || derivedRemaining.value)
  const isIndexingTask = computed(
    () => taskKind.value === 'sync' || taskKind.value === 'import' || taskKind.value === 'build',
  )
  const readiness = computed<Readiness>(() => {
    const info = overview.value
    if (busy.value && isIndexingTask.value) {
      const phase = taskPhase.value
      if (phase === 'fts_ready' || phase === 'embedding') return 'partial'
      if (phase === 'imported') return 'imported'
    }
    if (!info || !info.messages) return 'empty'
    if (info.vectors > 0) {
      if (
        task.value &&
        (task.value.status === 'cancelled' || task.value.status === 'error') &&
        isIndexingTask.value
      )
        return 'partial'
      return 'ready'
    }
    return 'imported'
  })

  function updateDerivedMetrics(event: TaskProgressEvent) {
    if (event.status !== 'running') {
      derivedSpeed.value = ''
      derivedRemaining.value = ''
      progressSample = undefined
      return
    }
    const counts =
      event.done != null && event.total != null && event.total > 0
        ? { done: event.done, total: event.total }
        : parseCounts(event.step)
    if (counts.done == null || counts.total == null) return
    const now = Date.now()
    if (!progressSample || counts.done < progressSample.done) {
      progressSample = { done: counts.done, at: now }
      return
    }
    const elapsedSec = (now - progressSample.at) / 1000
    const delta = counts.done - progressSample.done
    if (elapsedSec >= 0.4 && delta > 0) {
      const rate = delta / elapsedSec
      derivedSpeed.value = `${rate.toFixed(1)} 个片段/秒`
      const left = counts.total - counts.done
      derivedRemaining.value = left > 0 ? formatRemaining(left / rate) : ''
    }
  }

  async function start(req: TaskStartRequest) {
    if (busy.value) return
    cancelling.value = false
    taskMinimized.value = false
    taskKind.value = req.kind
    lastTaskReq.value = req
    progressSample = undefined
    derivedSpeed.value = ''
    derivedRemaining.value = ''
    let refreshedOnImport = false
    task.value = { taskId: '', progress: 0, status: 'running', step: '准备中' }
    // 部分桌面命令会在返回任务 ID 前推送首个事件。
    const early: TaskProgressEvent[] = []
    let id = ''
    function update(event: TaskProgressEvent) {
      if (!id) {
        early.push(event)
        return
      }
      if (!busy.value || task.value?.taskId !== id || event.taskId !== id) return
      const normalized: TaskProgressEvent = {
        ...event,
        progress: Math.round(Math.min(100, Math.max(0, event.progress))),
      }
      task.value = normalized
      updateDerivedMetrics(normalized)

      // 分阶段可用：导入完成 / FTS5 就绪时静默刷新一次统计，让用户在后台向量化期间就能浏览记忆空间
      const phase = inferPhase(normalized, req.kind)
      if (
        !refreshedOnImport &&
        normalized.status === 'running' &&
        (phase === 'imported' || phase === 'fts_ready' || phase === 'embedding')
      ) {
        refreshedOnImport = true
        void refresh()
      }

      if (normalized.status !== 'running') cancelling.value = false
      if (normalized.status === 'done') {
        if (req.kind === 'profile') {
          const targetIds = req.convIds == null ? 'all' : normalizeIds(req.convIds).join(',')
          const targetMode: ScopeMode =
            req.convIds == null ? 'all' : req.convIds.length === 1 ? 'single' : 'multi'
          const targetKey = `${targetMode}|${targetIds}|${req.year ?? 'all'}`
          delete profileDraftMap.value[targetKey]
          profileVersion.value++
        } else void refresh()
      }
    }
    try {
      id = await bridge.startTask(req, update)
      task.value.taskId = id
      early.forEach(update)
    } catch (e) {
      task.value = undefined
      toast(failure(e))
    }
  }
  async function startTrackedSyncCall(
    invokeStart: (onProgress: (ev: TaskProgressEvent) => void) => Promise<string>,
    fallbackReq: TaskStartRequest,
  ) {
    if (busy.value) return
    cancelling.value = false
    taskMinimized.value = false
    taskKind.value = 'sync'
    lastTaskReq.value = fallbackReq
    progressSample = undefined
    derivedSpeed.value = ''
    derivedRemaining.value = ''
    task.value = { taskId: '', progress: 0, status: 'running', step: '正在启动失败会话重试…' }
    const early: TaskProgressEvent[] = []
    let id = ''
    function update(event: TaskProgressEvent) {
      if (!id) {
        early.push(event)
        return
      }
      if (!busy.value || task.value?.taskId !== id || event.taskId !== id) return
      const normalized: TaskProgressEvent = {
        ...event,
        progress: Math.round(Math.min(100, Math.max(0, event.progress))),
      }
      task.value = normalized
      updateDerivedMetrics(normalized)
      if (normalized.status !== 'running') cancelling.value = false
      if (normalized.status === 'done') void refresh()
    }
    try {
      id = await invokeStart(update)
      task.value.taskId = id
      early.forEach(update)
    } catch (e) {
      task.value = undefined
      toast(failure(e))
    }
  }
  async function retryFailedSync(runId: string) {
    await startTrackedSyncCall(
      (onProgress) => bridge.retrySyncRunFailed(runId, onProgress),
      { kind: 'build' },
    )
  }
  async function retrySingleSync(convName: string) {
    await startTrackedSyncCall(
      (onProgress) => bridge.retrySyncConversation(convName, onProgress),
      { kind: 'sync', ids: [convName], incremental: true },
    )
  }
  async function retryTask() {
    if (busy.value) return
    const prev = lastTaskReq.value
    if (!prev) return
    // 若导入/同步已经进入索引阶段后中断，优先断点续跑建库（已写入的向量与消息自动复用）
    const phase = taskPhase.value
    if (
      (prev.kind === 'import' || prev.kind === 'sync') &&
      (phase === 'imported' || phase === 'fts_ready' || phase === 'embedding')
    ) {
      await start({ kind: 'build' })
      return
    }
    await start(prev)
  }
  function dismissTask() {
    if (busy.value) return
    task.value = undefined
    taskMinimized.value = false
  }
  async function cancel() {
    if (!busy.value || !task.value?.taskId || cancelling.value) return
    const id = task.value.taskId
    cancelling.value = true
    try {
      await bridge.cancelTask(id)
    } catch (e) {
      if (!busy.value || task.value?.taskId !== id) return
      toast(failure(e))
      cancelling.value = false
    }
  }
  return {
    dark,
    stealth,
    toggleStealth,
    displayName,
    overview,
    archiveTarget,
    stats,
    year,
    scopeMode,
    selectedConvIds,
    customSince,
    customUntil,
    activeConvIds,
    hasCustomDateRange,
    scopeKey,
    profileScopeKey,
    statsFilterOpts,
    scopeLabel,
    availableContacts,
    contactGroups,
    persons,
    activePersonId,
    activePerson,
    pendingReminderTarget,
    loadContactGroups,
    saveContactGroup,
    deleteContactGroup,
    loadPersons,
    savePerson,
    deletePerson,
    selectPerson,
    setScope,
    setCustomRange,
    error,
    loading,
    load,
    refresh,
    toast,
    notice,
    changelogOpen,
    openChangelog,
    dismissChangelog,
    disclaimerOpen,
    disclaimerRequired,
    openDisclaimer,
    closeDisclaimer,
    confirmDisclaimer,
    lockStatus,
    refreshLockStatus,
    lockNow,
    retryFailedSync,
    retrySingleSync,
    task,
    taskKind,
    lastTaskReq,
    taskMinimized,
    taskPhase,
    taskCounts,
    taskSpeed,
    taskRemaining,
    isIndexingTask,
    readiness,
    busy,
    cancelling,
    start,
    retryTask,
    dismissTask,
    cancel,
    profileVersion,
    profileDraft,
    profileManualDraft,
    savingProfile,
  }
})
