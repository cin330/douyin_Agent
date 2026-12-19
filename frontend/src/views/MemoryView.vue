<script setup lang="ts">
import { computed, defineAsyncComponent, ref, watch } from 'vue'
import {
  CalendarDays,
  ChevronDown,
  ChevronRight,
  RefreshCw,
  MessagesSquare,
  Users,
  CalendarCheck,
  Video,
  ChartColumn,
  ChartSpline,
  Database,
  ArrowUpRight,
} from '@lucide/vue'
import { useApp, fmt } from '../stores/app'
import Heatmap from '../components/Heatmap.vue'
import Avatar from '../components/Avatar.vue'
import type { Rank } from '../api/bridge'
const Trend = defineAsyncComponent(() => import('../components/Trend.vue'))
const Profile = defineAsyncComponent(() => import('../components/Profile.vue'))
const Report = defineAsyncComponent(() => import('../components/Report.vue'))
const app = useApp()
const tabs = [
  ['聊天概览', '查看消息趋势和活跃时段'],
  ['羁绊', '对比与不同联系人的互动'],
  ['同频', '查看分享视频的主题和作者'],
  ['表达方式', '查看常用词和表情'],
  ['心象', '生成和编辑个人画像'],
  ['拾光', '预览和导出年度报告'],
] as const
const tab = ref(0),
  lines = ref(false)
const stats = computed(() => app.stats)
const info = computed(() => app.overview)
const totals = computed(() => {
  const t = stats.value?.totals,
    o = info.value
  if (!t && o)
    return [
      ['消息总数', MessagesSquare, fmt(o.messages)],
      ['聊天对象', Users, fmt(o.conversations)],
      ['索引片段', Database, fmt(o.vectors)],
      [
        '上次建库',
        CalendarCheck,
        o.builtAt
          ? new Date(o.builtAt * 1000).toLocaleDateString('zh-CN', { month: '2-digit', day: '2-digit' })
          : '暂无',
      ],
    ] as const
  return [
    ['消息总数', MessagesSquare, t?.messages],
    ['聊天对象', Users, t?.contacts],
    ['活跃天数', CalendarCheck, t?.activeDays],
    ['分享视频', Video, t?.shares],
  ] as const
})
const contacts = computed(() => stats.value?.contacts ?? [])
const compare = ref<Rank[]>([])
watch(contacts, (rows) => (compare.value = rows.slice(0, 2)), { immediate: true })
function detail(c: Rank) {
  compare.value = [c, ...contacts.value.filter((r) => r.id !== c.id).slice(0, 1)]
  tab.value = 1
}
const topicMax = computed(() =>
  Math.max(1, ...(stats.value?.topics ?? []).map((t) => t.sent + t.received)),
)
</script>
<template>
  <header class="between">
    <h1>记忆空间</h1>
    <div class="row">
      <label class="picker row"
        ><CalendarDays />{{ app.year && (!app.error || stats) ? app.year + ' 年' : '全部年份'
        }}<ChevronDown />
        <select
          :value="app.year ?? ''"
          aria-label="选择年份"
          :disabled="!info?.years.length || app.loading"
          @change="app.load(Number(($event.target as HTMLSelectElement).value) || null)"
        >
          <option value="">全部年份</option>
          <option v-for="year in info?.years" :key="year" :value="year">{{ year }} 年</option>
        </select>
      </label>
      <RouterLink to="/sync" class="button primary"><RefreshCw />同步数据</RouterLink>
    </div>
  </header>
  <template v-if="info?.messages">
    <section class="hero">
      <div v-for="[label, icon, n] in totals" :key="label" class="metric">
        <span class="row"><component :is="icon" />{{ label }}</span>
        <strong>{{ typeof n === 'string' ? n : n != null ? fmt(n) : '—' }}</strong>
      </div>
    </section>
  </template>
  <section v-if="app.error" class="panel empty">
    <Database />
    <h2>{{ info ? '详细统计尚不可用' : '无法读取记忆空间' }}</h2>
    <p>{{ app.error }}</p>
    <button @click="app.refresh">重新加载</button>
  </section>
  <section v-else-if="app.loading" class="empty" role="status">正在读取本地统计…</section>
  <section v-else-if="!stats?.totals.messages" class="panel empty">
    <Database />
    <h2>这里还没有聊天记录</h2>
    <p>同步抖音私信，或导入 ChatLab 文件，开始整理你的记忆。</p>
    <RouterLink class="button primary" to="/sync">记忆同步</RouterLink>
  </section>
  <template v-else>
    <div class="tabs row">
      <button
        v-for="([label, hint], i) in tabs"
        :key="label"
        :title="hint"
        :aria-pressed="tab === i"
        @click="tab = i"
      >{{ label }}</button>
    </div>
    <template v-if="tab === 0">
      <div class="overview">
        <section class="panel">
          <div class="between">
            <h2>消息趋势</h2>
            <div class="row">
              <div class="legend row"><i></i>我发出<i></i>我收到</div>
              <div class="switch row">
                <button title="堆叠柱状图" :aria-pressed="!lines" @click="lines = false">
                  <ChartColumn /></button
                ><button title="折线图" :aria-pressed="lines" @click="lines = true">
                  <ChartSpline />
                </button>
              </div>
            </div>
          </div>
          <Trend :lines="lines" />
        </section>
        <section class="panel ranking">
          <div class="between">
            <h2>常聊联系人</h2>
            <button class="quiet" @click="tab = 1">查看全部<ChevronRight /></button>
          </div>
          <div class="ranks">
            <button class="rank" v-for="c in contacts.slice(0, 5)" :key="c.id" @click="detail(c)">
              <Avatar :id="c.id" :name="c.name" /><span>{{ c.name }}</span>
              <div class="track">
                <i
                  :style="{
                    width: (c.messages / Math.max(1, contacts[0]?.messages ?? 1)) * 100 + '%',
                  }"
                ></i>
              </div>
              <b>{{ fmt(c.messages) }}</b>
            </button>
            <p v-if="!contacts.length">暂无联系人统计。</p>
          </div>
        </section>
      </div>
      <Heatmap />
    </template>
    <template v-else-if="tab === 1">
      <div class="two">
        <section class="panel" v-for="(c, i) in compare" :key="i">
          <div class="row">
            <Avatar :id="c.id" :name="c.name" />
            <select v-model="compare[i]" :aria-label="'对比联系人 ' + (i + 1)">
              <option
                v-for="r in contacts"
                :key="r.id"
                :value="r"
                :disabled="r.id === compare[1 - i]?.id"
              >
                {{ r.name }}
              </option>
            </select>
          </div>
          <div class="compare">
            <div>
              聊天总数<b>{{ fmt(c.messages) }}</b>
            </div>
            <div>
              活跃天数<b>{{ c.activeDays }}</b>
            </div>
            <div>
              我的回复中位数<b>{{ c.replyMinutes ? c.replyMinutes + ' 分钟' : '—' }}</b>
            </div>
          </div>
          <div class="bar">
            <i :style="{ width: (c.mine / Math.max(1, c.messages)) * 100 + '%' }"></i>
          </div>
          <div class="between">
            <small>发出 {{ fmt(c.mine) }}</small
            ><small>收到 {{ fmt(c.messages - c.mine) }}</small>
          </div>
        </section>
      </div>
      <section class="panel">
        <h2>消息数排行</h2>
        <button class="rank" v-for="c in contacts" :key="c.id" @click="detail(c)">
          <Avatar :id="c.id" :name="c.name" /><span>{{ c.name }}</span>
          <div class="track">
            <i
              :style="{ width: (c.messages / Math.max(1, contacts[0]?.messages ?? 1)) * 100 + '%' }"
            ></i>
          </div>
          <b>{{ fmt(c.messages) }}</b>
        </button>
        <p v-if="!contacts.length">暂无联系人统计。</p>
      </section>
    </template>
    <div v-else-if="tab === 2" class="two">
      <section class="panel">
        <div class="between">
          <h2>视频分享主题</h2>
          <div class="legend row"><i></i>发出<i></i>收到</div>
        </div>
        <div v-for="t in stats.topics" :key="t.name">
          <div class="between">
            {{ t.name }}<small>{{ fmt(t.sent) }} / {{ fmt(t.received) }}</small>
          </div>
          <div class="bar" :style="{ width: ((t.sent + t.received) / topicMax) * 100 + '%' }">
            <i
              :style="{ width: (t.sent / Math.max(1, t.sent + t.received)) * 100 + '%' }"
            ></i>
          </div>
        </div>
        <p v-if="!stats.topics.length">暂无主题。配置模型后可重新建库归类。</p>
      </section>
      <section class="panel">
        <h2>常转发的作者</h2>
        <div class="chips">
          <span v-for="[s, n] in stats.authors" :key="s"
            >{{ s }} <small>{{ fmt(n) }} 次</small></span
          >
        </div>
        <p v-if="!stats.authors.length">暂无作者数据。</p>
      </section>
    </div>
    <div v-else-if="tab === 3" class="two">
      <section class="panel" v-for="(list, i) in [stats.words, stats.emoji]" :key="i">
        <h2>{{ i ? '常用表情' : '高频词' }}</h2>
        <div class="chips">
          <span v-for="[s, n] in list" :key="s"
            >{{ s }} <small>{{ fmt(n) }} 次</small></span
          >
        </div>
        <p v-if="!list.length">这个时间范围还没有相关记录。</p>
      </section>
    </div>
    <Profile v-else-if="tab === 4" />
    <Report v-else />
  </template>
  <footer v-if="info" class="between wrap">
    <span>
      知识库 · {{ fmt(info.vectors) }} 个片段
      <small v-if="app.busy && app.isIndexingTask">
        · 后台建库中（{{ app.task?.progress ?? 0 }}%），统计可正常浏览
      </small>
      <small v-else-if="app.readiness === 'imported'">· 尚未建立语义索引</small>
      <small v-else-if="app.readiness === 'partial'">· 索引未全部完成，可断点续跑</small>
    </span>
    <div class="row">
      <button
        v-if="!app.busy && (app.readiness === 'imported' || app.readiness === 'partial')"
        class="quiet"
        @click="app.start({ kind: 'build' })"
      >
        {{ app.readiness === 'imported' ? '开始建库' : '断点续跑' }}
      </button>
      <RouterLink to="/sync" class="row">管理数据<ArrowUpRight /></RouterLink>
    </div>
  </footer>
</template>
