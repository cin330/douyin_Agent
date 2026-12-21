import { ref, computed } from 'vue'
import { defineStore } from 'pinia'
import { bridge, uid, type Session, type AskRequest, type Message } from '../api/bridge'
import { failure, useApp } from './app'

export const useChat = defineStore('chat', () => {
  const sessions = ref<Session[]>([])
  const current = ref('')
  const active = computed(() => sessions.value.find((s) => s.id === current.value))
  const streaming = ref(false)
  const streamingSessionId = ref('')
  const error = ref('')
  const historyLoaded = ref(false)
  const loadingHistory = ref(false)
  let epoch = 0
  let stop: (() => void | Promise<void>) | undefined
  let flush: (() => void) | undefined

  function flushNow() {
    flush?.()
  }

  async function init() {
    if (historyLoaded.value || loadingHistory.value) return
    loadingHistory.value = true
    error.value = ''
    try {
      const list = await bridge.listSessions()
      const localIds = new Set(sessions.value.map((s) => s.id))
      sessions.value.push(...list.filter((s) => !localIds.has(s.id)))
      historyLoaded.value = true
    } catch (e) {
      error.value = failure(e)
    } finally {
      loadingHistory.value = false
    }
  }
  async function requestStop(abort: () => void | Promise<void>) {
    try {
      await abort()
    } catch {
      useApp().toast('已停止显示回答，但未能确认后台已停止生成。请检查桌面服务。')
    }
  }
  function cancel() {
    flush?.()
    const target =
      (streamingSessionId.value
        ? sessions.value.find((s) => s.id === streamingSessionId.value)
        : undefined) ?? active.value
    const last = target?.messages.at(-1)
    if (streaming.value && last?.role === 'assistant') last.note = '已停止生成'
    epoch++
    if (stop) void requestStop(stop)
    stop = flush = undefined
    streaming.value = false
    streamingSessionId.value = ''
  }
  async function remove(id: string) {
    if (id === streamingSessionId.value) cancel()
    try {
      await bridge.deleteSession(id)
      sessions.value = sessions.value.filter((s) => s.id !== id)
    } catch (e) {
      useApp().toast(failure(e))
    }
  }
  async function send(input: Omit<AskRequest, 'sessionId'>) {
    if (streaming.value || loadingHistory.value || !input.question.trim()) return
    const version = ++epoch
    const session = active.value ?? { id: uid(), title: input.question.slice(0, 24), messages: [] }
    sessions.value = [session, ...sessions.value.filter((s) => s.id !== session.id)]
    current.value = session.id
    const messages = active.value!.messages
    messages.push({ role: 'user', text: input.question }, { role: 'assistant', text: '' })
    const reply: Message = messages[messages.length - 1]!
    streaming.value = true
    streamingSessionId.value = session.id
    let pending = '',
      frame = 0,
      bgTimer = 0
    flush = () => {
      if (frame) cancelAnimationFrame(frame)
      if (bgTimer) window.clearTimeout(bgTimer)
      frame = 0
      bgTimer = 0
      if (pending) {
        reply.text += pending
        pending = ''
      }
    }
    function scheduleFlush() {
      if (typeof document !== 'undefined' && document.hidden) {
        if (!bgTimer) bgTimer = window.setTimeout(() => flush?.(), 50)
      } else {
        frame ||= requestAnimationFrame(() => flush?.())
      }
    }
    function finish(reason?: string) {
      flush?.()
      if (reason) reply.note = reason
      stop = flush = undefined
      streaming.value = false
      streamingSessionId.value = ''
    }
    try {
      const abort = await bridge.askStream({ ...input, sessionId: session.id }, (event) => {
        if (version !== epoch || !streaming.value) return
        switch (event.type) {
          case 'meta':
            Object.assign(reply, { sources: event.sources, skills: event.skills, note: event.note })
            break
          case 'delta':
            pending += event.text
            scheduleFlush()
            break
          case 'memorySuggestion':
            reply.memorySuggestion = {
              suggestionId: event.suggestionId,
              convId: event.convId,
              content: event.content,
              reason: event.reason,
              sourceSessionId: event.sourceSessionId,
              state: 'pending',
            }
            break
          case 'done':
            reply.messageId = event.messageId
            finish()
            break
          case 'error':
            finish(event.message)
            break
        }
      })
      if (version !== epoch) void requestStop(abort)
      else if (streaming.value) stop = abort
    } catch (e) {
      if (version === epoch) finish(failure(e))
    }
  }
  return {
    sessions,
    active,
    current,
    streaming,
    streamingSessionId,
    error,
    loadingHistory,
    historyLoaded,
    init,
    flushNow,
    cancel,
    send,
    remove,
  }
})
