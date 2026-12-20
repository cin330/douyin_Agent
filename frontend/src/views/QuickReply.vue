<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import type { UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow'
import type { Contact } from '../api/types'

const contacts = ref<Contact[]>([]),
  contact = ref(''),
  message = ref(''),
  replies = ref<string[]>([])
const selected = ref(0),
  status = ref(''),
  saving = ref(false)
let id = '',
  revision = 0,
  stop: UnlistenFn | undefined

async function open() {
  const turn = ++revision
  saving.value = false
  contacts.value = []
  replies.value = []
  contact.value = message.value = status.value = id = ''
  try {
    const snapshot = await invoke<[string, string] | null>('quick_snapshot')
    if (!snapshot || turn !== revision) return
    ;[id, message.value] = snapshot
    if (!message.value) {
      status.value = '剪贴板没有文字，请复制消息后再次按快捷键。'
      return
    }
    status.value = '正在匹配联系人…'
    const list = await invoke<Contact[]>('quick_contacts', { id })
    if (turn !== revision) return
    contacts.value = list
    if (!list.length) {
      status.value = '暂无联系人，请先导入私信。'
      return
    }
    contact.value = list[0]!.id
    await generate()
  } catch (e) {
    if (turn === revision) status.value = String(e)
  }
}
const pending = '正在生成回复…'
async function generate() {
  const turn = ++revision
  selected.value = 0
  replies.value = []
  status.value = pending
  try {
    const answer = await invoke<string>('quick_generate', { id, contact: contact.value })
    if (turn !== revision) return
    const items = answer
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter(Boolean)
    const numbered = items.filter((line) => /^\*{0,2}[123][.、．)）:：]/.test(line))
    const clean = (numbered.length === 3 ? numbered : items).map((line) =>
      line
        .replace(/^\*{0,2}[123][.、．)）:：]\s*(?:\*\*)?\s*(?:[（(][^）)]{1,12}[）)]\s*)?(?:\*\*)?/, '')
        .trim(),
    )
    if (clean.length !== 3 || clean.some((s) => !s)) throw Error('没有得到三条完整回复，请重试。')
    replies.value = clean
    status.value = ''
  } catch (e) {
    if (turn === revision) status.value = String(e)
  }
}
async function finish(text?: string) {
  if (saving.value || !id) return
  const turn = ++revision
  saving.value = true
  try {
    await invoke('quick_finish', { id, text })
    if (turn === revision) {
      replies.value = []
      contacts.value = []
      id = contact.value = message.value = status.value = ''
    }
  } catch (e) {
    if (turn === revision) status.value = String(e)
  } finally {
    if (turn === revision) saving.value = false
  }
}
function keydown(e: KeyboardEvent) {
  if (e.repeat || e.isComposing || e.altKey || e.ctrlKey || e.metaKey) return
  if (e.key === 'Escape') {
    void finish()
    return
  }
  if (!replies.value.length) return
  if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
    if (e.target instanceof HTMLSelectElement) return
    selected.value = (selected.value + (e.key === 'ArrowUp' ? 2 : 1)) % 3
  } else if (/^[123]$/.test(e.key) || e.key === 'Enter') {
    e.preventDefault()
    void finish(replies.value[e.key === 'Enter' ? selected.value : Number(e.key) - 1])
  }
}
onMounted(async () => {
  window.addEventListener('keydown', keydown)
  stop = await getCurrentWebviewWindow().listen('quick-open', open)
  await open()
})
onUnmounted(() => {
  stop?.()
  window.removeEventListener('keydown', keydown)
})
</script>
<template>
  <section class="quick stack">
    <header class="between" data-tauri-drag-region>
      <h2 data-tauri-drag-region>随手帮回</h2>
      <button class="quiet" @click="finish()">取消 · Esc</button>
    </header>
    <p v-if="message">{{ message }}</p>
    <div v-if="contacts.length" class="row">
      <select aria-label="回复对象" v-model="contact" :disabled="saving" @change="generate">
        <option v-for="(c, i) in contacts" :key="c.id" :value="c.id">
          {{ i === 0 ? '推荐 · ' : '' }}{{ c.name }}
        </option>
      </select>
      <button :disabled="saving || status === pending" @click="generate">重新生成</button>
    </div>
    <div role="status" v-if="status">{{ status }}</div>
    <button
      v-for="(reply, i) in replies"
      :key="i"
      class="choice"
      :class="{ chosen: i === selected }"
      @focus="selected = i"
      @mouseenter="selected = i"
      @click="finish(reply)"
    >
      <b>{{ i + 1 }}</b>{{ reply }}
    </button>
    <small>↑ ↓ 选择 · 回车或数字键复制 · 请自行粘贴发送</small>
  </section>
</template>
<style scoped>
.quick {
  padding: 18px 22px;
  height: 100vh;
  overflow: auto;
  border: 1px solid var(--line);
  gap: 10px;
}
.quick p {
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  max-height: 66px;
  overflow: auto;
  color: var(--muted);
  flex: none;
}
.quick select {
  flex: 1;
  min-width: 0;
}
.choice {
  justify-content: flex-start;
  text-align: left;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  padding: 10px;
  flex: none;
  height: auto;
}
.choice b {
  color: var(--accent);
  margin-right: 10px;
}
.chosen {
  background: var(--hover);
  border-color: var(--accent);
}
.quick small {
  margin-top: auto;
}
</style>
