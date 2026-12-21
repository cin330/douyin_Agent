<script setup lang="ts">
import { useArchiveNavigation } from '../stores/nav'
const goArchive=useArchiveNavigation()
import { computed, ref, watch } from 'vue'
import {
  CheckCircle2,
  Clock,
  Eye,
  GitCompareArrows,
  ListChecks,
  RotateCcw,
  Sparkles,
  Trash2,
  XCircle,
} from '@lucide/vue'
import {
  bridge,
  type DualYearComparison,
  type EpisodeItem,
  type MemoryItem,
  type MemoryItemStatus,
  type Original,
} from '../api/bridge'
import { failure, fmt, useApp } from '../stores/app'
import Overlay from './Overlay.vue'
import MarkdownStream from './MarkdownStream.vue'

const app = useApp()
const isExplicitEmpty = computed(
  () => app.activeConvIds !== undefined && app.activeConvIds.length === 0,
)

// 1. 承诺/约定/种草清单
const items = ref<MemoryItem[]>([])
const loadingItems = ref(false)
const extracting = ref(false)
const catFilter = ref('')
const statusFilter = ref('open')
const categoryLabels: Record<string, string> = {
  promise: '承诺',
  plan: '约定',
  wishlist: '种草',
  recommendation: '推荐',
}
const statusLabels: Record<string, string> = {
  open: '待处理',
  done: '已完成',
  dismissed: '已忽略',
}

async function loadItems() {
  if (isExplicitEmpty.value) {
    items.value = []
    return
  }
  loadingItems.value = true
  try {
    items.value = await bridge.listMemoryItems({
      convIds: app.activeConvIds ?? null,
      category: catFilter.value || undefined,
      status: statusFilter.value || undefined,
      limit: 80,
    })
  } catch (e) {
    app.toast(failure(e))
  } finally {
    loadingItems.value = false
  }
}

async function setStatus(item: MemoryItem, status: MemoryItemStatus) {
  try {
    await bridge.updateMemoryItemStatus(item.id, status)
    item.status = status
    if (statusFilter.value && statusFilter.value !== status) {
      items.value = items.value.filter((x) => x.id !== item.id)
    }
  } catch (e) {
    app.toast(failure(e))
  }
}

async function removeItem(id: string) {
  try {
    await bridge.deleteMemoryItem(id)
    items.value = items.value.filter((x) => x.id !== id)
  } catch (e) {
    app.toast(failure(e))
  }
}

async function runExtract(useLlm: boolean) {
  if (extracting.value) return
  extracting.value = true
  try {
    const added = await bridge.extractMemoryItems(useLlm)
    app.toast(added > 0 ? `新提取 ${added} 条承诺/约定记录` : '已完成扫描，没有新增条目')
    await Promise.all([loadItems(), loadEpisodes()])
  } catch (e) {
    app.toast(failure(e))
  } finally {
    extracting.value = false
  }
}

// 2. 事件摘要
const episodes = ref<EpisodeItem[]>([])
const loadingEpisodes = ref(false)
async function loadEpisodes() {
  if (isExplicitEmpty.value) {
    episodes.value = []
    return
  }
  loadingEpisodes.value = true
  try {
    episodes.value = await bridge.listEpisodes(app.year, {
      ...app.statsFilterOpts,
      limit: 30,
    })
  } catch (e) {
    app.toast(failure(e))
  } finally {
    loadingEpisodes.value = false
  }
}

// 3. 双年度对比
const availableYears = computed(() => app.overview?.years ?? [])
const yearA = ref<number>(0)
const yearB = ref<number>(0)
const comparison = ref<DualYearComparison | null>(null)
const loadingCompare = ref(false)

watch(
  availableYears,
  (ys) => {
    if (ys.length >= 2 && (!yearA.value || !yearB.value)) {
      yearB.value = ys[0]!
      yearA.value = ys[1]!
    } else if (ys.length === 1 && !yearA.value) {
      yearA.value = ys[0]!
      yearB.value = ys[0]!
    }
  },
  { immediate: true },
)

async function loadCompare() {
  if (isExplicitEmpty.value || !yearA.value || !yearB.value) {
    comparison.value = null
    return
  }
  loadingCompare.value = true
  try {
    comparison.value = await bridge.compareYears(yearA.value, yearB.value, {
      convIds: app.activeConvIds ?? null,
    })
  } catch (e) {
    app.toast(failure(e))
  } finally {
    loadingCompare.value = false
  }
}

function generateYearSnapshot(year: number) {
  if (app.busy) return
  void app.start({
    kind: 'profile',
    convIds: app.activeConvIds ?? null,
    year,
  })
}

// 原话抽屉
const drawerTitle = ref('')
const drawerMessages = ref<Original[]>([])
const drawerLoading = ref(false)
const drawerOpen = ref(false)

async function openOriginals(title: string, convId: string, startTs: number, endTs: number) {
  drawerTitle.value = title
  drawerMessages.value = []
  drawerOpen.value = true
  drawerLoading.value = true
  try {
    drawerMessages.value = await bridge.getPeriodMessages(startTs, endTs, {
      convIds: [convId],
      limit: 60,
    })
  } catch (e) {
    app.toast(failure(e))
  } finally {
    drawerLoading.value = false
  }
}

function formatDiff(n: number): string {
  if (n > 0) return `+${fmt(n)}`
  if (n < 0) return `-${fmt(Math.abs(n))}`
  return '0'
}

watch(
  () => [
    app.year,
    app.scopeMode,
    app.selectedConvIds.join(','),
    app.customSince,
    app.customUntil,
    catFilter.value,
    statusFilter.value,
  ],
  () => {
    void loadItems()
    void loadEpisodes()
  },
  { immediate: true },
)

watch(
  () => [yearA.value, yearB.value, app.scopeMode, app.selectedConvIds.join(',')],
  () => {
    void loadCompare()
  },
  { immediate: true },
)

watch(
  () => app.task?.status,
  (status) => {
    if (status === 'done') void loadCompare()
  },
)
</script>

<template>
  <div class="stack">
    <p v-if="isExplicitEmpty" class="panel">当前未选择对象，请先在上方切换「全员」或选择至少一位联系人。</p>

    <template v-else>
      <!-- 1. 承诺、约定与种草清单 -->
      <section class="panel stack">
        <div class="between wrap">
          <div class="row">
            <ListChecks />
            <div>
              <h3>承诺、约定与种草清单</h3>
              <small>建库时自动规则初筛，重复建库保留你的已完成/忽略状态；每条可直达原话。</small>
            </div>
          </div>
          <div class="row wrap">
            <button class="quiet" :disabled="extracting" @click="runExtract(false)">
              <RotateCcw />重新扫描
            </button>
            <button class="quiet" :disabled="extracting" @click="runExtract(true)">
              <Sparkles />AI 补充提炼
            </button>
          </div>
        </div>

        <div class="row wrap">
          <label class="row">
            <small>分类</small>
            <select v-model="catFilter" aria-label="清单分类筛选">
              <option value="">全部分类</option>
              <option value="promise">承诺</option>
              <option value="plan">约定</option>
              <option value="wishlist">种草</option>
              <option value="recommendation">推荐</option>
            </select>
          </label>
          <label class="row">
            <small>状态</small>
            <select v-model="statusFilter" aria-label="清单状态筛选">
              <option value="open">待处理</option>
              <option value="done">已完成</option>
              <option value="dismissed">已忽略</option>
              <option value="">全部状态</option>
            </select>
          </label>
        </div>

        <p v-if="loadingItems"><small>正在加载清单…</small></p>
        <p v-else-if="!items.length"><small>当前筛选下暂无条目。</small></p>
        <div v-else class="stack">
          <article v-for="it in items" :key="it.id" class="timeline-item stack">
            <div class="between wrap">
              <div class="row wrap">
                <span class="chip">{{ categoryLabels[it.category] ?? it.category }}</span>
                <strong>{{ it.contactName }}</strong>
                <small>{{ it.time }} · {{ statusLabels[it.status] ?? it.status }}</small>
              </div>
              <div class="row wrap">
                <button
                  class="quiet"
                  @click="openOriginals(`${it.contactName} · ${it.time}`, it.convId, it.ts - 1800, it.ts + 1800)"
                >
                  <Eye />看原话
                </button>
                <button
                  v-if="it.status !== 'done'"
                  class="quiet"
                  @click="setStatus(it, 'done')"
                >
                  <CheckCircle2 />完成
                </button>
                <button
                  v-if="it.status !== 'dismissed'"
                  class="quiet"
                  @click="setStatus(it, 'dismissed')"
                >
                  <XCircle />忽略
                </button>
                <button
                  v-if="it.status !== 'open'"
                  class="quiet"
                  @click="setStatus(it, 'open')"
                >
                  <RotateCcw />恢复
                </button>
                <button class="quiet" title="删除" @click="removeItem(it.id)">
                  <Trash2 />
                </button>
              </div>
            </div>
            <p>{{ it.summary }}</p>
            <button class="quiet" v-if="it.quoteMsgId" @click="goArchive(it.convId,it.quoteMsgId)">在档案中查看</button>
            <small v-if="it.quoteText && it.quoteText !== it.summary">原话：{{ it.quoteText }}</small>
          </article>
        </div>
      </section>

      <!-- 2. 事件摘要 -->
      <section class="panel stack">
        <div class="row">
          <Clock />
          <div>
            <h3>事件摘要</h3>
            <small>按连续对话自动聚类，点击任意事件即可回溯对应时间段完整原话。</small>
          </div>
        </div>
        <p v-if="loadingEpisodes"><small>正在整理事件摘要…</small></p>
        <p v-else-if="!episodes.length"><small>当前范围暂无事件摘要，可点击上方「重新扫描」生成。</small></p>
        <div v-else class="grid two">
          <article v-for="ep in episodes" :key="ep.id" class="timeline-item stack">
            <div class="between wrap">
              <strong>{{ ep.title }}</strong>
              <small>{{ ep.contactName }} · {{ ep.msgCount }} 条</small>
            </div>
            <p><small>{{ ep.summary }}</small></p>
            <div class="between wrap">
              <small>{{ ep.startTime }} ~ {{ ep.endTime }}</small>
              <button
                class="quiet"
                @click="openOriginals(ep.title, ep.convId, ep.startTs, ep.endTs)"
              >
                <Eye />展开原话
              </button>
            </div>
          </article>
        </div>
      </section>

      <!-- 3. 双年度变化报告 -->
      <section class="panel stack">
        <div class="between wrap">
          <div class="row">
            <GitCompareArrows />
            <div>
              <h3>双年度变化报告</h3>
              <small>同一范围下并列对比两个年份的精确统计差值、代表原话与心象快照。</small>
            </div>
          </div>
          <div v-if="availableYears.length" class="row wrap">
            <select v-model.number="yearA" aria-label="对比年份 A">
              <option v-for="y in availableYears" :key="'a-' + y" :value="y">{{ y }} 年</option>
            </select>
            <span>对比</span>
            <select v-model.number="yearB" aria-label="对比年份 B">
              <option v-for="y in availableYears" :key="'b-' + y" :value="y">{{ y }} 年</option>
            </select>
          </div>
        </div>

        <p v-if="loadingCompare"><small>正在计算双年度差值…</small></p>
        <template v-else-if="comparison">
          <div class="grid three">
            <div class="stat-box stack">
              <small>消息总量变化</small>
              <strong>{{ fmt(comparison.statsA.messages) }} → {{ fmt(comparison.statsB.messages) }}</strong>
              <small>
                差值 {{ formatDiff(comparison.delta.messagesDiff) }}
                <template v-if="comparison.delta.messagesPct != null">
                  （{{ comparison.delta.messagesPct >= 0 ? '+' : '' }}{{ comparison.delta.messagesPct }}%）
                </template>
              </small>
            </div>
            <div class="stat-box stack">
              <small>活跃天数变化</small>
              <strong>{{ fmt(comparison.statsA.activeDays) }} → {{ fmt(comparison.statsB.activeDays) }} 天</strong>
              <small>差值 {{ formatDiff(comparison.delta.activeDaysDiff) }} 天</small>
            </div>
            <div class="stat-box stack">
              <small>分享视频 & 深夜占比</small>
              <strong>{{ fmt(comparison.statsA.shares) }} → {{ fmt(comparison.statsB.shares) }} 次</strong>
              <small>
                深夜占比 {{ (comparison.statsA.lateNightRatio * 100).toFixed(1) }}% →
                {{ (comparison.statsB.lateNightRatio * 100).toFixed(1) }}%
              </small>
            </div>
          </div>

          <div v-if="comparison.missingProfileYears.length" class="timeline-item between wrap">
            <small>
              {{ comparison.missingProfileYears.map((y) => y + ' 年').join('、') }} 尚未生成该范围的心象快照；需你确认后才会调用模型生成。
            </small>
            <div class="row wrap">
              <button
                v-for="y in comparison.missingProfileYears"
                :key="'gen-' + y"
                class="quiet"
                :disabled="app.busy"
                @click="generateYearSnapshot(y)"
              >
                <Sparkles />确认生成 {{ y }} 年心象
              </button>
            </div>
          </div>

          <div class="grid two">
            <div class="timeline-item stack">
              <strong>{{ comparison.yearA }} 年概览与代表原话</strong>
              <MarkdownStream
                v-if="comparison.profileA"
                class="profile-excerpt"
                :text="comparison.profileA.contentMd"
              />
              <small v-else>暂无 {{ comparison.yearA }} 年心象快照</small>
              <div v-for="h in comparison.highlightsA" :key="'ha-' + h.ts + h.convId" class="between wrap">
                <small>{{ h.time }} · {{ h.sender }}：{{ h.text }}</small>
                <button
                  class="quiet"
                  @click="openOriginals(`${h.contactName} · ${h.time}`, h.convId, h.ts - 1800, h.ts + 1800)"
                >
                  看上下文
                </button>
              </div>
            </div>
            <div class="timeline-item stack">
              <strong>{{ comparison.yearB }} 年概览与代表原话</strong>
              <MarkdownStream
                v-if="comparison.profileB"
                class="profile-excerpt"
                :text="comparison.profileB.contentMd"
              />
              <small v-else>暂无 {{ comparison.yearB }} 年心象快照</small>
              <div v-for="h in comparison.highlightsB" :key="'hb-' + h.ts + h.convId" class="between wrap">
                <small>{{ h.time }} · {{ h.sender }}：{{ h.text }}</small>
                <button
                  class="quiet"
                  @click="openOriginals(`${h.contactName} · ${h.time}`, h.convId, h.ts - 1800, h.ts + 1800)"
                >
                  看上下文
                </button>
              </div>
            </div>
          </div>
        </template>
      </section>
    </template>
  </div>

  <Overlay v-if="drawerOpen" :title="drawerTitle" @close="drawerOpen = false">
    <p v-if="drawerLoading"><small>正在读取原话…</small></p>
    <p v-else-if="!drawerMessages.length"><small>该时间段暂无消息记录。</small></p>
    <div v-else class="stack">
      <div
        v-for="(m, idx) in drawerMessages"
        :key="idx"
        class="timeline-item stack"
        :class="{ mine: m.mine }"
      >
        <div class="between">
          <strong>{{ m.sender }}</strong>
          <small>{{ m.time }}</small>
        </div>
        <p>{{ m.text }}</p>
        <button class="quiet" v-if="m.convId && m.msgId" @click="goArchive(m.convId,m.msgId)">在档案中查看</button>
      </div>
    </div>
  </Overlay>
</template>

<style scoped>
.timeline-item {
  padding: 12px 14px;
  border-radius: 12px;
  border: 1px solid var(--border, rgba(128, 128, 128, 0.2));
  background: var(--surface-subtle, rgba(128, 128, 128, 0.04));
}
.stat-box {
  padding: 12px 14px;
  border-radius: 12px;
  border: 1px solid var(--border, rgba(128, 128, 128, 0.2));
}
.chip {
  font-size: 12px;
  padding: 2px 8px;
  border-radius: 999px;
  background: var(--accent-soft, rgba(185, 35, 96, 0.12));
}
</style>
