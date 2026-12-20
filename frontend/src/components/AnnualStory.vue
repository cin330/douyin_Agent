<script setup lang="ts">
import { computed, onMounted, ref, shallowRef, watch, watchEffect } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import {
  BookOpen,
  CheckSquare,
  Download,
  Eye,
  FolderOpen,
  RotateCcw,
  Sparkles,
  Users,
} from '@lucide/vue'
import {
  bridge,
  demo,
  type EpisodeItem,
  type InteractionAnalyticsReport,
  type MemoryItem,
  type Original,
  type ProfileData,
  type StatsData,
  type StoryExportDir,
} from '../api/bridge'
import { failure, useApp } from '../stores/app'
import { drawCard, exportCanvas, filename, peakMonth, sections, storyCards } from '../story'
import Overlay from './Overlay.vue'
import OriginalList from './OriginalList.vue'

const props = defineProps<{ year: number }>()
const app = useApp()
const people = computed(() => app.availableContacts.filter((c) => !c.isGroup))
const quickPeople = computed(() => people.value.slice(0, 6))

const person = ref(''),
  choosing = ref(false),
  masked = ref(true),
  busy = ref(false),
  error = ref(''),
  exportDir = ref<StoryExportDir>()

const displayExportDir = computed(() =>
  demo
    ? '浏览器默认下载目录'
    : (exportDir.value?.customDir ?? exportDir.value?.effectiveDir ?? '本机默认报告目录'),
)

onMounted(async () => {
  try {
    exportDir.value = await bridge.getStoryExportDir()
  } catch {
    // 兼容未提供命令的旧宿主或测试桩
  }
})

async function pickExportDir() {
  if (demo) return
  try {
    const picked = await bridge.chooseDirectory('选择拾光导出位置')
    if (!picked) return
    exportDir.value = await bridge.setStoryExportDir(picked)
    app.toast('拾光导出位置已设置为：' + exportDir.value.effectiveDir)
  } catch (e) {
    app.toast(failure(e))
  }
}

async function resetExportDir() {
  if (demo) return
  try {
    exportDir.value = await bridge.setStoryExportDir(null)
    app.toast('已恢复默认拾光导出位置')
  } catch (e) {
    app.toast(failure(e))
  }
}

// 允许用户自由挑选哪几张脱敏模块卡拼入分享长图（默认全选 6 张）
const pickedIndices = ref<number[]>(sections.map((_, i) => i))

const data = shallowRef<{
  stats: StatsData
  analytics: InteractionAnalyticsReport
  lines: Original[]
  profile?: ProfileData
  episodes: EpisodeItem[]
  memories: MemoryItem[]
}>()

const preview = ref<HTMLElement>()

// 原文证据回看抽屉（仅本机查看，防止摘要或统计失去上下文）
const drawerTitle = ref(''),
  drawerNote = ref(''),
  drawerItems = shallowRef<Original[]>(),
  drawerError = ref('')
let drawerSerial = 0

const partnerName = computed(() =>
  person.value ? (people.value.find((c) => c.id === person.value)?.name ?? 'TA') : undefined,
)

const cards = computed(() =>
  data.value
    ? storyCards(
        props.year,
        partnerName.value,
        data.value.stats,
        data.value.analytics,
        data.value.lines,
        masked.value,
        {
          profileText: data.value.profile?.text,
          episodes: data.value.episodes,
          memoryItems: data.value.memories,
        },
      )
    : [],
)

// 点击「我和 TA」后即进入双人模式；尚未选人时不展示全员卡片，避免误以为已切换。
const pairMode = computed(() => !!person.value || choosing.value)
const awaitingPerson = computed(() => choosing.value && !person.value)
const orderedSelection = computed(() =>
  [...pickedIndices.value].filter((i) => i >= 0 && i < cards.value.length).sort((a, b) => a - b),
)

function toggleCardPick(index: number) {
  if (pickedIndices.value.includes(index)) {
    if (pickedIndices.value.length > 1) {
      pickedIndices.value = pickedIndices.value.filter((i) => i !== index)
    }
  } else {
    pickedIndices.value = [...pickedIndices.value, index]
  }
}

function selectAllCards() {
  pickedIndices.value = sections.map((_, i) => i)
}

function choose(id: string) {
  choosing.value = false
  masked.value = true
  person.value = id
}

async function openEvidence(title: string, startTs: number, endTs: number, note = '') {
  const token = ++drawerSerial
  drawerTitle.value = title
  drawerNote.value = note || '来自本机原始聊天记录（仅供本机核对，不会随分享图导出）'
  drawerItems.value = undefined
  drawerError.value = ''
  try {
    const convIds = person.value ? [person.value] : undefined
    const rows = await bridge.getPeriodMessages(startTs, endTs, {
      ...(convIds ? { convIds } : {}),
      limit: 60,
    })
    if (token === drawerSerial) drawerItems.value = rows
  } catch (e) {
    if (token === drawerSerial) drawerError.value = failure(e)
  }
}

function closeDrawer() {
  drawerSerial++
  drawerTitle.value = ''
  drawerNote.value = ''
  drawerItems.value = undefined
  drawerError.value = ''
}

function generateYearProfile() {
  if (app.busy || awaitingPerson.value) return
  void app.start({
    kind: 'profile',
    convIds: person.value ? [person.value] : null,
    year: props.year,
  })
}

async function loadStory(year: number, id: string, isStale: () => boolean) {
  error.value = ''
  data.value = undefined
  masked.value = true
  closeDrawer()
  try {
    const opts = id ? { convIds: [id] } : {}
    const [stats, analytics] = await Promise.all([
      bridge.getStats(year, opts),
      bridge.getInteractionAnalytics(year, { ...opts, granularity: 'month' }),
    ])
    if (isStale()) return
    if (!stats.totals.messages) {
      error.value = '这一年没有互动，请换个年份或联系人。'
      return
    }
    const { start, end } = peakMonth(stats, year)
    const [lines, scopedProfile, episodes, memories] = await Promise.all([
      bridge.getPeriodMessages(start, end, { ...opts, limit: 18 }),
      bridge
        .getProfile({ convIds: id ? [id] : null, year })
        .then(async (p) =>
          p?.text?.trim() ? p : bridge.getProfile({ convIds: id ? [id] : null }).catch(() => p),
        )
        .catch(() => undefined),
      bridge.listEpisodes(year, { ...opts, limit: 4 }).catch(() => []),
      bridge.listMemoryItems({ ...(id ? { convIds: [id] } : {}), limit: 20 }).catch(() => []),
    ])
    if (!isStale()) {
      const yearPrefix = String(year)
      data.value = {
        stats,
        analytics,
        lines: lines.filter((l) => l.text.trim()),
        profile: scopedProfile,
        episodes,
        memories: memories.filter((m) => m.time.startsWith(yearPrefix)).slice(0, 4),
      }
    }
  } catch (e) {
    if (!isStale()) error.value = failure(e)
  }
}

watch(
  [() => props.year, person],
  ([year, id], _, cleanup) => {
    let stale = false
    cleanup(() => {
      stale = true
    })
    void loadStory(year, id, () => stale)
  },
  { immediate: true },
)

// 当后台年度心象任务完成时，自动刷新拾光语义摘要
watch(
  () => app.busy,
  (nowBusy, wasBusy) => {
    if (wasBusy && !nowBusy && data.value && !awaitingPerson.value) {
      const id = person.value
      void bridge
        .getProfile({ convIds: id ? [id] : null, year: props.year })
        .then((prof) => {
          if (prof?.text?.trim() && data.value) {
            data.value = { ...data.value, profile: prof }
          }
        })
        .catch(() => {})
    }
  },
)

function canvases() {
  return Array.from(preview.value?.querySelectorAll('canvas') ?? [])
}

watchEffect(
  () => {
    const items = cards.value
    const dark = app.dark
    canvases().forEach((el, i) => {
      if (items[i]) drawCard(el, items[i]!, i, dark)
    })
  },
  { flush: 'post' },
)

async function save(index?: number) {
  if (busy.value || !masked.value || !data.value || awaitingPerson.value) return
  if (index === undefined && !orderedSelection.value.length) return
  busy.value = true
  try {
    const name = filename(props.year, !!person.value, index)
    const el = exportCanvas(canvases(), index === undefined ? orderedSelection.value : index)
    const png = await new Promise<Blob>((resolve, reject) =>
      el.toBlob((b) => (b ? resolve(b) : reject(Error('无法生成图片'))), 'image/png'),
    )
    if (demo) {
      const a = document.createElement('a')
      a.href = URL.createObjectURL(png)
      a.download = name
      a.click()
      setTimeout(() => URL.revokeObjectURL(a.href), 30000)
    } else {
      const headers: Record<string, string> = { 'x-story-file': name }
      if (exportDir.value?.customDir) {
        headers['x-story-dir'] = encodeURIComponent(exportDir.value.customDir)
      }
      const saved = await invoke<string>('export_story', new Uint8Array(await png.arrayBuffer()), {
        headers,
      })
      app.toast('已保存至：' + saved)
    }
  } catch (e) {
    app.toast(failure(e))
  } finally {
    busy.value = false
  }
}

const evidenceAnchors = computed(() => {
  const cur = data.value
  if (!cur) return []
  const out: {
    key: string
    tag: string
    title: string
    meta: string
    startTs: number
    endTs: number
  }[] = []

  cards.value.forEach((card) => {
    if (card.evidence) {
      out.push({
        key: 'card-' + card.slug,
        tag: card.title,
        title: card.evidence.label,
        meta: card.value,
        startTs: card.evidence.startTs,
        endTs: card.evidence.endTs,
      })
    }
  })

  cur.analytics.lifecycle.turningPoints.slice(0, 2).forEach((tp, idx) => {
    out.push({
      key: 'tp-' + idx,
      tag: tp.kind,
      title: `${tp.period} 关系节点（${tp.messages} 条消息）`,
      meta: '生命周期转折证据',
      startTs: tp.startTs,
      endTs: tp.endTs,
    })
  })

  cur.episodes.slice(0, 3).forEach((ep) => {
    out.push({
      key: 'ep-' + ep.id,
      tag: '高光事件',
      title: masked.value ? `${ep.startTime.slice(0, 10)} 连续对话（${ep.msgCount} 条）` : ep.title,
      meta: masked.value ? '已隐藏姓名与摘要，点击抽屉可本机核对' : ep.summary.slice(0, 42),
      startTs: ep.startTs,
      endTs: ep.endTs,
    })
  })

  cur.memories.slice(0, 2).forEach((m) => {
    out.push({
      key: 'mem-' + m.id,
      tag: m.category === 'promise' ? '年度承诺' : m.category === 'plan' ? '年度约定' : '年度种草',
      title: masked.value ? `${m.time.slice(0, 10)} 留下的约定记录` : m.summary,
      meta: masked.value ? '点击在本机抽屉查看前后原话' : `${m.contactName} · ${m.time}`,
      startTs: Math.max(0, m.ts - 1800),
      endTs: m.ts + 1800,
    })
  })

  return out
})
</script>

<template>
  <section class="panel stack">
    <div class="between wrap">
      <div class="row wrap">
        <h2>拾光 · {{ year }}</h2>
        <span class="story-badge">强统计 + 语义画像 · 6 章海报</span>
      </div>
      <div class="row wrap">
        <button
          v-if="data && orderedSelection.length < cards.length"
          type="button"
          class="quiet"
          @click="selectAllCards"
        >
          <CheckSquare />全选 6 张
        </button>
        <button
          class="primary"
          :disabled="busy || !data || !masked || awaitingPerson || !orderedSelection.length"
          @click="save()"
        >
          <Download />{{
            orderedSelection.length === cards.length || !cards.length
              ? '导出整页长图'
              : `导出所选长图 (${orderedSelection.length}/${cards.length})`
          }}
        </button>
      </div>
    </div>

    <div class="between wrap">
      <div class="row wrap">
        <button :aria-pressed="!pairMode" @click="choose('')">我的年度记忆</button>
        <button :aria-pressed="pairMode" :disabled="!people.length" @click="choosing = !choosing">
          {{ person ? '我和 TA 的年度故事 · 换人' : '我和 TA 的年度故事' }}
        </button>
      </div>
      <label class="row"><input type="checkbox" role="switch" v-model="masked" />脱敏预览</label>
    </div>

    <div v-if="!demo" class="between wrap export-dir-bar">
      <small class="export-dir-path" :title="displayExportDir">
        导出位置：{{ displayExportDir }}
      </small>
      <div class="row wrap">
        <button type="button" class="quiet" @click="pickExportDir">
          <FolderOpen />自定义导出位置
        </button>
        <button
          v-if="exportDir?.customDir"
          type="button"
          class="quiet"
          @click="resetExportDir"
        >
          <RotateCcw />恢复默认
        </button>
      </div>
    </div>

    <div v-if="choosing" class="picker-panel stack">
      <div class="row wrap">
        <select
          aria-label="故事联系人"
          :value="person"
          @change="choose(($event.target as HTMLSelectElement).value)"
        >
          <option disabled value="">选择联系人</option>
          <option v-for="c in people" :key="c.id" :value="c.id">
            {{ c.name }}{{ c.messages != null ? `（${c.messages.toLocaleString('zh-CN')} 条）` : '' }}
          </option>
        </select>
        <button @click="choosing = false">取消</button>
      </div>
      <div v-if="quickPeople.length" class="row wrap quick-chips">
        <small class="row"><Users />常聊快选：</small>
        <button
          v-for="c in quickPeople"
          :key="c.id"
          type="button"
          class="chip-btn"
          :aria-pressed="person === c.id"
          @click="choose(c.id)"
        >
          {{ c.name }}
        </button>
      </div>
    </div>

    <small>{{
      masked
        ? '分享图默认使用代号（伙伴 01 / TA），隐藏真实头像，高频词与原话仅保留通用日常短语。可勾选任意几张拼成长图分享。'
        : '当前为本机私密复盘视图，展示真实昵称、高频词、AI 心象与原话；开启「脱敏预览」后方可导出 PNG。'
    }}</small>

    <p v-if="awaitingPerson" role="status" class="pick-hint">
      选择一位联系人，生成你们的六章年度深度复盘。
    </p>

    <template v-else-if="data">
      <div ref="preview" class="story-grid">
        <article
          v-for="(card, i) in cards"
          :key="card.slug"
          class="story-item"
          :class="{ unselected: !pickedIndices.includes(i) }"
        >
          <canvas
            role="img"
            :aria-label="
              [
                card.heading,
                card.title,
                card.value,
                card.note,
                ...(card.pills ?? []),
                ...(card.details ?? []),
              ].join(' · ')
            "
          ></canvas>
          <div class="between wrap card-actions">
            <div class="row wrap">
              <label class="row slice-pick">
                <input
                  type="checkbox"
                  :checked="pickedIndices.includes(i)"
                  :disabled="pickedIndices.includes(i) && pickedIndices.length === 1"
                  @change="toggleCardPick(i)"
                />
                <span>计入长图</span>
              </label>
              <button
                v-if="card.evidence"
                type="button"
                class="quiet"
                @click="openEvidence(card.evidence.label, card.evidence.startTs, card.evidence.endTs)"
              >
                <Eye />原文证据
              </button>
            </div>
            <button class="quiet" :disabled="busy || !masked" @click="save(i)">
              <Download />导出{{ card.title }} PNG
            </button>
          </div>
        </article>
      </div>

      <div class="evidence-split">
        <section class="subpanel stack">
          <div class="between wrap">
            <h3 class="row"><Sparkles />语义画像 · 分窗心象归纳</h3>
            <button type="button" class="quiet" :disabled="app.busy" @click="generateYearProfile">
              <Sparkles />{{
                app.busy ? '心象生成中…' : data.profile?.text ? `刷新 ${year} 心象` : `生成 ${year} 心象`
              }}
            </button>
          </div>
          <p v-if="masked" class="muted-note">
            脱敏预览下，海报第 6 章采用本地零幻觉结构化标签；AI
            心象原文因可能含真实昵称与地点，仅在关闭「脱敏预览」本机复盘时展示。
          </p>
          <div v-else-if="data.profile?.text" class="profile-excerpt">
            {{ data.profile.text.slice(0, 320) }}{{ data.profile.text.length > 320 ? '…' : '' }}
          </div>
          <p v-else class="muted-note">
            尚未生成该范围的 AI 心象摘要。点击右上角「生成
            {{ year }} 心象」，系统会按时间窗切片统计后再归纳，避免长上下文丢失细节。
          </p>

          <div v-if="!masked && data.stats.commonShares?.length" class="stack common-shares">
            <strong>共同分享过的同款视频</strong>
            <small v-for="v in data.stats.commonShares.slice(0, 2)" :key="v.itemId">
              🎬 《{{ v.title }}》 · @{{ v.author }}（我发 {{ v.countMine }} / TA 发
              {{ v.countTheirs }}）
            </small>
          </div>
        </section>

        <section class="subpanel stack">
          <div class="between wrap">
            <h3 class="row"><BookOpen />原文证据锚点（防编造 · 本机直达）</h3>
            <small>{{ evidenceAnchors.length }} 处可核验时间窗</small>
          </div>
          <div class="anchor-list">
            <button
              v-for="item in evidenceAnchors"
              :key="item.key"
              type="button"
              class="anchor-row between"
              @click="openEvidence(item.title, item.startTs, item.endTs, item.tag + ' · ' + item.meta)"
            >
              <div class="anchor-main">
                <span class="anchor-tag">{{ item.tag }}</span>
                <strong>{{ item.title }}</strong>
                <small>{{ item.meta }}</small>
              </div>
              <span class="anchor-cta">查原话 →</span>
            </button>
          </div>
        </section>
      </div>
    </template>

    <p v-else role="status">{{ error || '正在整理这一年的故事…' }}</p>
  </section>

  <Overlay v-if="drawerTitle" drawer :title="drawerTitle" @close="closeDrawer">
    <small>{{ drawerNote }}</small>
    <OriginalList v-if="drawerItems?.length" :items="drawerItems" />
    <p v-else role="status">
      {{ drawerError || (drawerItems ? '该时间窗暂无文本消息。' : '正在读取本机原话…') }}
    </p>
  </Overlay>
</template>

<style scoped>
.story-badge {
  font-size: 12px;
  padding: 3px 10px;
  border-radius: 999px;
  background: var(--selected);
  color: var(--accent);
  font-weight: 600;
}
.export-dir-bar {
  padding: 8px 12px;
  border-radius: 12px;
  background: color-mix(in srgb, var(--selected) 24%, transparent);
  gap: 8px;
}
.export-dir-path {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  max-width: 440px;
}
.picker-panel {
  padding: 12px 14px;
  border-radius: 14px;
  background: color-mix(in srgb, var(--selected) 35%, transparent);
}
.quick-chips {
  gap: 8px;
}
.chip-btn {
  padding: 4px 12px;
  border-radius: 999px;
  font-size: 13px;
}
.story-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(370px, 100%), 1fr));
  gap: 20px;
}
.story-item {
  transition: opacity 0.18s ease;
}
.story-item.unselected canvas {
  opacity: 0.52;
}
canvas {
  display: block;
  width: 100%;
  border-radius: 18px;
  margin-bottom: 8px;
  box-shadow: 0 6px 20px rgba(0, 0, 0, 0.06);
}
.card-actions {
  font-size: 13px;
}
.slice-pick {
  gap: 6px;
  font-size: 12.5px;
  color: var(--muted);
  cursor: pointer;
  white-space: nowrap;
}
.evidence-split {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(340px, 100%), 1fr));
  gap: 16px;
  margin-top: 6px;
}
.subpanel {
  padding: 16px 18px;
  border-radius: 16px;
  border: 1px solid color-mix(in srgb, var(--muted) 20%, transparent);
  background: color-mix(in srgb, var(--selected) 16%, transparent);
}
.subpanel h3 {
  font-size: 15px;
  margin: 0;
}
.muted-note {
  margin: 0;
  font-size: 13.5px;
  line-height: 1.65;
  color: var(--muted);
}
.profile-excerpt {
  white-space: pre-line;
  font-size: 13.5px;
  line-height: 1.7;
  padding: 12px 14px;
  border-radius: 12px;
  background: color-mix(in srgb, var(--selected) 28%, transparent);
}
.common-shares {
  padding-top: 6px;
  border-top: 1px dashed color-mix(in srgb, var(--muted) 25%, transparent);
}
.anchor-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
  max-height: 250px;
  overflow-y: auto;
}
.anchor-row {
  text-align: left;
  padding: 9px 12px;
  border-radius: 12px;
  width: 100%;
  gap: 10px;
}
.anchor-main {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}
.anchor-main strong {
  font-size: 13.5px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.anchor-tag {
  display: inline-block;
  align-self: flex-start;
  font-size: 11px;
  font-weight: 600;
  padding: 1px 8px;
  border-radius: 999px;
  background: var(--selected);
  color: var(--accent);
}
.anchor-cta {
  font-size: 12.5px;
  color: var(--accent);
  white-space: nowrap;
  font-weight: 600;
}
.pick-hint {
  padding: 48px 0;
  text-align: center;
  color: var(--muted);
}
button[aria-pressed='true'] {
  background: var(--selected);
  color: var(--accent);
}
</style>
