<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useApp, fmt, failure } from '../stores/app'
import { bridge, type Original } from '../api/bridge'
import Overlay from './Overlay.vue'
import OriginalList from './OriginalList.vue'
const app = useApp()
const colors = ['#edf4fd', '#cde2fb', '#9ec5f4', '#6da7ec', '#3987e5', '#256abf', '#184f95']
const dark = ['#1f3047', '#244572', '#2c5c95', '#3987e5', '#6da7ec', '#9ec5f4', '#cde2fb']
const palette = computed(() => (app.dark ? dark : colors))
const days = ['周一', '周二', '周三', '周四', '周五', '周六', '周日']
const max = computed(() => Math.max(1, ...app.stats!.heatmap.flat()))
const label = (d: number, h: number, n: number) =>
  days[d] + ' ' + h + ':00 – ' + (h + 1) + ':00 · ' + fmt(n) + ' 条'
const title = ref(''),
  items = ref<Original[]>(),
  error = ref('')
let slotSerial = 0

// 切换联系人范围或时间后自动关闭旧抽屉并废弃迟到响应
watch(
  () => app.scopeKey,
  () => {
    slotSerial++
    title.value = ''
    items.value = undefined
    error.value = ''
  },
)

async function drill(d: number, h: number, n: number) {
  const token = ++slotSerial
  title.value = `${label(d, h, n)}（${app.scopeLabel}）`
  items.value = undefined
  error.value = ''
  try {
    const list = await bridge.getSlot(app.year, d, h, app.statsFilterOpts)
    if (token === slotSerial) items.value = list
  } catch (e) {
    if (token === slotSerial) error.value = failure(e)
  }
}
function move(e: KeyboardEvent) {
  const step: Record<string, number> = { ArrowRight: 1, ArrowLeft: -1, ArrowDown: 24, ArrowUp: -24 }
  if (!step[e.key]) return
  e.preventDefault()
  const cells = [...(e.currentTarget as HTMLElement).querySelectorAll('button')]
  cells[cells.indexOf(e.target as HTMLButtonElement) + step[e.key]!]?.focus()
}
</script>
<template>
  <section class="panel heat">
    <div class="between">
      <h2>聊天活跃时段</h2>
      <div class="scale row">少 <i v-for="c in palette" :key="c" :style="{ background: c }"></i> 多</div>
    </div>
    <div class="heat-scroll">
      <div class="matrix" @keydown="move">
        <template v-for="(row, d) in app.stats!.heatmap" :key="d">
          <span>{{ days[d] }}</span>
          <button
            v-for="(n, h) in row"
            :key="h"
            :tabindex="!d && !h ? 0 : -1"
            :aria-label="label(d, h, n)"
            :data-tip="label(d, h, n)"
            :style="{ background: palette[Math.round((n / max) * 6)] }"
            @click="drill(d, h, n)"
          ></button>
        </template>
        <span></span><span v-for="h in 24" :key="h">{{ (h - 1) % 3 ? '' : h - 1 + '时' }}</span>
      </div>
    </div>
    <Overlay v-if="title" drawer :title="title" @close="title = ''">
      <small class="drawer-note">当前范围：{{ app.scopeLabel }} · 最多展示该时段最近 30 条原话</small>
      <OriginalList v-if="items" :items="items" />
      <p v-else>{{ error || '正在查找原文…' }}</p>
    </Overlay>
  </section>
</template>
