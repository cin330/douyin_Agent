<script setup lang="ts">
import { onMounted, onBeforeUnmount, ref, watch } from 'vue'
import { init, use, type ECharts } from 'echarts/core'
import { BarChart, LineChart } from 'echarts/charts'
import { TooltipComponent, GridComponent } from 'echarts/components'
import { CanvasRenderer } from 'echarts/renderers'
import { useApp } from '../stores/app'
use([BarChart, LineChart, GridComponent, TooltipComponent, CanvasRenderer])
const app = useApp()
const props = defineProps<{ lines: boolean }>()
const el = ref<HTMLDivElement>()
let chart: ECharts
let observer: ResizeObserver
function draw() {
  const rows = app.stats?.monthly ?? []
  const color = app.dark ? '#ababab' : '#806372'
  const all = app.year === null
  chart.setOption(
    {
      animationDuration: 280,
      grid: { top: 14, right: 9, left: 50, bottom: 30 },
      tooltip: {
        trigger: 'axis',
        renderMode: 'richText',
        confine: true,
        axisPointer: { type: props.lines ? 'line' : 'shadow' },
      },
      xAxis: {
        type: 'category',
        axisTick: { show: false },
        axisLine: { show: false },
        axisLabel: { color, margin: 13, hideOverlap: true },
        data: rows.map((r) => (all ? r.month : Number(r.month.slice(-2)) + '月')),
      },
      yAxis: {
        type: 'value',
        axisLabel: { color, margin: 12 },
        splitNumber: 4,
        splitLine: { lineStyle: { type: 'dashed', color: app.dark ? '#303030' : '#eedfe6' } },
      },
      series: (['mine', 'theirs'] as const).map((key, i) => ({
        name: i ? '收到' : '发出',
        type: props.lines ? 'line' : 'bar',
        stack: props.lines ? undefined : 'total',
        smooth: 0.32,
        barMaxWidth: 32,
        barCategoryGap: '44%',
        symbolSize: 7,
        itemStyle: { color: i ? '#eb6834' : '#2a78d6', borderRadius: i ? [4, 4, 0, 0] : 0 },
        data: rows.map((r) => r[key]),
      })),
    },
    true,
  )
}
onMounted(() => {
  chart = init(el.value!)
  observer = new ResizeObserver(() => chart.resize())
  observer.observe(el.value!)
  draw()
})
watch(() => [app.stats, app.dark, props.lines], draw)
onBeforeUnmount(() => {
  observer?.disconnect()
  chart?.dispose()
})
</script>
<template><div class="trend" ref="el" role="img" aria-label="每月发出与收到消息数量"></div></template>
