<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import {
  QrCode,
  CloudDownload,
  Database,
  FileUp,
  RefreshCw,
  X,
  Clock,
  RotateCcw,
  Trash2,
  CheckCircle2,
  AlertTriangle,
  Plus,
} from '@lucide/vue'
import {
  bridge,
  demo,
  onFileDrop,
  type Contact,
  type SyncRunRecord,
  type SyncSchedule,
} from '../api/bridge'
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
const schedules = ref<SyncSchedule[]>([])
const syncRuns = ref<SyncRunRecord[]>([])
const schedName = ref('')
const schedConvText = ref('')
const schedFrequency = ref<'daily' | 'weekly'>('daily')
const schedHour = ref(22)
const schedWeekday = ref(7)
const schedAutoBuild = ref(true)
const schedBusy = ref(false)
const schedError = ref('')
const weekdayLabels = ['周一', '周二', '周三', '周四', '周五', '周六', '周日']

async function loadSyncGovernance() {
  try {
    const [s, r] = await Promise.all([bridge.listSyncSchedules(), bridge.listSyncRuns(12)])
    schedules.value = s
    syncRuns.value = r
  } catch {
    // 忽略首次读取异常
  }
}

watch(
  () => app.busy,
  (isBusy, wasBusy) => {
    if (wasBusy && !isBusy) void loadSyncGovernance()
  },
)

function fillSelectedToSchedule() {
  const names = chosen.value
    .map((id) => contacts.value.find((c) => c.id === id)?.name ?? id)
    .filter(Boolean)
  if (!names.length) {
    app.toast('请先在上方勾选至少一个会话')
    return
  }
  schedConvText.value = names.join('\n')
  if (!schedName.value.trim()) {
    schedName.value = `定时同步（${names.length} 个会话）`
  }
}

async function createSchedule() {
  schedError.value = ''
  const convNames = schedConvText.value
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter(Boolean)
  if (!schedName.value.trim()) {
    schedError.value = '请填写计划名称'
    return
  }
  if (!convNames.length) {
    schedError.value = '请至少填写 1 个会话名称（每行一个，或点「填入已勾选会话」）'
    return
  }
  schedBusy.value = true
  try {
    await bridge.saveSyncSchedule({
      name: schedName.value.trim(),
      convNames,
      frequency: schedFrequency.value,
      hour: schedHour.value,
      weekday: schedFrequency.value === 'weekly' ? schedWeekday.value : null,
      enabled: true,
      autoBuild: schedAutoBuild.value,
    })
    schedName.value = ''
    schedConvText.value = ''
    await loadSyncGovernance()
    app.toast('定时增量同步计划已创建')
  } catch (e) {
    schedError.value = failure(e)
  } finally {
    schedBusy.value = false
  }
}

async function toggleSchedule(item: SyncSchedule) {
  try {
    await bridge.toggleSyncSchedule(item.id, !item.enabled)
    await loadSyncGovernance()
  } catch (e) {
    app.toast(failure(e))
  }
}

async function removeSchedule(id: string) {
  try {
    await bridge.deleteSyncSchedule(id)
    await loadSyncGovernance()
    app.toast('已删除定时同步计划')
  } catch (e) {
    app.toast(failure(e))
  }
}

function fmtUnix(ts?: number | null): string {
  if (!ts) return '尚未执行'
  return new Date(ts * 1000).toLocaleString('zh-CN')
}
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
  void loadSyncGovernance()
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
  <header class="between"><h1>记忆同步</h1></header>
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

    <!-- Phase 8.2：定时增量同步计划 -->
    <section class="panel stack">
      <div class="between wrap">
        <div>
          <h2 class="row"><Clock />定时增量同步计划</h2>
          <small>桌面端在未锁定且无活跃任务时按计划自动增量采集，支持开启自动建库。</small>
        </div>
        <button v-if="chosen.length" class="quiet" type="button" @click="fillSelectedToSchedule">
          填入上方已勾选会话（{{ chosen.length }}）
        </button>
      </div>

      <div class="two">
        <label>
          计划名称
          <input v-model.trim="schedName" placeholder="例如：每晚同步常联系好友" :disabled="schedBusy" />
        </label>
        <div class="row wrap">
          <label>
            频率
            <select v-model="schedFrequency" :disabled="schedBusy">
              <option value="daily">每天</option>
              <option value="weekly">每周</option>
            </select>
          </label>
          <label v-if="schedFrequency === 'weekly'">
            星期
            <select v-model.number="schedWeekday" :disabled="schedBusy">
              <option v-for="(label, idx) in weekdayLabels" :key="label" :value="idx + 1">
                {{ label }}
              </option>
            </select>
          </label>
          <label>
            整点（0–23）
            <input type="number" min="0" max="23" v-model.number="schedHour" :disabled="schedBusy" />
          </label>
        </div>
      </div>

      <label>
        要同步的会话名称（每行一个）
        <textarea
          v-model="schedConvText"
          rows="2"
          placeholder="每行输入一个联系人或会话昵称"
          :disabled="schedBusy"
        />
      </label>

      <div class="between wrap">
        <label class="row">
          <input type="checkbox" v-model="schedAutoBuild" :disabled="schedBusy" />
          <span>增量采集完成后自动更新知识库索引</span>
        </label>
        <button class="primary" type="button" :disabled="schedBusy" @click="createSchedule">
          <Plus />{{ schedBusy ? '保存中…' : '新建定时计划' }}
        </button>
      </div>
      <p v-if="schedError" class="error" role="alert">{{ schedError }}</p>

      <div v-if="schedules.length" class="stack">
        <div v-for="item in schedules" :key="item.id" class="sched-row between wrap">
          <div>
            <strong>{{ item.name }}</strong>
            <small>
              · {{ item.frequency === 'weekly' ? `每${weekdayLabels[(item.weekday ?? 1) - 1]}` : '每天' }}
              {{ String(item.hour).padStart(2, '0') }}:00 · {{ item.convNames.join('、') }}
            </small>
            <div>
              <small>下次执行：{{ fmtUnix(item.nextRunAt) }} · 上次执行：{{ fmtUnix(item.lastRunAt) }}</small>
            </div>
          </div>
          <div class="row wrap">
            <label class="row">
              <input
                type="checkbox"
                role="switch"
                :checked="item.enabled"
                @change="toggleSchedule(item)"
              />
              <small>{{ item.enabled ? '已启用' : '已暂停' }}</small>
            </label>
            <button class="icon" title="删除计划" @click="removeSchedule(item.id)">
              <Trash2 />
            </button>
          </div>
        </div>
      </div>
      <small v-else class="muted">尚未创建定时增量同步计划。</small>
    </section>

    <!-- Phase 8.2：同步记录与失败单条重试 -->
    <section class="panel stack">
      <div class="between wrap">
        <div>
          <h2 class="row"><RotateCcw />同步记录与失败单条重试</h2>
          <small>逐会话记录每次同步结果；部分失败时仅重试失败项，绝不重复拉取已成功会话。</small>
        </div>
        <button class="quiet" type="button" @click="loadSyncGovernance">
          <RefreshCw />刷新记录
        </button>
      </div>

      <div v-if="syncRuns.length" class="stack">
        <div v-for="run in syncRuns" :key="run.id" class="run-card stack">
          <div class="between wrap">
            <div class="row wrap">
              <CheckCircle2 v-if="run.status === 'ok'" class="ok-icon" />
              <AlertTriangle v-else class="warn-icon" />
              <strong>{{ fmtUnix(run.startedAt) }}</strong>
              <small>成功 {{ run.okConvs }}/{{ run.totalConvs }} · 失败 {{ run.failedConvs }}</small>
            </div>
            <button
              v-if="run.failedConvs > 0"
              class="primary"
              type="button"
              :disabled="app.busy"
              @click="app.retryFailedSync(run.id)"
            >
              <RotateCcw />仅重试失败会话（{{ run.failedConvs }}）
            </button>
          </div>
          <small v-if="run.summary">{{ run.summary }}</small>
          <div v-if="run.attempts.length" class="attempt-list stack">
            <div v-for="att in run.attempts" :key="att.id" class="between wrap attempt-row">
              <div>
                <span>{{ att.convName }}</span>
                <small v-if="att.status === 'ok'"> · 成功，新增 {{ att.addedMessages }} 条</small>
                <small v-else class="error"> · 失败：{{ att.errorMessage || '未知原因' }}</small>
              </div>
              <button
                v-if="att.status !== 'ok'"
                class="quiet"
                type="button"
                :disabled="app.busy"
                @click="app.retrySingleSync(att.convName)"
              >
                <RotateCcw />单条重试
              </button>
            </div>
          </div>
        </div>
      </div>
      <small v-else class="muted">暂无同步记录。</small>
    </section>
  </div>
</template>

<style scoped>
.sched-row,
.run-card {
  padding: 12px 14px;
  border-radius: 12px;
  border: 1px solid var(--border);
}
.attempt-list {
  padding-top: 6px;
  border-top: 1px dashed var(--border);
}
.attempt-row {
  font-size: 0.9rem;
}
.ok-icon {
  color: #16a34a;
}
.warn-icon {
  color: #ca8a04;
}
</style>
