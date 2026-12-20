<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { Sparkles, Save } from '@lucide/vue'
import { bridge, type ProfileScopeOptions } from '../api/bridge'
import { failure, useApp } from '../stores/app'
import MarkdownStream from './MarkdownStream.vue'
import Overlay from './Overlay.vue'
const app = useApp()
const estimate = ref(''),
  error = ref(''),
  saved = ref(''),
  savedManual = ref(''),
  scopeTitle = ref('心象 · 个人画像'),
  scopeType = ref<string>('all'),
  updatedAt = ref<number | null>(null),
  exists = ref(false),
  confirm = ref(false),
  loading = ref(true)

// 记录当前页面绑定的范围，确保保存或生成始终作用于用户看到的那份快照
const loadedScope = ref<ProfileScopeOptions>({})
let loadSerial = 0

const text = computed({
  get: () => app.profileDraft ?? saved.value,
  set: (value: string) => {
    app.profileDraft = value === saved.value ? undefined : value
  },
})

const manualNotes = computed({
  get: () => app.profileManualDraft ?? savedManual.value,
  set: (value: string) => {
    app.profileManualDraft = value === savedManual.value ? undefined : value
  },
})

const isEmptySelection = computed(
  () => scopeType.value === 'empty' || (app.activeConvIds !== undefined && app.activeConvIds.length === 0),
)
const unsupportedRange = computed(() => app.hasCustomDateRange)
const dirty = computed(() => text.value !== saved.value || manualNotes.value !== savedManual.value)
const blocked = computed(
  () =>
    loading.value ||
    app.savingProfile ||
    app.busy ||
    !!error.value ||
    isEmptySelection.value ||
    unsupportedRange.value,
)

function currentScopeOpts(): ProfileScopeOptions | undefined {
  const convIds = app.activeConvIds
  const y = app.year
  const pid = app.activePersonId
  if (convIds === undefined && y === null && !pid) return undefined
  return {
    ...(convIds !== undefined ? { convIds: [...convIds] } : {}),
    ...(y !== null ? { year: y } : {}),
    ...(pid ? { personId: pid } : {}),
  }
}

async function load() {
  const token = ++loadSerial
  if (app.hasCustomDateRange) {
    loading.value = false
    error.value = ''
    return
  }
  const opts = currentScopeOpts()
  loadedScope.value = opts ?? {}
  loading.value = true
  error.value = ''
  try {
    const result = await bridge.getProfile(opts)
    if (token !== loadSerial) return
    saved.value = result.text
    savedManual.value = result.manualNotes ?? ''
    estimate.value = result.estimate
    scopeTitle.value = result.title || '心象 · 个人画像'
    scopeType.value =
      result.scopeType ??
      (opts?.convIds == null
        ? 'all'
        : opts.convIds.length === 1
          ? 'single'
          : opts.convIds.length > 1
            ? 'multi'
            : 'empty')
    updatedAt.value = result.updatedAt ?? null
    exists.value = result.exists ?? !!result.text
  } catch (e) {
    if (token === loadSerial) error.value = failure(e)
  } finally {
    if (token === loadSerial) loading.value = false
  }
}
watch(() => [app.profileVersion, app.profileScopeKey, app.hasCustomDateRange], load, {
  immediate: true,
})

async function save() {
  if (blocked.value) return
  app.savingProfile = true
  const target = loadedScope.value
  const hasScope = target.convIds !== undefined || target.year != null || !!target.personId
  try {
    const opts =
      hasScope || savedManual.value !== manualNotes.value || manualNotes.value !== ''
        ? { ...target, manualNotes: manualNotes.value }
        : undefined
    await bridge.saveProfile(text.value, opts)
    saved.value = text.value
    savedManual.value = manualNotes.value
    exists.value = true
    updatedAt.value = Math.floor(Date.now() / 1000)
    app.profileDraft = undefined
    app.profileManualDraft = undefined
    app.profileVersion++
    app.toast('心象已保存')
  } catch (e) {
    app.toast(failure(e))
  } finally {
    app.savingProfile = false
  }
}

function restoreSaved() {
  app.profileDraft = undefined
  app.profileManualDraft = undefined
}

function generate() {
  confirm.value = false
  const target = loadedScope.value
  void app.start({
    kind: 'profile',
    ...(target.convIds !== undefined ? { convIds: target.convIds } : {}),
    ...(target.year != null ? { year: target.year } : {}),
  })
}

const updatedLabel = computed(() =>
  updatedAt.value ? new Date(updatedAt.value * 1000).toLocaleString('zh-CN') : '尚未生成',
)
</script>
<template>
  <section class="panel stack">
    <div class="between wrap">
      <div>
        <h2>{{ scopeTitle }}</h2>
        <small v-if="!unsupportedRange && !isEmptySelection">
          快照时间：{{ updatedLabel }}
          <template v-if="scopeType === 'single'"> · 栖语 AI 选中该联系人时会自动参考此画像</template>
        </small>
      </div>
      <div class="row">
        <button :disabled="blocked" @click="confirm = true"><Sparkles />生成心象</button>
        <button class="primary" :disabled="blocked || !dirty" @click="save"><Save />保存</button>
      </div>
    </div>

    <div v-if="unsupportedRange" class="empty">
      <p>自定义日期区间目前仅用于统计与原话下钻，心象快照支持「全部年份」和单个自然年。</p>
      <button @click="app.load(null)">切回全部年份查看心象</button>
    </div>
    <div v-else-if="isEmptySelection" class="empty">
      <p>当前未选择任何联系人。请在上方选择至少一位对象，再查看或生成对应心象。</p>
    </div>
    <p v-else-if="error" class="error">{{ error }} <button @click="load">重新读取</button></p>
    <p v-else-if="loading" role="status">正在读取心象…</p>
    <template v-else>
      <p v-if="!exists && !text" class="hint">
        当前范围（{{ scopeTitle }}）尚未生成心象快照。点击右上角「生成心象」开始分析，或直接手动编写保存。
      </p>
      <div class="two">
        <label
          >编辑 Markdown<textarea
            v-model="text"
            :disabled="blocked"
            rows="15"
            placeholder="在这里补充个人信息，或点击「生成心象」。"
          ></textarea>
        </label>
        <div>实时预览<MarkdownStream class="profile-preview" :text="text || '等待添加内容…'" /></div>
      </div>
      <label class="stack">
        <span>人工补充 <small>（独立保存，重新生成心象时原样保留）</small></span>
        <textarea
          v-model="manualNotes"
          :disabled="blocked"
          rows="4"
          placeholder="记录 AI 不知道或说错的事实、偏好与关系背景…"
        ></textarea>
      </label>
      <div v-if="dirty" class="between wrap">
        <small>有未保存的修改。关闭应用或刷新页面后将丢失。</small>
        <button class="quiet" :disabled="blocked" @click="restoreSaved">恢复已保存版本</button>
      </div>
      <small class="pre-line">生成预估 · {{ estimate || '暂无估算' }}。重新生成将保留已保存的「人工补充」。</small>
    </template>
  </section>
  <Overlay v-if="confirm" :title="'生成 · ' + scopeTitle" @close="confirm = false">
    <p>
      将仅使用「{{ scopeTitle }}」范围内的聊天记录生成心象快照，覆盖该范围现有正文及未保存的编辑。人工补充会独立保留。
    </p>
    <small class="pre-line">{{ estimate }}</small>
    <div class="actions">
      <button @click="confirm = false">取消</button
      ><button class="primary" @click="generate">开始生成</button>
    </div>
  </Overlay>
</template>
