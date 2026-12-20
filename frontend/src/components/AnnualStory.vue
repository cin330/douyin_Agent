<script setup lang="ts">
import { computed, ref, shallowRef, watch, watchEffect } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { Download } from '@lucide/vue'
import {
  bridge,
  demo,
  type StatsData,
  type InteractionAnalyticsReport,
  type Original,
} from '../api/bridge'
import { failure, useApp } from '../stores/app'
import { drawCard, exportCanvas, filename, peakMonth, storyCards } from '../story'
const props = defineProps<{ year: number }>()
const app = useApp()
const people = computed(() => app.availableContacts.filter((c) => !c.isGroup))
const person = ref(''),
  choosing = ref(false),
  masked = ref(true),
  busy = ref(false),
  error = ref('')
const data = shallowRef<{ stats: StatsData; analytics: InteractionAnalyticsReport; lines: Original[] }>()
const preview = ref<HTMLElement>()
const cards = computed(() =>
  data.value
    ? storyCards(
        props.year,
        person.value ? (people.value.find((c) => c.id === person.value)?.name ?? 'TA') : undefined,
        data.value.stats,
        data.value.analytics,
        data.value.lines,
        masked.value,
      )
    : [],
)
// 点击「我和 TA」后即进入双人模式；尚未选人时不展示全员卡片，避免误以为已切换。
const pairMode = computed(() => !!person.value || choosing.value)
const awaitingPerson = computed(() => choosing.value && !person.value)

function choose(id: string) {
  choosing.value = false
  masked.value = true
  person.value = id
}
watch(
  [() => props.year, person],
  async ([year, id], _, cleanup) => {
    let stale = false
    cleanup(() => {
      stale = true
    })
    error.value = ''
    data.value = undefined
    masked.value = true
    try {
      const opts = id ? { convIds: [id] } : {}
      const [stats, analytics] = await Promise.all([
        bridge.getStats(year, opts),
        bridge.getInteractionAnalytics(year, opts),
      ])
      if (stale) return
      if (!stats.totals.messages) {
        error.value = '这一年没有互动，请换个年份或联系人。'
        return
      }
      const { start, end } = peakMonth(stats, year)
      const lines = await bridge.getPeriodMessages(start, end, { ...opts, limit: 12 })
      if (!stale) data.value = { stats, analytics, lines: lines.filter((l) => l.text.trim()) }
    } catch (e) {
      if (!stale) error.value = failure(e)
    }
  },
  { immediate: true },
)
function canvases() {
  return Array.from(preview.value?.querySelectorAll('canvas') ?? [])
}
watchEffect(
  () => {
    const items = cards.value
    const dark = app.dark
    canvases().forEach((el, i) => drawCard(el, items[i]!, i, dark))
  },
  { flush: 'post' },
)
async function save(index?: number) {
  if (busy.value || !masked.value || !data.value || awaitingPerson.value) return
  busy.value = true
  try {
    const name = filename(props.year, !!person.value, index)
    const el = exportCanvas(canvases(), index)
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
      const saved = await invoke<string>('export_story', new Uint8Array(await png.arrayBuffer()), {
        headers: { 'x-story-file': name },
      })
      app.toast('已保存至本机报告目录 / ' + saved)
    }
  } catch (e) {
    app.toast(failure(e))
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <section class="panel stack">
    <div class="between wrap">
      <h2>拾光 · {{ year }}</h2>
      <button class="primary" :disabled="busy || !data || !masked || awaitingPerson" @click="save()">
        <Download />导出整页长图
      </button>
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
    <div v-if="choosing" class="row">
      <select
        aria-label="故事联系人"
        value=""
        @change="choose(($event.target as HTMLSelectElement).value)"
      >
        <option disabled value="">选择联系人</option>
        <option v-for="c in people" :key="c.id" :value="c.id">{{ c.name }}</option>
      </select>
      <button @click="choosing = false">取消</button>
    </div>
    <small>{{
      masked
        ? '分享图用代号和圆点替代昵称与头像，原话仅保留常用短语。请核对后分享。'
        : '仅供本机查看，可能含昵称与原话。开启脱敏预览后可导出。'
    }}</small>
    <p v-if="awaitingPerson" role="status" class="pick-hint">选择一位联系人，生成你们的年度故事。</p>
    <div v-else-if="data" ref="preview" class="story-grid">
      <article v-for="(card, i) in cards" :key="i">
        <canvas
          role="img"
          :aria-label="
            [card.heading, card.title, card.value, card.note, ...(card.details ?? [])].join(' · ')
          "
        ></canvas>
        <button class="quiet" :disabled="busy || !masked" @click="save(i)">
          <Download />导出{{ card.title }} PNG
        </button>
      </article>
    </div>
    <p v-else role="status">{{ error || '正在整理这一年的故事…' }}</p>
  </section>
</template>
<style scoped>
.story-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(360px, 100%), 1fr));
  gap: 18px;
}
canvas {
  display: block;
  width: 100%;
  border-radius: 16px;
  margin-bottom: 4px;
}
article {
  text-align: right;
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
