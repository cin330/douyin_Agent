<script setup lang="ts">
import { computed, ref, shallowRef, watch, watchEffect, defineAsyncComponent } from 'vue'
import StoryExport from './StoryExport.vue'
import LocalMedia from './LocalMedia.vue'
const StoryReel = defineAsyncComponent(() => import('./StoryReel.vue'))
import { BookOpen, CheckSquare, Download, Eye, Sparkles, Users } from '@lucide/vue'
import {
  bridge,
  storyFiles,
  type EpisodeItem,
  type InteractionAnalyticsReport,
  type MemoryItem,
  type Original,
  type ProfileData,
  type StatsData,
} from '../api/bridge'
import { failure, useApp } from '../stores/app'
import {
  drawCard,
  exportCanvas,
  filename,
  peakMonth,
  sections,
  storyCards,
  companions,
  collage,
  chapterFile,
  pngBlob,
  type StoryCard,
} from '../story'
import { preloadDouyinEmojis } from '../utils/douyinEmoji'
import Overlay from './Overlay.vue'
import OriginalList from './OriginalList.vue'
import MarkdownStream from './MarkdownStream.vue'

const props = defineProps<{ year: number }>()
const app = useApp()
const people = computed(() => app.availableContacts.filter((c) => !c.isGroup))
const quickPeople = computed(() => people.value.slice(0, 6))

const person = ref(''),
  choosing = ref(false),
  masked = ref(true),
  busy = ref(false),
  error = ref('')

// 允许用户自由挑选哪几张脱敏模块卡拼入分享长图（默认全选 6 张）
const pickedIndices = ref<number[]>(sections.map((_, i) => i))

const data = shallowRef<{
  stats: StatsData
  analytics: InteractionAnalyticsReport
  lines: Original[]
  safeLines: Original[]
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
        masked.value ? data.value.safeLines : data.value.lines,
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
    if (isStale()) return
    const safeText = await storyFiles.mask(lines.map((l) => l.text))
    if (!isStale()) {
      const yearPrefix = String(year)
      data.value = {
        stats,
        analytics,
        safeLines: lines.map((l, i) => ({ ...l, text: safeText[i] ?? '' })).filter((l) => l.text.trim()),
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

function collectCardTexts(items: StoryCard[]) {
  const out: string[] = []
  for (const c of items) {
    out.push(c.title, c.value, c.note, c.kicker, ...(c.pills ?? []), ...(c.details ?? []))
    for (const q of c.quotes ?? []) out.push(q.text)
  }
  return out
}

watchEffect(
  () => {
    const items = cards.value
    const dark = app.dark
    const render = () => {
      canvases().forEach((el, i) => {
        if (items[i]) drawCard(el, items[i]!, i, dark)
      })
    }
    render()
    void preloadDouyinEmojis(collectCardTexts(items)).then(render)
  },
  { flush: 'post' },
)

const exporting = ref(false),
  single = ref<number>(),
  exportError = ref(''),
  reel = ref(false)
function showExport(index?: number) {
  single.value = index
  exportError.value = ''
  exporting.value = true
}
const relay = computed(() =>
  data.value ? companions(data.value.stats, masked.value, !!person.value) : null,
)
const reelCards = computed(() => orderedSelection.value.map((i) => cards.value[i]))
async function save(
  mode: 'full' | 'batch' | 'grid' | 'reel',
  side: 2 | 3,
  portrait: boolean,
  chosen?: number[],
) {
  const index = single.value ?? (mode === 'grid' || mode === 'batch' ? mode : undefined)
  if (
    busy.value ||
    !data.value ||
    awaitingPerson.value ||
    !orderedSelection.value.length
  )
    return
  if (mode === 'reel') {
    exporting.value = false
    reel.value = true
    return
  }
  exportError.value = ''
  busy.value = true
  const year = props.year,
    pair = !!person.value,
    isMasked = masked.value
  const indices = typeof index === 'number' ? [index] : (chosen ?? [...orderedSelection.value])
  const selected = indices.map((i) => cards.value[i])
  let written = 0
  try {
    await preloadDouyinEmojis(collectCardTexts(selected))
    const tiles = selected.map((card, i) => {
      const el = document.createElement('canvas')
      drawCard(el, card, indices[i], app.dark)
      return el
    })
    if (index === 'batch') {
      for (const [j, tile] of tiles.entries()) {
        const i = indices[j]
        await storyFiles.save(
          filename(year, pair, i, isMasked),
          await pngBlob(tile),
          i,
          chapterFile(i),
        )
        written++
      }
      exporting.value = false
      app.toast('已保存 ' + written + ' 张卡片 · ' + (await storyFiles.directory()))
      return
    }
    const name =
      index === 'grid'
        ? filename(year, pair, undefined, isMasked).replace('full', 'grid' + side)
        : filename(year, pair, index, isMasked)
    const el =
      index === 'grid'
        ? collage(tiles, selected, data.value.stats, pair, side, portrait)
        : exportCanvas(tiles)
    const saved = await storyFiles.save(name, await pngBlob(el))
    exporting.value = false
    app.toast('已保存 · ' + saved)
  } catch (e) {
    exportError.value = (written ? '已保存 ' + written + ' 张。' : '') + failure(e)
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
        <span class="story-badge">6 章年度记忆</span>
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
          :disabled="busy || !data || awaitingPerson || !orderedSelection.length"
          @click="showExport()"
        >
          <Download />{{
            orderedSelection.length === cards.length
              ? masked
                ? '导出拾光'
                : '导出原版拾光'
              : (masked ? '导出所选 (' : '导出原版 (') +
                orderedSelection.length +
                '/' +
                cards.length +
                ')'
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
        ? '分享图默认使用代号（伙伴 01 / TA），隐藏真实头像，高频词与原话仅保留通用日常短语。图片与短片不包含原始贴纸。'
        : '当前为本机私密复盘视图，展示真实昵称、高频词、AI 心象与原话；支持直接导出未脱敏原版图片和短片用于本机收藏，公开分享前建议开启脱敏预览。'
    }}</small>

    <p v-if="awaitingPerson" role="status" class="pick-hint">
      选择一位联系人，生成你们的六章年度深度复盘。
    </p>

    <template v-else-if="data">
      <StoryExport
        v-if="exporting"
        :count="orderedSelection.length"
        :indices="orderedSelection"
        :single="single === undefined ? undefined : sections[single]"
        :masked="masked"
        :error="exportError"
        :busy="busy"
        @close="exporting = false"
        @directory-changed="exportError = ''"
        @confirm="save"
      />
      <section class="companions" v-if="relay?.months.length">
        <div>
          <h3>每月陪伴接力</h3>
          <div class="months">
            <div
              v-for="m in relay.months"
              :key="m.month"
              :title="m.messages + ' 条 · 连续 ' + m.streak + ' 个月第一'"
            >
              <small>{{ m.month }} 月 · {{ m.percent }}%</small>
              <strong>{{ m.name }}</strong>
              <small>{{ m.messages }} 条{{ m.streak > 1 ? ' · 连续 ' + m.streak + ' 月' : '' }}</small>
            </div>
          </div>
        </div>
        <div>
          <h3>最有来有往的人</h3>
          <small>双方都发过消息且合计至少 50 条，越接近 100% 越均衡。</small>
          <p class="between" v-for="(m, i) in relay.friends" :key="i">
            <strong>{{ m.name }}</strong><small>{{ m.days }} 天 · {{ m.percent }}%</small>
          </p>
          <p v-if="!relay.friends.length" class="muted">暂时没有满足条件的私聊。</p>
        </div>
      </section>
      <StoryReel
        v-if="reel"
        :cards="reelCards"
        :pair="!!person"
        :masked="masked"
        @working="busy = $event"
        @close="reel = false"
      />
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
          <div
            v-if="card.slug === 'video' && !masked && data.stats.topStickers?.length"
            class="row stickers"
          >
            <small>高频表情 · 仅本机预览</small>
            <LocalMedia v-for="sha in data.stats.topStickers" :key="sha" :sha="sha" label="常用表情" />
          </div>
          <div class="between wrap card-actions">
            <div class="row wrap">
              <label class="row slice-pick">
                <input
                  type="checkbox"
                  :checked="pickedIndices.includes(i)"
                  :disabled="pickedIndices.includes(i) && pickedIndices.length === 1"
                  @change="toggleCardPick(i)"
                />
                <span>选入导出</span>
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
            <button class="quiet" :disabled="busy" @click="showExport(i)">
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
          <MarkdownStream
            v-else-if="data.profile?.text"
            class="profile-excerpt"
            :text="data.profile.text"
          />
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
  min-width: 0;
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
  overflow-wrap: anywhere;
  font-size: 13.5px;
  line-height: 1.7;
  max-height: 240px;
  overflow-y: auto;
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
  flex: 1;
  min-width: 0;
  white-space: normal;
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
.anchor-main small {
  overflow-wrap: anywhere;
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

<style scoped>
.companions {
  display: grid;
  grid-template-columns: 2.2fr 1fr;
  gap: 24px;
}
.months {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 8px;
  margin-top: 12px;
}
.months > div {
  border-radius: 14px;
  background: var(--glass);
  border-top: 3px solid var(--sky);
  padding: 10px;
}
.months strong,
.companions strong {
  display: block;
  overflow-wrap: anywhere;
}
.companions p {
  padding: 10px 0;
  border-bottom: 1px solid var(--line);
}
.stickers :deep(img) {
  width: 58px;
  height: 58px;
  object-fit: contain;
}
@media (max-width: 900px) {
  .months {
    grid-template-columns: repeat(3, minmax(0, 1fr));
  }
  .companions {
    grid-template-columns: 1fr;
  }
}
</style>
