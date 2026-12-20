<script setup lang="ts">
import {archive} from '../api/bridge'
async function excludeContact(id:string){
 try{await archive.exclude(id,true);app.toast('已从全员统计与年度报告中排除，可在隐私与数据中恢复');await app.refresh()}
 catch(e){app.toast(String(e))}
}
import { computed, defineAsyncComponent, onUnmounted, ref, watch } from 'vue'
import {
  CalendarDays,
  ChevronDown,
  ChevronRight,
  RefreshCw,
  MessagesSquare,
  Globe,
  Users,
  User,
  CalendarCheck,
  Video,
  Database,
  ArrowUpRight,
  BookmarkPlus,
  Trash2,
  SlidersHorizontal,
} from '@lucide/vue'
import { useApp, fmt, failure, formatReplyDuration } from '../stores/app'
import {
  bridge,
  onDailyMemoryOpen,
  type AvailableContact,
  type ContactGroup,
  type PersonRecord,
  type Rank,
  type ScopeMode,
} from '../api/bridge'
import Heatmap from '../components/Heatmap.vue'
import Avatar from '../components/Avatar.vue'
import Overlay from '../components/Overlay.vue'
import Trend from '../components/Trend.vue'
import DotNumber from '../components/DotNumber.vue'
import MemoryTabs from '../components/MemoryTabs.vue'
import ViewSwitch from '../components/ViewSwitch.vue'
import RichEmojiText from '../components/RichEmojiText.vue'
import DouyinRitualsCard from '../components/DouyinRitualsCard.vue'
import { useArchiveNavigation } from '../stores/nav'
const InteractionInsights = defineAsyncComponent(
  () => import('../components/InteractionInsights.vue'),
)
const Profile = defineAsyncComponent(() => import('../components/Profile.vue'))
const Report = defineAsyncComponent(() => import('../components/Report.vue'))
const MemoryTimeline = defineAsyncComponent(() => import('../components/MemoryTimeline.vue'))
const app = useApp()
const goArchive = useArchiveNavigation()
const tabs = [
  ['聊天概览', '查看消息趋势和活跃时段'],
  ['羁绊', '对比与不同联系人的互动'],
  ['互动分析', '视频共鸣、关系生命周期、本地火花与那年今日'],
  ['同频', '查看分享视频的主题和作者'],
  ['表达方式', '查看常用词和表情'],
  ['心象', '生成和编辑个人画像'],
  ['拾光', '预览和导出年度报告与年度故事'],
  ['清单与对比', '承诺约定、事件摘要与双年度变化对比'],
] as const
const tab = ref(0)
const stats = computed(() => app.stats)
const info = computed(() => app.overview)

// 统计就绪后才懒加载圈子与跨平台人物列表并监听每日记忆托盘提醒，保持首屏只读降级边界
let unlistenDaily: (() => void) | undefined
let dailyHooked = false
let unmounted = false
watch(
  () => stats.value?.totals.messages,
  (n) => {
    if (!n) return
    void app.loadContactGroups()
    void app.loadPersons()
    if (!dailyHooked) {
      dailyHooked = true
      void onDailyMemoryOpen((payload) => {
        app.pendingReminderTarget = payload
        tab.value = 2
      }).then((fn) => {
        if (unmounted) fn()
        else unlistenDaily = fn
      })
      void bridge
        .takePendingDailyReminder()
        .then((pending) => {
          if (!unmounted && pending) {
            app.pendingReminderTarget = pending
            tab.value = 2
          }
        })
        .catch(() => {})
    }
  },
  { immediate: true },
)
watch(
  () => app.pendingReminderTarget,
  (target) => {
    if (target) tab.value = 2
  },
)
onUnmounted(() => {
  unmounted = true
  unlistenDaily?.()
})

const available = computed(() => app.availableContacts)
const duplicateNames = computed(() => {
  const counts = new Map<string, number>()
  for (const c of available.value) counts.set(c.name, (counts.get(c.name) ?? 0) + 1)
  return new Set([...counts.entries()].filter(([, n]) => n > 1).map(([name]) => name))
})
function platformBadge(platform?: string): string {
  switch ((platform || '').toLowerCase()) {
    case 'wechat':
      return '微信'
    case 'qq':
      return 'QQ'
    case 'telegram':
      return 'Telegram'
    case 'douyin':
      return '抖音'
    default:
      return ''
  }
}

function displayContactName(c: AvailableContact): string {
  const tag = c.isGroup ? ' · 群' : ''
  const plat = c.platform && c.platform !== 'douyin' ? ` [${platformBadge(c.platform)}]` : ''
  if (duplicateNames.value.has(c.name)) {
    const shortId = c.id.length > 8 ? c.id.slice(-6) : c.id
    return `${c.name}${plat} (#${shortId}${tag})`
  }
  return `${c.name}${plat}${tag}`
}

const personModalOpen = ref(false)
const personName = ref('')
const personNote = ref('')
const personDraftIds = ref<string[]>([])
const editingPersonId = ref<string | undefined>()
const savingPerson = ref(false)

function openPersonModal(person?: PersonRecord) {
  void app.loadPersons()
  if (person) {
    editingPersonId.value = person.id
    personName.value = person.name
    personNote.value = person.note
    personDraftIds.value = [...person.convIds]
  } else {
    editingPersonId.value = undefined
    personName.value = ''
    personNote.value = ''
    personDraftIds.value = [...app.selectedConvIds]
  }
  personModalOpen.value = true
}

function togglePersonConv(id: string) {
  if (personDraftIds.value.includes(id)) {
    personDraftIds.value = personDraftIds.value.filter((x) => x !== id)
  } else {
    personDraftIds.value = [...personDraftIds.value, id]
  }
}

async function savePersonAndSelect() {
  if (!personName.value.trim() || !personDraftIds.value.length || savingPerson.value) return
  savingPerson.value = true
  try {
    const saved = await app.savePerson(personName.value.trim(), [...personDraftIds.value], {
      id: editingPersonId.value,
      note: personNote.value.trim(),
    })
    app.toast(`已合并跨平台人物「${saved.name}」`)
    personModalOpen.value = false
    await app.setScope('single', saved.convIds, saved.id)
  } catch (e) {
    app.toast(failure(e))
  } finally {
    savingPerson.value = false
  }
}

async function splitPerson(p: PersonRecord) {
  try {
    await app.deletePerson(p.id)
    app.toast(`已拆分人物「${p.name}」（原平台记录完整保留）`)
  } catch (e) {
    app.toast(failure(e))
  }
}

const singleSearch = ref('')
const filteredSingleContacts = computed(() => {
  const q = singleSearch.value.trim().toLowerCase()
  if (!q) return available.value
  return available.value.filter(
    (c) => c.name.toLowerCase().includes(q) || c.id.toLowerCase().includes(q),
  )
})

const multiModalOpen = ref(false)
const multiSearch = ref('')
const multiDraftIds = ref<string[]>([])
const groupName = ref('')
const editingGroupId = ref<string | undefined>()
const savingGroup = ref(false)
const filteredMultiContacts = computed(() => {
  const q = multiSearch.value.trim().toLowerCase()
  if (!q) return available.value
  return available.value.filter(
    (c) => c.name.toLowerCase().includes(q) || c.id.toLowerCase().includes(q),
  )
})

const customRangeOpen = ref(false)
const sinceDate = ref('')
const untilDate = ref('')

function openMultiModal(group?: ContactGroup) {
  void app.loadContactGroups()
  multiSearch.value = ''
  if (group) {
    editingGroupId.value = group.id
    groupName.value = group.name
    multiDraftIds.value = [...group.convIds]
  } else {
    editingGroupId.value = undefined
    groupName.value = ''
    multiDraftIds.value = [...app.selectedConvIds]
  }
  multiModalOpen.value = true
}

function toggleDraftMember(id: string) {
  if (multiDraftIds.value.includes(id)) {
    multiDraftIds.value = multiDraftIds.value.filter((x) => x !== id)
  } else {
    multiDraftIds.value = [...multiDraftIds.value, id]
  }
}

async function applyMultiSelection() {
  multiModalOpen.value = false
  await app.setScope('multi', [...multiDraftIds.value])
}

async function saveGroupAndApply() {
  if (!groupName.value.trim() || !multiDraftIds.value.length || savingGroup.value) return
  savingGroup.value = true
  try {
    const saved = await app.saveContactGroup(
      groupName.value.trim(),
      [...multiDraftIds.value],
      editingGroupId.value,
    )
    app.toast(`圈子「${saved.name}」已保存`)
    multiModalOpen.value = false
    await app.setScope('multi', saved.convIds)
  } catch (e) {
    app.toast(failure(e))
  } finally {
    savingGroup.value = false
  }
}

async function removeGroup(g: ContactGroup) {
  try {
    await app.deleteContactGroup(g.id)
    app.toast(`已删除圈子「${g.name}」`)
  } catch (e) {
    app.toast(failure(e))
  }
}

async function switchMode(mode: ScopeMode) {
  if (mode === app.scopeMode) return
  if (mode === 'multi') void app.loadContactGroups()
  await app.setScope(mode)
}

async function pickSingleContact(val: string) {
  if (val.startsWith('__person__:')) {
    const pid = val.slice('__person__:'.length)
    await app.selectPerson(pid)
    return
  }
  await app.setScope('single', val ? [val] : [], null)
}

const singleSelectValue = computed(() =>
  app.activePersonId ? `__person__:${app.activePersonId}` : (app.selectedConvIds[0] ?? ''),
)

async function applyCustomDates() {
  const s = sinceDate.value
    ? Math.floor(new Date(`${sinceDate.value}T00:00:00`).getTime() / 1000)
    : null
  const u = untilDate.value
    ? Math.floor(new Date(`${untilDate.value}T23:59:59`).getTime() / 1000)
    : null
  if (s != null && u != null && s > u) {
    app.toast('开始日期不能晚于结束日期')
    return
  }
  await app.setCustomRange(s, u)
}

async function clearCustomDates() {
  sinceDate.value = ''
  untilDate.value = ''
  customRangeOpen.value = false
  await app.setCustomRange(null, null)
}

const isExplicitEmpty = computed(
  () => app.activeConvIds !== undefined && app.activeConvIds.length === 0,
)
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
          ? new Date(o.builtAt * 1000).toLocaleDateString('zh-CN', {
              month: '2-digit',
              day: '2-digit',
            })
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
const singleBilateral = computed<Rank | null>(() => {
  if (app.scopeMode !== 'single' || !contacts.value.length) return null
  if (contacts.value.length === 1) {
    const c = contacts.value[0]!
    return c.isGroup ? null : c
  }
  // 跨平台人物合并视图：将同一人的多个非群聊平台会话聚合为单人双边指标
  if (!app.activePerson) return null
  const nonGroup = contacts.value.filter((c) => !c.isGroup)
  if (!nonGroup.length) return null
  const messages = nonGroup.reduce((s, c) => s + c.messages, 0)
  const mine = nonGroup.reduce((s, c) => s + c.mine, 0)
  const charsMine = nonGroup.reduce((s, c) => s + (c.charsMine ?? 0), 0)
  const charsTheirs = nonGroup.reduce((s, c) => s + (c.charsTheirs ?? 0), 0)
  const myStarts = nonGroup.reduce((s, c) => s + (c.myStarts ?? 0), 0)
  const theirStarts = nonGroup.reduce((s, c) => s + (c.theirStarts ?? 0), 0)
  const sharesSent = nonGroup.reduce((s, c) => s + (c.sharesSent ?? 0), 0)
  const sharesReceived = nonGroup.reduce((s, c) => s + (c.sharesReceived ?? 0), 0)
  const longestStreak = Math.max(...nonGroup.map((c) => c.longestStreak ?? 0))
  const myMedians = nonGroup
    .map((c) => c.myReplyMedianSecs)
    .filter((v): v is number => v != null)
  const theirMedians = nonGroup
    .map((c) => c.theirReplyMedianSecs)
    .filter((v): v is number => v != null)
  return {
    id: app.activePerson.id,
    name: app.activePerson.name,
    messages,
    mine,
    activeDays: stats.value?.totals.activeDays ?? nonGroup[0]!.activeDays,
    replyMinutes: nonGroup[0]!.replyMinutes,
    isGroup: false,
    charsMine,
    charsTheirs,
    myStarts,
    theirStarts,
    myReplyMedianSecs: myMedians.length
      ? Math.round(myMedians.reduce((a, b) => a + b, 0) / myMedians.length)
      : null,
    theirReplyMedianSecs: theirMedians.length
      ? Math.round(theirMedians.reduce((a, b) => a + b, 0) / theirMedians.length)
      : null,
    sharesSent,
    sharesReceived,
    longestStreak,
  }
})
const compare = ref<Rank[]>([])
watch(contacts, (rows) => (compare.value = rows.slice(0, 2)), { immediate: true })
function detail(c: Rank) {
  compare.value = [c, ...contacts.value.filter((r) => r.id !== c.id).slice(0, 1)]
  tab.value = 1
}
function focusContact(id: string) {
  void app.setScope('single', [id])
  tab.value = 0
}
function formatContactReply(c: Rank): string {
  if (c.myReplyMedianSecs !== undefined) return formatReplyDuration(c.myReplyMedianSecs)
  return c.replyMinutes ? `${c.replyMinutes} 分钟` : '暂无数据'
}
const topicMax = computed(() =>
  Math.max(1, ...(stats.value?.topics ?? []).map((t) => t.sent + t.received)),
)
const commonShares = computed(() => stats.value?.commonShares ?? [])
</script>
<template>
  <header class="between wrap">
    <div class="row memory-title wrap">
      <h1>记忆空间</h1>
      <div
        v-if="info?.messages && tab !== 6"
        class="scope-switch row"
        role="group"
        aria-label="统计范围"
      >
        <button :aria-pressed="app.scopeMode === 'all'" @click="switchMode('all')">
          <Globe />全员
        </button>
        <button :aria-pressed="app.scopeMode === 'single'" @click="switchMode('single')">
          <User />单人
        </button>
        <button :aria-pressed="app.scopeMode === 'multi'" @click="switchMode('multi')">
          <Users />多人
        </button>
      </div>
    </div>
    <div class="row wrap">
      <label class="picker row"
        ><CalendarDays />{{
          app.hasCustomDateRange && tab !== 6
            ? '自定义日期'
            : app.year && (!app.error || stats)
              ? app.year + ' 年'
              : '全部年份'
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
      <button
        v-if="info?.messages && tab !== 6"
        class="range-toggle"
        :aria-pressed="customRangeOpen || app.hasCustomDateRange"
        @click="customRangeOpen = !customRangeOpen"
      >
        <SlidersHorizontal />日期区间
      </button>
      <RouterLink to="/sync" class="button primary"><RefreshCw />同步数据</RouterLink>
    </div>
  </header>

  <section
    v-if="
      info?.messages &&
      tab !== 6 &&
      (app.scopeMode !== 'all' || customRangeOpen || app.hasCustomDateRange)
    "
    class="panel scope-bar stack"
  >
    <div class="between wrap">
      <small class="scope-badge">当前视图：{{ app.scopeLabel }}</small>
      <div v-if="app.scopeMode === 'single'" class="row wrap scope-single-controls">
        <input
          type="search"
          v-model="singleSearch"
          placeholder="搜索联系人"
          aria-label="搜索单人联系人"
          class="scope-search"
        />
        <select
          aria-label="选择单人联系人"
          :value="singleSelectValue"
          @change="pickSingleContact(($event.target as HTMLSelectElement).value)"
        >
          <option value="">请选择联系人…</option>
          <optgroup v-if="app.persons.length" label="已合并跨平台人物">
            <option v-for="p in app.persons" :key="p.id" :value="'__person__:' + p.id">
              {{ p.name }}（{{
                p.conversations.map((c) => platformBadge(c.platform) || c.platform).join(' + ')
              }}）
            </option>
          </optgroup>
          <optgroup label="平台会话">
            <option v-for="c in filteredSingleContacts" :key="c.id" :value="c.id">
              {{ displayContactName(c) }} · {{ fmt(c.messages) }} 条
            </option>
          </optgroup>
        </select>
        <button class="quiet" @click="openPersonModal()">
          <BookmarkPlus />合并跨平台人物
        </button>
      </div>

      <div v-else-if="app.scopeMode === 'multi'" class="row wrap">
        <button @click="openMultiModal()">
          <BookmarkPlus />{{
            app.selectedConvIds.length
              ? `已选 ${app.selectedConvIds.length} 人 · 调整/存圈子`
              : '选择圈子成员'
          }}
        </button>
      </div>
    </div>

    <div v-if="app.scopeMode === 'single' && app.persons.length" class="row wrap group-chips">
      <small>跨平台人物：</small>
      <div v-for="p in app.persons" :key="p.id" class="group-chip row">
        <button
          class="quiet"
          :aria-pressed="app.activePersonId === p.id"
          @click="app.selectPerson(p.id)"
        >
          {{ p.name }}（{{ p.convIds.length }}）
        </button>
        <button class="icon" title="编辑人物关联会话" @click="openPersonModal(p)">
          <SlidersHorizontal />
        </button>
        <button class="icon" title="拆分人物（保留原会话）" @click="splitPerson(p)">
          <Trash2 />
        </button>
      </div>
    </div>

    <div v-if="app.scopeMode === 'multi' && app.contactGroups.length" class="row wrap group-chips">
      <small>圈子预设：</small>
      <div v-for="g in app.contactGroups" :key="g.id" class="group-chip row">
        <button class="quiet" @click="app.setScope('multi', g.convIds)">
          {{ g.name }}（{{ g.convIds.length }}）
        </button>
        <button class="icon" title="编辑圈子" @click="openMultiModal(g)">
          <SlidersHorizontal />
        </button>
        <button class="icon" title="删除圈子" @click="removeGroup(g)">
          <Trash2 />
        </button>
      </div>
    </div>

    <div v-if="customRangeOpen" class="row wrap custom-range">
      <label class="row">
        <small>起始</small>
        <input type="date" v-model="sinceDate" aria-label="起始日期" />
      </label>
      <label class="row">
        <small>截止</small>
        <input type="date" v-model="untilDate" aria-label="截止日期" />
      </label>
      <button class="primary" @click="applyCustomDates">应用区间</button>
      <button v-if="app.hasCustomDateRange" class="quiet" @click="clearCustomDates">
        清除区间
      </button>
    </div>
  </section>

  <template v-if="info?.messages && tab !== 6">
    <section class="hero" :aria-label="app.scopeLabel">
      <div v-for="[label, icon, n] in totals" :key="label" class="metric">
        <span class="row"><component :is="icon" />{{ label }}</span>
        <DotNumber v-if="typeof n === 'number'" :value="n" />
        <strong v-else>{{ n ?? '—' }}</strong>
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
  <section v-else-if="isExplicitEmpty" class="panel empty">
    <Users />
    <h2>尚未选择聊天对象</h2>
    <p>请在上方选择一位联系人或一组圈子成员，即可查看对应范围的统计、原话与心象。</p>
    <div class="row">
      <button v-if="app.scopeMode === 'multi'" class="primary" @click="openMultiModal()">
        选择圈子成员
      </button>
      <button class="quiet" @click="switchMode('all')">回到全员视图</button>
    </div>
  </section>
  <section
    v-else-if="!stats || (!stats.totals.messages && (tab !== 6 || !info?.messages))"
    class="panel empty"
  >
    <Database />
    <h2>{{ info?.messages ? '当前筛选范围暂无聊天记录' : '这里还没有聊天记录' }}</h2>
    <p>
      {{
        info?.messages
          ? '可以切换年份、日期区间或聊天对象后重新查看。'
          : '同步抖音私信，或导入 ChatLab 文件，开始整理你的记忆。'
      }}
    </p>
    <div class="row">
      <button
        v-if="info?.messages"
        @click="
          app.setScope('all');
          app.load(null)
        "
      >
        查看全员全部年份
      </button>
      <RouterLink v-else class="button primary" to="/sync">记忆同步</RouterLink>
    </div>
  </section>
  <template v-else>
    <MemoryTabs v-model="tab" :tabs="tabs" />
    <ViewSwitch :view-key="tab" class="tab-content">
      <template v-if="tab === 0">
        <section v-if="singleBilateral" class="panel bilateral-panel stack">
          <div class="between wrap">
            <div class="row">
              <Avatar
                :id="singleBilateral.id"
                :name="singleBilateral.name"
                :sha="singleBilateral.avatarSha"
              />
              <div>
                <h2 class="row">
                  我和 {{ app.displayName(singleBilateral.name, singleBilateral.id) }} · 双边互动
                  <span
                    v-if="singleBilateral.gender"
                    class="gender-badge"
                    :class="singleBilateral.gender"
                  >
                    {{ singleBilateral.gender === 'male' ? '♂ 男' : '♀ 女' }}
                  </span>
                </h2>
                <small>
                  <template v-if="app.activePerson">
                    跨平台合并单人视图（{{
                      app.activePerson.conversations
                        .map((c) => platformBadge(c.platform) || c.platform)
                        .join(' / ')
                    }}）
                  </template>
                  <template v-else>一对一私信精确统计</template>
                  · 最长连续聊天 {{ singleBilateral.longestStreak ?? 0 }} 天
                </small>
              </div>
            </div>
            <RouterLink to="/chat" class="quiet-link"
              >去栖语 AI 聊这段关系<ArrowUpRight
            /></RouterLink>
          </div>

          <div class="bilateral-grid">
            <div class="bilateral-item">
              <small>消息占比</small>
              <div class="bar">
                <i
                  :style="{
                    width:
                      (singleBilateral.mine / Math.max(1, singleBilateral.messages)) * 100 + '%',
                  }"
                ></i>
              </div>
              <div class="between">
                <small>我 {{ fmt(singleBilateral.mine) }}</small>
                <small>TA {{ fmt(singleBilateral.messages - singleBilateral.mine) }}</small>
              </div>
            </div>
            <div class="bilateral-item">
              <small>文字字数占比</small>
              <div class="bar">
                <i
                  :style="{
                    width:
                      ((singleBilateral.charsMine ?? 0) /
                        Math.max(
                          1,
                          (singleBilateral.charsMine ?? 0) + (singleBilateral.charsTheirs ?? 0),
                        )) *
                        100 +
                      '%',
                  }"
                ></i>
              </div>
              <div class="between">
                <small>我 {{ fmt(singleBilateral.charsMine ?? 0) }} 字</small>
                <small>TA {{ fmt(singleBilateral.charsTheirs ?? 0) }} 字</small>
              </div>
            </div>
            <div class="bilateral-item">
              <small>主动发起对话</small>
              <b
                >我 {{ fmt(singleBilateral.myStarts ?? 0) }} 次 / TA
                {{ fmt(singleBilateral.theirStarts ?? 0) }} 次</b
              >
            </div>
            <div class="bilateral-item">
              <small>回复速度中位数</small>
              <b
                >我 {{ formatReplyDuration(singleBilateral.myReplyMedianSecs) }} / TA
                {{ formatReplyDuration(singleBilateral.theirReplyMedianSecs) }}</b
              >
            </div>
            <div class="bilateral-item">
              <small>视频互相分享</small>
              <b
                >我发 {{ fmt(singleBilateral.sharesSent ?? 0) }} / TA发
                {{ fmt(singleBilateral.sharesReceived ?? 0) }}</b
              >
            </div>
          </div>

          <div v-if="commonShares.length" class="stack">
            <h3>双方共同分享过的视频（{{ commonShares.length }}）</h3>
            <div class="chips">
              <span v-for="v in commonShares.slice(0, 8)" :key="v.itemId">
                {{ v.title || v.itemId }}
                <small
                  >我 {{ v.countMine }} / TA {{ v.countTheirs
                  }}{{ v.topic ? ' · ' + v.topic : '' }}</small
                >
              </span>
            </div>
          </div>
        </section>

        <div class="overview">
          <div class="charts">
            <Trend :rows="stats.monthly" />
          </div>
          <section class="panel ranking">
            <div class="between">
              <h2>{{ app.scopeMode === 'multi' ? '圈内成员排行' : '常聊联系人' }}</h2>
              <button class="quiet" @click="tab = 1">查看全部<ChevronRight /></button>
            </div>
            <div class="ranks">
              <button
                class="rank"
                v-for="(c, i) in contacts.slice(0, 6)"
                :key="c.id"
                @click="focusContact(c.id)"
              >
                <small>0{{ i + 1 }}</small>
                <Avatar :id="c.id" :name="c.name" /><span class="contact-name">{{ c.name }}</span>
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
                我的回复中位数<b>{{ formatContactReply(c) }}</b>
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
          <h2>{{ app.scopeMode === 'multi' ? '圈子成员互动对比榜' : '消息数排行' }}</h2>
          <div class="row" v-for="c in contacts" :key="c.id"><button class="rank" style="flex:1" @click="detail(c)">
            <Avatar :id="c.id" :name="c.name" :sha="c.avatarSha" /><span>{{ app.displayName(c.name, c.id, c.isGroup) }}<em v-if="c.gender" class="gender-badge" :class="c.gender">{{ c.gender === 'male' ? '♂' : '♀' }}</em></span>
            <div class="track">
              <i
                :style="{ width: (c.messages / Math.max(1, contacts[0]?.messages ?? 1)) * 100 + '%' }"
              ></i>
            </div>
            <b>{{ fmt(c.messages) }}</b>
          </button>
          <button class="quiet" v-if="app.scopeMode==='all'" @click="excludeContact(c.id)" title="从全员统计与年度报告中排除">排除</button></div>
          <p v-if="!contacts.length">暂无联系人统计。</p>
        </section>
        <DouyinRitualsCard />
      </template>
      <InteractionInsights v-else-if="tab === 2" />
      <div v-else-if="tab === 3" class="two">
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
      <div v-else-if="tab === 4" class="two">
        <section class="panel">
          <h2>高频词</h2>
          <div class="chips">
            <button
              v-for="[s, n] in stats.words"
              :key="s"
              type="button"
              class="emoji-chip-btn"
              title="点击前往聊天档案检索该词原话"
              @click="goArchive(app.activeConvIds?.length === 1 ? app.activeConvIds[0] : undefined, undefined, undefined, undefined, s)"
            >
              <span>{{ s }}</span>
              <small>{{ fmt(n) }} 次</small>
            </button>
          </div>
          <p v-if="!stats.words.length">这个时间范围还没有相关记录。</p>
        </section>
        <section class="panel">
          <div class="between wrap">
            <h2>常用表情</h2>
            <small>点击表情直达聊天档案原话</small>
          </div>
          <div class="chips">
            <button
              v-for="[s, n] in stats.emoji"
              :key="s"
              type="button"
              class="emoji-chip-btn"
              :title="`查看包含 ${s} 的全部聊天记录`"
              @click="goArchive(app.activeConvIds?.length === 1 ? app.activeConvIds[0] : undefined, undefined, undefined, undefined, s)"
            >
              <RichEmojiText :text="s" size="22px" />
              <span class="emoji-code-label">{{ s.replace(/^\[|\]$/g, '') }}</span>
              <small>{{ fmt(n) }} 次</small>
            </button>
          </div>
          <p v-if="!stats.emoji.length">这个时间范围还没有相关记录。</p>
        </section>
      </div>
      <Profile v-else-if="tab === 5" />
      <Report v-else-if="tab === 6" />
      <MemoryTimeline v-else />
    </ViewSwitch>
  </template>

  <Overlay
    v-if="personModalOpen"
    :title="editingPersonId ? '编辑跨平台人物' : '合并跨平台人物'"
    @close="personModalOpen = false"
  >
    <div class="stack">
      <small
        >将同一个人在抖音、微信、QQ、Telegram 的会话关联到同一人物身份下，保留各自平台来源且随时可拆分。</small
      >
      <label class="stack">
        <small>人物名称</small>
        <input type="text" v-model="personName" placeholder="例如：林夏" aria-label="人物名称" />
      </label>
      <label class="stack">
        <small>备注（可选）</small>
        <input
          type="text"
          v-model="personNote"
          placeholder="例如：大学同窗"
          aria-label="人物备注"
        />
      </label>
      <div class="checklist">
        <label class="row" v-for="c in available" :key="c.id">
          <input
            type="checkbox"
            :checked="personDraftIds.includes(c.id)"
            @change="togglePersonConv(c.id)"
          />
          <span>{{ displayContactName(c) }}</span>
          <small>({{ fmt(c.messages) }})</small>
        </label>
      </div>
      <div class="actions">
        <button @click="personModalOpen = false">取消</button>
        <button
          class="primary"
          :disabled="!personName.trim() || !personDraftIds.length || savingPerson"
          @click="savePersonAndSelect"
        >
          保存并切换单人视图（{{ personDraftIds.length }}）
        </button>
      </div>
    </div>
  </Overlay>

  <Overlay
    v-if="multiModalOpen"
    :title="editingGroupId ? '编辑圈子预设' : '选择多人圈子'"
    @close="multiModalOpen = false"
  >
    <div class="stack">
      <input
        type="search"
        v-model="multiSearch"
        placeholder="搜索联系人姓名"
        aria-label="搜索圈子成员"
      />
      <div class="checklist">
        <label class="row" v-for="c in filteredMultiContacts" :key="c.id">
          <input
            type="checkbox"
            :checked="multiDraftIds.includes(c.id)"
            @change="toggleDraftMember(c.id)"
          />
          <span>{{ displayContactName(c) }}</span>
          <small>({{ fmt(c.messages) }})</small>
        </label>
        <p v-if="!filteredMultiContacts.length">没有匹配的联系人。</p>
      </div>
      <label class="stack">
        <small>保存为圈子预设（可选）</small>
        <input
          type="text"
          v-model="groupName"
          placeholder="例如：大学室友、周末骑行搭子"
          aria-label="圈子名称"
        />
      </label>
      <div class="actions">
        <button @click="multiModalOpen = false">取消</button>
        <button :disabled="!multiDraftIds.length" @click="applyMultiSelection">
          仅本次筛选（{{ multiDraftIds.length }}）
        </button>
        <button
          class="primary"
          :disabled="!groupName.trim() || !multiDraftIds.length || savingGroup"
          @click="saveGroupAndApply"
        >
          保存圈子并筛选
        </button>
      </div>
    </div>
  </Overlay>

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
