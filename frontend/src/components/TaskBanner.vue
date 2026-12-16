<script setup lang="ts">
import { computed } from 'vue'
import { useRoute } from 'vue-router'
import {
  CheckCircle2,
  AlertTriangle,
  ChevronDown,
  ChevronUp,
  RotateCcw,
  X,
  ArrowUpRight,
} from '@lucide/vue'
import { fmt, useApp } from '../stores/app'

const app = useApp()
const route = useRoute()

const task = computed(() => app.task)

const title = computed(() => {
  if (!task.value) return ''
  if (task.value.status === 'done') return app.taskKind === 'profile' ? '个人画像已生成' : '本地记忆库已就绪'
  if (task.value.status === 'error') return '后台任务遇到问题'
  if (task.value.status === 'cancelled') return '后台任务已停止'
  if (app.taskKind === 'profile') return '正在生成个人画像'
  return '正在构建本地记忆库'
})

const stages = [
  { key: 'imported', label: '消息导入', capability: '浏览记录与统计' },
  { key: 'fts_ready', label: '关键词索引', capability: '关键词检索' },
  { key: 'embedding', label: '语义向量', capability: '已完成部分语义检索' },
  { key: 'ready', label: '全部就绪', capability: '完整问答与画像' },
] as const

const phaseOrder: Record<string, number> = {
  importing: 0,
  imported: 1,
  fts_ready: 2,
  embedding: 3,
  ready: 4,
}

const currentOrder = computed(() => phaseOrder[app.taskPhase ?? 'importing'] ?? 0)

function stageState(index: number) {
  const status = task.value?.status
  if (status === 'done') return 'done'
  if (index < currentOrder.value) return 'done'
  if (index === currentOrder.value && status === 'running') return 'active'
  return 'pending'
}

const canBrowseMemory = computed(
  () => app.isIndexingTask && (currentOrder.value >= 1 || (app.overview?.messages ?? 0) > 0),
)
const canSearchChat = computed(
  () => app.isIndexingTask && (currentOrder.value >= 2 || (app.overview?.vectors ?? 0) > 0),
)
const isResumable = computed(() => {
  const s = task.value?.status
  return (s === 'error' || s === 'cancelled') && !!app.lastTaskReq
})
const retryLabel = computed(() =>
  app.isIndexingTask && currentOrder.value >= 1 ? '断点续跑建库' : '重试任务',
)
</script>

<template>
  <section
    v-if="task"
    class="panel task-banner"
    :class="[task.status, { minimized: app.taskMinimized }]"
    :role="task.status === 'error' ? 'alert' : 'status'"
  >
    <div class="between wrap task-head">
      <div class="row wrap task-title">
        <CheckCircle2 v-if="task.status === 'done'" class="task-ok" />
        <AlertTriangle v-else-if="task.status === 'error' || task.status === 'cancelled'" class="task-warn" />
        <b>{{ title }}</b>
        <span class="task-step">{{ task.step }}</span>
        <strong v-if="app.busy" class="task-pct">{{ task.progress }}%</strong>
      </div>
      <div class="row task-actions">
        <button
          v-if="app.busy"
          class="icon"
          :title="app.taskMinimized ? '展开任务详情' : '收起为迷你条'"
          :aria-expanded="!app.taskMinimized"
          @click="app.taskMinimized = !app.taskMinimized"
        >
          <ChevronDown v-if="app.taskMinimized" />
          <ChevronUp v-else />
        </button>
        <button
          v-if="app.busy"
          :disabled="app.cancelling || !task.taskId"
          @click="app.cancel"
        >
          {{ app.cancelling ? '正在停止…' : '取消任务' }}
        </button>
        <template v-else>
          <button v-if="isResumable" class="primary" @click="app.retryTask">
            <RotateCcw />{{ retryLabel }}
          </button>
          <button class="icon" title="关闭任务提示" @click="app.dismissTask">
            <X />
          </button>
        </template>
      </div>
    </div>

    <template v-if="!app.taskMinimized">
      <progress v-if="app.busy" :value="task.progress" max="100" />

      <div
        v-if="
          app.busy &&
          (app.taskCounts.total || app.taskSpeed || app.taskRemaining)
        "
        class="task-metrics"
      >
        <div v-if="app.taskCounts.total">
          <small>已处理</small>
          <b>{{ fmt(app.taskCounts.done ?? 0) }} / {{ fmt(app.taskCounts.total) }} 个片段</b>
        </div>
        <div v-if="app.taskSpeed">
          <small>当前速度</small>
          <b>{{ app.taskSpeed }}</b>
        </div>
        <div v-if="app.taskRemaining">
          <small>预计剩余</small>
          <b>{{ app.taskRemaining }}</b>
        </div>
      </div>

      <ol v-if="app.isIndexingTask" class="task-stages" aria-label="记忆库分阶段可用进度">
        <li v-for="(s, i) in stages" :key="s.key" :class="stageState(i)">
          <span class="stage-name">{{ s.label }}</span>
          <small>{{ s.capability }}</small>
        </li>
      </ol>

      <div class="between wrap task-foot">
        <small v-if="task.hint" :class="{ error: task.status === 'error' }">{{ task.hint }}</small>
        <small v-else-if="app.busy && app.isIndexingTask">
          你可以继续浏览记忆库或提问，任务将在后台运行；已完成的片段会自动保存。
        </small>
        <small v-else-if="task.status === 'cancelled'">
          已完成的消息和索引已保存在本机，点击「{{ retryLabel }}」可从断点继续。
        </small>
        <small v-else-if="task.status === 'error'">
          已完成的数据不会丢失，排查网络或模型设置后可点击「{{ retryLabel }}」继续。
        </small>
        <small v-else>所有检索与统计数据已更新。</small>

        <div class="row wrap task-links">
          <RouterLink
            v-if="canBrowseMemory && !route.path.startsWith('/memory')"
            to="/memory"
            class="quiet-link"
          >
            浏览记忆库<ArrowUpRight />
          </RouterLink>
          <RouterLink
            v-if="canSearchChat && !route.path.startsWith('/chat')"
            to="/chat"
            class="quiet-link"
          >
            {{ app.busy ? '先去检索提问' : '开始智能对话' }}<ArrowUpRight />
          </RouterLink>
        </div>
      </div>
    </template>
  </section>
</template>
