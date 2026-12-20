<script setup lang="ts">
import { useArchiveNavigation } from '../stores/nav'
const goArchive=useArchiveNavigation()
import { computed, ref, watch } from 'vue'
import { init, use, type ECharts } from 'echarts/core'
import { BarChart, LineChart } from 'echarts/charts'
import { GridComponent, LegendComponent, TooltipComponent } from 'echarts/components'
import { CanvasRenderer } from 'echarts/renderers'
import {
  Bell,
  Clock,
  Flame,
  History,
  Moon,
  Sparkles,
  TrendingUp,
  Video,
} from '@lucide/vue'
import {
  bridge,
  type DailyMemoryCardsReport,
  type InteractionAnalyticsReport,
  type Original,
} from '../api/bridge'
import { failure, fmt, formatReplyDuration, useApp } from '../stores/app'
import Overlay from './Overlay.vue'
import OriginalList from './OriginalList.vue'
import Avatar from './Avatar.vue'

use([BarChart, LineChart, GridComponent, TooltipComponent, LegendComponent, CanvasRenderer])

const app = useApp()
const granularity = ref<'week' | 'month'>('week')
const loading = ref(true)
const error = ref('')
const analytics = ref<InteractionAnalyticsReport>()
const daily = ref<DailyMemoryCardsReport>()

const drawerTitle = ref('')
const drawerNote = ref('')
const drawerItems = ref<Original[]>()
const drawerError = ref('')
let fetchSerial = 0
let drawerSerial = 0

const chartEl = ref<HTMLDivElement>()
let chart: ECharts | undefined

function fmtRate(rate: number | null | undefined): string {
  if (rate == null) return '—'
  return `${Math.round(rate * 100)}%`
}

async function openDrawer(
  title: string,
  note: string,
  startTs: number,
  endTs: number,
  convIds?: string[] | null,
) {
  const token = ++drawerSerial
  drawerTitle.value = title
  drawerNote.value = note
  drawerItems.value = undefined
  drawerError.value = ''
  try {
    const list = await bridge.getPeriodMessages(startTs, endTs, {
      ...(convIds !== undefined ? { convIds } : {}),
      limit: 60,
    })
    if (token === drawerSerial) drawerItems.value = list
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

async function loadAll() {
  const token = ++fetchSerial
  loading.value = true
  error.value = ''
  closeDrawer()
  const opts = app.statsFilterOpts
  try {
    const [a, d] = await Promise.all([
      bridge.getInteractionAnalytics(app.year, { ...opts, granularity: granularity.value }),
      bridge.getDailyMemoryCards({
        ...(app.activeConvIds !== undefined ? { convIds: app.activeConvIds } : {}),
      }),
    ])
    if (token !== fetchSerial) return
    analytics.value = a
    daily.value = d
  } catch (e) {
    if (token === fetchSerial) error.value = failure(e)
  } finally {
    if (token === fetchSerial) loading.value = false
  }
}

watch(() => [app.scopeKey, granularity.value], loadAll, { immediate: true })

// 响应托盘点击「今日记忆提醒」事件，直接定位到对应原话抽屉
watch(
  () => app.pendingReminderTarget,
  (target) => {
    if (!target) return
    const payload = target
    app.pendingReminderTarget = null
    void openDrawer(
      payload.drawerTitle || payload.title,
      `来自每日记忆提醒 · ${payload.date} · 最多展示 60 条原话`,
      payload.startTs,
      payload.endTs,
      [payload.convId],
    )
  },
  { immediate: true },
)

const video = computed(() => analytics.value?.videoResonance)
const lifecycle = computed(() => analytics.value?.lifecycle)
const spark = computed(() => analytics.value?.spark)

const matrixTopics = computed(() => (video.value?.topics ?? []).slice(0, 6).map((t) => t.topic))
const matrixMembers = computed(() => (video.value?.members ?? []).slice(0, 8))
const matrixLookup = computed(() => {
  const map = new Map<string, { sent: number; received: number; responded: number; rate: number | null }>()
  for (const cell of video.value?.matrix ?? []) {
    map.set(`${cell.convId}::${cell.topic}`, {
      sent: cell.sent,
      received: cell.received,
      responded: cell.responded,
      rate: cell.responseRate,
    })
  }
  return map
})

function drawLifecycle() {
  const lc = lifecycle.value
  if (!chart || !lc) return
  const points = lc.points
  const theme = getComputedStyle(chart.getDom())
  const color = theme.getPropertyValue('--muted').trim()
  chart.setOption(
    {
      animationDuration: window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 0 : 260,
      grid: { top: 28, right: 48, left: 48, bottom: 32 },
      tooltip: {
        trigger: 'axis',
        confine: true,
        formatter: (params: unknown) => {
          const arr = Array.isArray(params) ? params : [params]
          const idx = (arr[0] as { dataIndex?: number } | undefined)?.dataIndex ?? 0
          const pt = points[idx]
          if (!pt) return ''
          const stagePart = pt.stage ? ` · 阶段：${pt.stage}` : ''
          const initPart =
            pt.initiativeRatio != null ? `${Math.round(pt.initiativeRatio * 100)}%` : '暂无'
          const turnPart = pt.turningNote ? `<br/>转折：${pt.turningNote}` : ''
          return `<b>${pt.period}</b>${stagePart}<br/>总消息：${fmt(pt.messages)}（我 ${fmt(pt.mine)} / TA ${fmt(pt.theirs)}）<br/>我方主动开启：${initPart}${turnPart}<br/><small>点击可查看该周期原话</small>`
        },
      },
      legend: {
        top: 0,
        left: 'center',
        textStyle: { color, fontSize: 12 },
      },
      xAxis: {
        type: 'category',
        data: points.map((p) => p.period),
        axisTick: { show: false },
        axisLine: { show: false },
        axisLabel: { color, hideOverlap: true },
      },
      yAxis: [
        {
          type: 'value',
          axisLabel: { color },
          splitLine: { lineStyle: { type: 'dashed', color: theme.getPropertyValue('--line').trim() } },
        },
        {
          type: 'value',
          min: 0,
          max: 100,
          axisLabel: { color, formatter: '{value}%' },
          splitLine: { show: false },
        },
      ],
      series: [
        {
          name: '消息总量',
          type: 'bar',
          barMaxWidth: 26,
          itemStyle: { color: theme.getPropertyValue('--blue').trim(), borderRadius: [4, 4, 0, 0] },
          data: points.map((p) => p.messages),
        },
        {
          name: '我方主动度',
          type: 'line',
          yAxisIndex: 1,
          smooth: 0.3,
          connectNulls: true,
          symbolSize: 7,
          itemStyle: { color: theme.getPropertyValue('--orange').trim() },
          data: points.map((p) =>
            p.initiativeRatio != null ? Math.round(p.initiativeRatio * 100) : null,
          ),
        },
      ],
    },
    true,
  )
}

// 切换按周/按月时加载态会替换图表容器，实例与观察器跟随容器重建。
watch(
  chartEl,
  (el, _, onCleanup) => {
    if (!el) return
    chart = init(el)
    chart.on('click', (params: { dataIndex?: number }) => {
      const idx = params.dataIndex
      if (idx == null) return
      const pt = lifecycle.value?.points[idx]
      if (!pt) return
      void openDrawer(
        `${pt.period} 原话记录（${fmt(pt.messages)} 条）`,
        `范围：${app.scopeLabel}${pt.stage ? ` · 阶段：${pt.stage}` : ''} · 最多展示 60 条原话`,
        pt.startTs,
        pt.endTs,
        app.activeConvIds,
      )
    })
    const observer = new ResizeObserver(() => chart?.resize())
    observer.observe(el)
    drawLifecycle()
    onCleanup(() => {
      observer.disconnect()
      chart?.dispose()
      chart = undefined
    })
  },
  { flush: 'post' },
)
watch([lifecycle, () => app.dark], drawLifecycle, { flush: 'post' })
</script>
<template>
  <div class="stack">
    <p v-if="error" class="panel error">
      {{ error }} <button class="quiet" @click="loadAll">重试</button>
    </p>
    <p v-else-if="loading" class="panel empty" role="status">正在基于本地记录计算私信互动分析…</p>
    <template v-else-if="analytics">
      <!-- 1. 那年今日与渐淡提醒 -->
      <section class="panel stack">
        <div class="between wrap">
          <h2 class="row"><History />那年今日与渐淡提醒</h2>
          <small v-if="daily">
            基准日 {{ daily.referenceDate }} · 历史高频 ≥ {{ daily.thresholds.minHistoryMessages }} 条、超过
            {{ daily.thresholds.fadingDays }} 天未联系触发渐淡提醒
          </small>
        </div>
        <div class="two">
          <div class="stack">
            <h3 class="row"><Sparkles />那年今日</h3>
            <div v-if="daily?.onThisDay.length" class="memory-cards">
              <button
                v-for="card in daily.onThisDay"
                :key="card.id"
                class="memory-card"
                @click="
                  openDrawer(
                    `那年今日 · ${card.date}（${card.contactName}）`,
                    `${card.yearsAgo} 年前的今天共 ${fmt(card.messageCount)} 条消息${card.isLeapDay ? ' · 闰日回忆' : ''}`,
                    card.startTs,
                    card.endTs,
                    [card.convId],
                  )
                "
              >
                <div class="between">
                  <b>{{ card.contactName }}</b>
                  <small>
                    {{ card.yearsAgo }} 年前 · {{ card.date }}
                    <span v-if="card.isLeapDay" class="tag-pill">闰日</span>
                  </small>
                </div>
                <p class="card-preview" @click.stop="goArchive(card.convId,card.msgId,card.date)" title="在档案中查看">{{ card.preview || '点击回看当日原话' }}</p>
                <small>共 {{ fmt(card.messageCount) }} 条 · 点击回看原话</small>
              </button>
            </div>
            <p v-else class="muted">往年今日在当前范围内没有密集对话片段（需单日 ≥ {{ daily?.thresholds.minOnThisDayMessages ?? 2 }} 条）。</p>
          </div>
          <div class="stack">
            <h3 class="row"><Bell />渐淡提醒</h3>
            <div v-if="daily?.fadingContacts.length" class="memory-cards">
              <button
                v-for="f in daily.fadingContacts"
                :key="f.id"
                class="memory-card"
                @click="
                  openDrawer(
                    `上次与 ${f.contactName} 的对话（${f.lastDate}）`,
                    `历史共 ${fmt(f.totalMessages)} 条 · 已 ${f.daysSilent} 天未联系`,
                    f.lastWindowStartTs,
                    f.lastWindowEndTs,
                    [f.convId],
                  )
                "
              >
                <div class="between">
                  <b>{{ f.contactName }}</b>
                  <span class="tag-pill">{{ f.daysSilent }} 天未联系</span>
                </div>
                <small>历史累计 {{ fmt(f.totalMessages) }} 条 · 最后联系于 {{ f.lastDate }} · 点击回看上次聊天</small>
              </button>
            </div>
            <p v-else class="muted">当前范围内暂无符合门槛的渐淡好友。</p>
          </div>
        </div>
        <small>
          可在「模型设置 → 隐私与数据」中开启每日托盘提醒；系统通知仅展示数量，隐藏正文与姓名。
        </small>
      </section>

      <!-- 2. 视频共鸣图谱 -->
      <section v-if="video" class="panel stack">
        <div class="between wrap">
          <h2 class="row"><Video />视频共鸣图谱</h2>
          <small>30 分钟内另一方首条发言计为回应 · 纯本地计算</small>
        </div>
        <div class="bilateral-grid">
          <div class="bilateral-item">
            <small>视频分享总量</small>
            <b>{{ fmt(video.totalShares) }} 次</b>
            <small>发出 {{ fmt(video.sentTotal) }} / 收到 {{ fmt(video.receivedTotal) }}</small>
          </div>
          <div class="bilateral-item">
            <small>30 分钟内回应率</small>
            <b>{{ fmtRate(video.overallResponseRate) }}</b>
            <small>中位回应延迟 {{ formatReplyDuration(video.overallMedianReplySecs) }}</small>
          </div>
          <div class="bilateral-item">
            <small>兴趣同频指数</small>
            <b>{{ video.resonanceIndex != null ? `${video.resonanceIndex} / 100` : '样本不足' }}</b>
            <small>至少 {{ video.minSamplesForIndex }} 次分享才计算</small>
          </div>
        </div>

        <div v-if="video.badges.length" class="row wrap">
          <div v-for="b in video.badges" :key="b.topic" class="badge-card" :title="b.reason">
            <b>{{ b.label }}</b>
            <small>{{ b.reason }}</small>
          </div>
        </div>

        <div v-if="matrixMembers.length && matrixTopics.length" class="table-scroll">
          <table class="data-table">
            <thead>
              <tr>
                <th>联系人</th>
                <th>同频指数</th>
                <th>标签</th>
                <th v-for="t in matrixTopics" :key="t">{{ t }}</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="m in matrixMembers" :key="m.convId">
                <td>
                  <div class="row">
                    <Avatar :id="m.convId" :name="m.name" />
                    <span>{{ m.name }}</span>
                  </div>
                </td>
                <td>
                  {{ m.resonanceIndex != null ? m.resonanceIndex : '样本不足' }}
                  <small>({{ m.sent }}/{{ m.received }})</small>
                </td>
                <td>
                  <span v-for="b in m.badges" :key="b.topic" class="tag-pill" :title="b.reason">
                    {{ b.label }}
                  </span>
                  <small v-if="!m.badges.length">—</small>
                </td>
                <td v-for="t in matrixTopics" :key="t">
                  <template v-if="matrixLookup.get(`${m.convId}::${t}`)">
                    {{ matrixLookup.get(`${m.convId}::${t}`)!.sent }}/{{
                      matrixLookup.get(`${m.convId}::${t}`)!.received
                    }}
                    <small>({{ fmtRate(matrixLookup.get(`${m.convId}::${t}`)!.rate) }})</small>
                  </template>
                  <small v-else>—</small>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
        <p v-else class="muted">当前筛选范围内还没有视频分享记录。</p>

        <small>{{ video.formulaNote }}</small>
        <small>{{ video.caveatNote }}</small>
      </section>

      <!-- 3. 关系生命周期 -->
      <section v-if="lifecycle" class="panel stack">
        <div class="between wrap">
          <div>
            <h2 class="row"><TrendingUp />关系生命周期</h2>
            <small>{{ lifecycle.summaryNote }}</small>
          </div>
          <div class="scope-switch row" role="group" aria-label="生命周期粒度">
            <button :aria-pressed="granularity === 'week'" @click="granularity = 'week'">按周</button>
            <button :aria-pressed="granularity === 'month'" @click="granularity = 'month'">按月</button>
          </div>
        </div>
        <div
          v-if="lifecycle.points.length"
          ref="chartEl"
          class="lifecycle-chart"
          role="img"
          aria-label="关系生命周期消息量与主动度曲线"
        ></div>
        <p v-else class="muted">当前范围暂无可绘制的历史趋势。</p>
        <div v-if="lifecycle.turningPoints.length" class="row wrap">
          <small>关键转折点（点击看原话）：</small>
          <button
            v-for="tp in lifecycle.turningPoints"
            :key="tp.period"
            class="quiet tag-btn"
            @click="
              openDrawer(
                `${tp.period} · ${tp.kind}`,
                `${tp.note} · 最多展示 60 条原话`,
                tp.startTs,
                tp.endTs,
                app.activeConvIds,
              )
            "
          >
            {{ tp.period }} · {{ tp.kind }}（{{ fmt(tp.messages) }}）
          </button>
        </div>
      </section>

      <!-- 4. 本地火花与深夜陪伴 -->
      <section v-if="spark" class="panel stack">
        <div class="between wrap">
          <h2 class="row"><Flame />本地火花与深夜陪伴</h2>
          <small>深夜窗口 {{ spark.lateNightWindow }} · 共 {{ fmt(spark.totalLateNightMessages) }} 条（{{ spark.totalLateNightNights }} 个夜晚）</small>
        </div>
        <p class="hint">{{ spark.localMethodologyNote }}</p>
        <div class="two">
          <div class="stack">
            <h3 class="row"><Flame />连续互动榜（双方均有发言）</h3>
            <div v-if="spark.streakRanking.length" class="spark-list">
              <div v-for="c in spark.streakRanking.slice(0, 8)" :key="c.convId" class="spark-row between">
                <div class="row">
                  <Avatar :id="c.convId" :name="c.name" />
                  <div>
                    <b>{{ c.name }}</b>
                    <small class="block">
                      {{ c.streakStart && c.streakEnd ? `${c.streakStart} ~ ${c.streakEnd}` : '暂无连续互动' }}
                      · 双向活跃 {{ c.mutualActiveDays }} 天
                    </small>
                  </div>
                </div>
                <strong>{{ c.longestMutualStreak }} 天</strong>
              </div>
            </div>
            <p v-else class="muted">暂无连续互动记录。</p>
          </div>
          <div class="stack">
            <h3 class="row"><Moon />深夜陪伴榜（23:00 – 次日 03:00）</h3>
            <div v-if="spark.lateNightRanking.length" class="spark-list">
              <div v-for="c in spark.lateNightRanking.slice(0, 8)" :key="c.convId" class="spark-row between">
                <div class="row">
                  <Avatar :id="c.convId" :name="c.name" />
                  <div>
                    <b>{{ c.name }}</b>
                    <small class="block">
                      共 {{ c.lateNightNights }} 个深夜 · 我 {{ fmt(c.lateNightMine) }} / TA {{ fmt(c.lateNightTheirs) }}
                    </small>
                  </div>
                </div>
                <strong>{{ fmt(c.lateNightMessages) }} 条</strong>
              </div>
            </div>
            <p v-else class="muted">当前范围暂无深夜（23:00–03:00）互动记录。</p>
          </div>
        </div>
        <div class="stack">
          <h3 class="row"><Clock />双方回复速度对比</h3>
          <div v-if="spark.replyComparison.length" class="table-scroll">
            <table class="data-table">
              <thead>
                <tr>
                  <th>联系人</th>
                  <th>我回复 TA 中位数</th>
                  <th>TA 回复我 中位数</th>
                  <th>样本数（我 / TA）</th>
                </tr>
              </thead>
              <tbody>
                <tr v-for="c in spark.replyComparison.slice(0, 10)" :key="c.convId">
                  <td>{{ c.name }}</td>
                  <td>{{ formatReplyDuration(c.myReplyMedianSecs) }}</td>
                  <td>{{ formatReplyDuration(c.theirReplyMedianSecs) }}</td>
                  <td>{{ fmt(c.myReplySamples) }} / {{ fmt(c.theirReplySamples) }}</td>
                </tr>
              </tbody>
            </table>
          </div>
          <p v-else class="muted">暂无回复样本。</p>
        </div>
      </section>
    </template>

    <Overlay v-if="drawerTitle" drawer :title="drawerTitle" @close="closeDrawer">
      <small v-if="drawerNote" class="drawer-note">{{ drawerNote }}</small>
      <OriginalList v-if="drawerItems" :items="drawerItems" />
      <p v-else>{{ drawerError || '正在读取原话…' }}</p>
    </Overlay>
  </div>
</template>
