<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { QrCode, CloudDownload, Database, FileUp, RefreshCw, X } from '@lucide/vue'
import { bridge, demo, onFileDrop, type Contact } from '../api/bridge'
import { useApp, fmt, failure } from '../stores/app'
const app = useApp()
const loading = ref(false),
  logged = ref(false),
  drag = ref(false),
  cookieMode = ref(false)
const cookie = ref(''),
  chosen = ref<string[]>([]),
  contacts = ref<Contact[]>([]),
  files = ref<string[]>([]),
  incremental = ref(true),
  picker = ref<HTMLInputElement>()
const query = ref('')
const connectionError = ref('')
const matches = computed(() =>
  contacts.value.filter((c) => c.name.toLowerCase().includes(query.value.toLowerCase())),
)
const allMatched = computed(() => {
  const selected = new Set(chosen.value)
  return matches.value.length > 0 && matches.value.every((c) => selected.has(c.id))
})
function toggleMatches() {
  const ids = new Set(matches.value.map((c) => c.id))
  chosen.value = allMatched.value
    ? chosen.value.filter((id) => !ids.has(id))
    : [...new Set([...chosen.value, ...ids])]
}
function resetLogin() {
  logged.value = false
  chosen.value = []
  contacts.value = []
  query.value = connectionError.value = ''
}
let unlisten: (() => void) | undefined
let closed = false
onMounted(async () => {
  try {
    unlisten = await onFileDrop(add)
    if (closed) unlisten()
  } catch (e) {
    app.toast(failure(e))
  }
})
onUnmounted(() => {
  closed = true
  unlisten?.()
})
async function connect(login: boolean) {
  if (loading.value) return
  connectionError.value = ''
  loading.value = true
  try {
    if (login) {
      const request = bridge.login(cookieMode.value ? cookie.value : undefined)
      cookie.value = ''
      await request
      if (closed) return
    }
    contacts.value = await bridge.listConversations()
    const valid = new Set(contacts.value.map((c) => c.id))
    chosen.value = chosen.value.filter((id) => valid.has(id))
    logged.value = login || !!contacts.value.length
    if (!logged.value) connectionError.value = '未找到会话，请先扫码或使用 Cookie 登录。'
  } catch (e) {
    connectionError.value = failure(e)
  } finally {
    loading.value = false
    cookie.value = ''
  }
}
function add(paths: string[]) {
  const valid = paths.filter((f) => /\.jsonl?$/i.test(f))
  if (valid.length !== paths.length) app.toast('仅支持 ChatLab 的 JSONL 或 JSON 文件，其他文件已忽略。')
  files.value = [...new Set([...files.value, ...valid])]
}
function dropped(list?: FileList | null) {
  drag.value = false
  if (demo && list) add(Array.from(list, (f) => f.name))
}
async function pick() {
  try {
    add(await bridge.chooseFiles())
  } catch (e) {
    app.toast(failure(e))
  }
}
function toggleLogin() {
  cookieMode.value = !cookieMode.value
  cookie.value = ''
}
async function importFiles() {
  if (!files.value.length || app.busy) return
  const paths = [...files.value]
  await app.start({ kind: 'import', paths })
  if (app.task) files.value = []
}
function selectFiles(event: Event) {
  const input = event.target as HTMLInputElement
  dropped(input.files)
  input.value = ''
}
</script>
<template>
  <header class="between"><h1>同步与导入</h1></header>
  <div class="stack">
    <p v-if="demo" class="hint">演示模式只模拟登录和建库，不读取文件内容。请勿粘贴真实 Cookie。</p>
    <div class="two">
      <section class="panel stack">
        <h2 class="row"><CloudDownload />同步抖音私信</h2>
        <template v-if="!logged">
          <p>
            {{
              cookieMode
                ? '仅在可信设备上使用 Cookie，登录后输入框会清空。'
                : '登录后选择需要同步的会话。扫码窗口由桌面端打开。'
            }}
          </p>
          <input
            v-if="cookieMode"
            type="password"
            autocomplete="off"
            v-model.trim="cookie"
            placeholder="粘贴 Cookie"
          />
          <div class="row wrap">
            <button
              class="primary"
              :disabled="loading || (cookieMode && !cookie)"
              @click="connect(true)"
            >
              <QrCode />{{ loading ? '等待登录…' : cookieMode ? '导入 Cookie' : '扫码登录' }}
            </button>
            <button class="quiet" @click="toggleLogin" :disabled="loading">
              {{ cookieMode ? '改用扫码登录' : '使用 Cookie 登录' }}
            </button>
          </div>
        </template>
        <template v-else>
          <input
            type="search"
            v-model.trim="query"
            placeholder="搜索会话名称"
            aria-label="搜索会话名称"
          />
          <div class="between">
            <b>已选 {{ chosen.length }} 个会话</b
            ><button class="quiet" :disabled="!matches.length || loading" @click="toggleMatches">
              {{ allMatched ? '取消全选' : '全选' }}{{ query ? '搜索结果' : '' }}
            </button>
          </div>
          <div class="checklist">
            <label class="row" v-for="c in matches" :key="c.id"
              ><input type="checkbox" v-model="chosen" :value="c.id" />{{ c.name }}</label
            >
            <p v-if="!contacts.length">暂无会话，请刷新列表。</p>
            <p v-else-if="!matches.length">没有匹配的会话，请更换关键词。</p>
          </div>
          <label class="row"
            ><input type="checkbox" v-model="incremental" />增量同步，只拉取新消息</label
          >
          <button
            class="primary"
            :disabled="!chosen.length || app.busy || loading"
            @click="app.start({ kind: 'sync', ids: [...chosen], incremental })"
          >
            采集并建库
          </button>
        </template>
        <p v-if="connectionError" role="alert" class="error">{{ connectionError }}</p>
        <div class="row wrap">
          <button class="quiet" :disabled="loading || app.busy" @click="connect(false)">
            <RefreshCw />刷新会话列表
          </button>
          <button v-if="logged" class="quiet" :disabled="loading || app.busy" @click="resetLogin">
            重新登录
          </button>
        </div>
      </section>
      <section class="panel stack">
        <h2 class="row"><FileUp />导入本地文件</h2>
        <p>支持 ChatLab 格式的 .jsonl 和 .json 文件。</p>
        <input ref="picker" type="file" hidden multiple accept=".json,.jsonl" @change="selectFiles" />
        <button
          class="drop"
          :class="{ drag }"
          @click="demo ? picker?.click() : pick()"
          @dragover.prevent="drag = true"
          @dragleave="drag = false"
          @drop.prevent="dropped($event.dataTransfer?.files)"
        >
          <FileUp />点击选择或拖放文件到这里
        </button>
        <div v-for="(f, i) in files" :key="f" class="between wrap">
          {{ f.split(/[\\/]/).pop()
          }}<button class="icon" title="移除文件" @click="files.splice(i, 1)"><X /></button>
        </div>
        <button :disabled="!files.length || app.busy" @click="importFiles">导入并建库</button>
      </section>
    </div>
    <section class="panel stack">
      <h2 class="row"><Database />知识库维护</h2>
      <div class="between wrap">
        <div v-if="app.overview">
          {{ fmt(app.overview.messages) }} 条消息 · {{ fmt(app.overview.vectors) }} 个索引片段<small
            >上次建库　{{
              app.overview.builtAt
                ? new Date(app.overview.builtAt * 1000).toLocaleString('zh-CN')
                : '尚未建库'
            }}</small
          >
        </div>
        <button :disabled="app.busy || !app.overview?.messages" @click="app.start({ kind: 'build' })">
          更新知识库
        </button>
      </div>
    </section>
  </div>
</template>
