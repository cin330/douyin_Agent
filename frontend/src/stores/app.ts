import { computed, ref, watch } from 'vue'
import { defineStore } from 'pinia'
import {
  bridge,
  type IndexPhase,
  type OverviewData,
  type StatsData,
  type TaskProgressEvent,
  type TaskStartRequest,
} from '../api/bridge'

export const fmt = (n: number) => n.toLocaleString('zh-CN')
export const failure = (err: unknown) => {
  const text = typeof err === 'string' ? err : err instanceof Error ? err.message : ''
  return /[\u4e00-\u9fa5]/.test(text) ? text : '桌面服务未响应，请确认对应功能已接入后重试。'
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
  const overview = ref<OverviewData>()
  const year = ref<number | null>(null)
  const stats = ref<StatsData>()
  const error = ref('')
  const loading = ref(false)
  const notice = ref('')
  let timeout: number
  function toast(msg: string) {
    notice.value = msg
    clearTimeout(timeout)
    timeout = window.setTimeout(() => (notice.value = ''), 3800)
  }
  const cache = new Map<number | null, StatsData>()
  let serial = 0
  async function load(y: number | null) {
    const token = ++serial
    year.value = y
    loading.value = true
    error.value = ''
    stats.value = undefined
    try {
      const result = cache.get(y) ?? (await bridge.getStats(y))
      if (serial !== token) return
      cache.set(y, result)
      stats.value = result
    } catch (e) {
      if (serial === token) error.value = failure(e)
    } finally {
      if (serial === token) loading.value = false
    }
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
        await load(first || missingYear ? (info.years[0] ?? null) : year.value)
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
  // 草稿仅保留在本次运行的内存里，切换标签和年份时不丢失编辑。
  const profileDraft = ref<string>()
  const savingProfile = ref(false)

  // 运行时基于真实进度采样估算速度与剩余时间（后端未提供 speed/remaining 时自动兜底）
  let progressSample: { done: number; at: number } | undefined
  let derivedSpeed = ref('')
  let derivedRemaining = ref('')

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
      if (task.value && (task.value.status === 'cancelled' || task.value.status === 'error') && isIndexingTask.value)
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
          profileDraft.value = undefined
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
    overview,
    stats,
    year,
    error,
    loading,
    load,
    refresh,
    toast,
    notice,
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
    savingProfile,
  }
})
