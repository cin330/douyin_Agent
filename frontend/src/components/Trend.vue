<script setup lang="ts">
import { computed, ref, watch, watchPostEffect } from 'vue'
import { ArrowDownLeft, ArrowUpRight, ChartColumn, ChartSpline } from '@lucide/vue'
import type { StatsData } from '../api/types'
import { fmt } from '../stores/app'
import DotNumber from './DotNumber.vue'

type Month = StatsData['monthly'][number]
const props = defineProps<{ rows: Month[] }>()
const total = (row: Month) => row.mine + row.theirs
const series = [
  { key: 'mine', label: '我发出', icon: ArrowUpRight },
  { key: 'theirs', label: '我收到', icon: ArrowDownLeft },
] as const
const lines = ref(true)
const selected = ref(0)
const preview = ref<number>()
watch(
  () => props.rows,
  (rows) => {
    preview.value = undefined
    selected.value = rows.reduce((peak, row, i) => (total(row) > total(rows[peak]) ? i : peak), 0)
  },
  { immediate: true },
)
const index = computed(() => preview.value ?? selected.value)
const current = computed(() => props.rows[index.value])
const multiYear = computed(() => new Set(props.rows.map((r) => r.month.slice(0, 4))).size > 1)
function monthLabel(month: string) {
  return multiYear.value ? month.replace('-', '.') : Number(month.slice(-2)) + ' 月'
}
function showTick(i: number) {
  if (!multiYear.value || props.rows.length <= 3) return true
  return i % 4 === 1 && i < props.rows.length - 1
}
const chart = ref<HTMLElement>()
// 多年记录超过可视宽度时，把选中的月份移回视野，保持页面纵向位置。
watchPostEffect(() => {
  const el = chart.value
  if (!el) return
  const left = (x(selected.value) / 100) * el.scrollWidth
  if (left < el.scrollLeft + 42 || left > el.scrollLeft + el.clientWidth - 42) {
    el.scrollLeft = left - el.clientWidth / 2
  }
})
function select(i: number) {
  preview.value = undefined
  selected.value = i
}
function navigate(e: KeyboardEvent, i: number) {
  const targets: Record<string, number> = {
    ArrowLeft: i - 1,
    ArrowRight: i + 1,
    Home: 0,
    End: props.rows.length - 1,
  }
  const target = targets[e.key]
  if (target == null) return
  e.preventDefault()
  if (!props.rows[target]) return
  select(target)
  const button = e.currentTarget as HTMLButtonElement
  button.parentElement?.querySelectorAll('button')[target]?.focus()
}

// 纵轴分四格，向上取整到易读刻度。折线独立计数，柱状图按收发总量计数。
const step = computed(() => {
  const peak = Math.max(
    1,
    ...props.rows.map((r) => (lines.value ? Math.max(r.mine, r.theirs) : total(r))),
  )
  const unit = 10 ** Math.max(0, Math.floor(Math.log10(peak / 4)))
  return Math.ceil(peak / 4 / unit) * unit
})
const y = (n: number) => 100 - (25 * n) / step.value
const x = (i: number) => ((i + 0.5) * 100) / props.rows.length
const paths = computed(() =>
  series.map(({ key }) => {
    const points = props.rows.map((r) => y(r[key]))
    return points
      .map((v, i) => {
        if (!i) return `M${x(i)} ${v}`
        const mid = (x(i - 1) + x(i)) / 2
        return `C${mid} ${points[i - 1]} ${mid} ${v} ${x(i)} ${v}`
      })
      .join(' ')
  }),
)
</script>

<template>
  <template v-if="current">
    <div class="spotlights" aria-live="polite" aria-atomic="true">
      <section v-for="{ key, label, icon } in series" :key="key" :class="['spot', key]">
        <div class="row"><component :is="icon" />{{ monthLabel(current.month) }} · {{ label }}</div>
        <DotNumber :value="current[key]" />
        <span v-if="total(current)"
          >占当月消息 {{ ((current[key] / total(current)) * 100).toFixed(1) }}%</span
        >
        <span v-else>当月暂无消息</span>
      </section>
    </div>
    <section class="panel trend-panel">
      <div class="between wrap">
        <h2>消息趋势</h2>
        <div class="row">
          <div class="legend row"><i></i>我发出<i></i>我收到</div>
          <div class="switch row">
            <button title="折线图" :aria-pressed="lines" @click="lines = true"><ChartSpline /></button>
            <button title="堆叠柱状图" :aria-pressed="!lines" @click="lines = false">
              <ChartColumn />
            </button>
          </div>
        </div>
      </div>
      <div class="plot">
        <div class="axis" aria-hidden="true">
          <span v-for="n in 5" :key="n">{{ fmt((5 - n) * step) }}</span>
        </div>
        <div ref="chart" class="plot-scroll">
          <div
            class="canvas"
            :style="{ minWidth: rows.length * (multiYear ? 16 : 18) + 'px' }"
            @pointerleave="preview = undefined"
          >
            <div class="guides" aria-hidden="true"><i v-for="n in 5" :key="n"></i></div>
            <svg v-if="lines" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
              <path v-for="(s, i) in series" :key="s.key" :class="s.key" :d="paths[i]" />
            </svg>
            <div class="cursor" :style="{ left: x(index) + '%' }"></div>
            <div class="reading" :style="{ left: `clamp(42px, ${x(index)}%, 100% - 42px)` }">
              {{ fmt(total(current)) }} 条
            </div>
            <button
              v-for="(row, i) in rows"
              :key="row.month"
              class="month"
              :class="{ highlighted: index === i }"
              :aria-pressed="selected === i"
              :aria-label="`${row.month}，发出 ${fmt(row.mine)} 条，收到 ${fmt(row.theirs)} 条`"
              :tabindex="selected === i ? 0 : -1"
              @pointerenter="$event.pointerType === 'mouse' && (preview = i)"
              @keydown="navigate($event, i)"
              @click="select(i)"
            >
              <template v-if="lines">
                <i
                  v-for="s in series"
                  :key="s.key"
                  :class="s.key"
                  :style="{ top: y(row[s.key]) + '%' }"
                ></i>
              </template>
              <span v-else class="column" :style="{ height: 100 - y(total(row)) + '%' }">
                <i class="mine" :style="{ height: (100 * row.mine) / (total(row) || 1) + '%' }"></i>
              </span>
              <span v-if="showTick(i)" class="tick">
                <template v-if="multiYear">{{ monthLabel(row.month) }}</template>
                <template v-else>{{ Number(row.month.slice(-2)) }}<span> 月</span></template>
              </span>
            </button>
          </div>
        </div>
      </div>
    </section>
  </template>
  <section v-else class="panel empty">
    <h2>消息趋势</h2>
    <p>暂无月度统计。</p>
  </section>
</template>

<style scoped>
.spotlights {
  display: grid;
  container-type: inline-size;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: var(--gap);
}
.spot {
  position: relative;
  isolation: isolate;
  overflow: hidden;
  padding: var(--pad);
  border: 1px solid var(--edge);
  border-radius: var(--radius);
  background: var(--sent);
  color: #102e46;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}
.spot.theirs {
  background: var(--received);
  color: #48212a;
}
[data-theme='dark'] .spot {
  color: #fff;
}
.spot::before {
  content: '';
  position: absolute;
  inset: 0;
  z-index: -1;
  background: url(../assets/flight.svg) right center / 49% auto no-repeat;
}
.spot.theirs::before {
  background-image: url(../assets/reply.svg);
}
.spot .row {
  gap: 7px;
}
.spot .lucide {
  width: 26px;
  height: 26px;
  border-radius: 50%;
  background: #ffffff52;
  padding: 4px;
  stroke-width: 2.2;
}
.dot-number {
  font-size: clamp(31px, 2.8vw, 46px);
  margin: 16px 0;
  width: 57%;
}
.spot > span:last-child {
  font-size: 12px;
  font-weight: 500;
}
.trend-panel {
  container-type: inline-size;
}
.plot-scroll {
  flex: 1;
  padding: 34px 0 32px;
  overflow-x: auto;
  scrollbar-width: thin;
}
.plot {
  display: flex;
  height: clamp(190px, 15.5vw, 258px);
  font-size: 12px;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}
.axis {
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  margin: 25px 12px 23px 0;
  text-align: right;
}
.axis span {
  line-height: 18px;
  position: relative;
}
.guides {
  position: absolute;
  inset: 0;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
}
.guides i {
  border-top: 1px dashed var(--line);
}
.canvas {
  height: 100%;
  position: relative;
  display: flex;
}
.canvas svg {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
}
.canvas .mine {
  color: var(--blue);
}
.canvas .theirs {
  color: var(--orange);
}
path {
  fill: none;
  stroke: currentColor;
  vector-effect: non-scaling-stroke;
  stroke-width: 2;
}
.cursor,
.reading {
  position: absolute;
  transition: left 0.2s ease;
  pointer-events: none;
}
.cursor {
  height: 100%;
  border-left: 1px dashed var(--muted);
}
.reading {
  bottom: calc(100% + 6px);
  transform: translateX(-50%);
  color: var(--on-action);
  background: var(--action);
  padding: 3px 10px;
  border-radius: 99px;
  white-space: nowrap;
  font-weight: 600;
}
.month,
.month:hover:enabled {
  position: relative;
  padding: 0;
  flex: 1;
  border: none;
  border-radius: 5px;
  background: none;
  color: inherit;
  outline-offset: -1px;
}
.month > i {
  position: absolute;
  left: 50%;
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--card);
  border: 1.6px solid currentColor;
  transform: translate(-50%, -50%);
}
.highlighted > i {
  box-shadow: 0 0 0 3px color-mix(in srgb, currentColor 25%, transparent);
  border-color: var(--card);
  background: currentColor;
  width: 11px;
  height: 11px;
}
.column {
  position: absolute;
  bottom: 0;
  width: min(54%, 28px);
  display: flex;
  align-items: flex-end;
  border-radius: 5px 5px 0 0;
  overflow: hidden;
  background: var(--orange);
  opacity: 0.7;
}
.highlighted .column {
  opacity: 1;
}
.column i {
  background: currentColor;
  width: 100%;
}
.tick {
  position: absolute;
  top: calc(100% + 10px);
}
.highlighted .tick {
  color: var(--ink);
  font-weight: 700;
}
@container (max-width: 450px) {
  .tick span {
    display: none;
  }
}
@container (max-width: 540px) {
  .spot {
    padding: 16px;
  }
  .spot::before {
    background-size: 44%;
  }
  .dot-number {
    font-size: 28px;
  }
}
@container (max-width: 440px) {
  .spot {
    padding: 14px;
  }
  .spot::before {
    background-position: 105% 88%;
    background-size: 38%;
  }
  .spot .row {
    font-size: 12px;
    gap: 4px;
  }
  .spot .lucide {
    width: 20px;
    height: 20px;
    padding: 2px;
  }
  .dot-number {
    font-size: 25px;
    width: 73%;
  }
  .spot > span:last-child {
    font-size: 11px;
  }
}
@container (max-width: 350px) {
  .spot {
    padding: 12px;
  }
  .spot::before {
    background-position: right 45%;
    background-size: 32%;
  }
  .spot .lucide {
    display: none;
  }
  .dot-number {
    width: 68%;
  }
}
</style>
