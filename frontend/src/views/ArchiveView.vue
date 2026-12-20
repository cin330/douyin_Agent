<script setup lang="ts">
import { ref, computed, onMounted, nextTick } from 'vue'
import { Download, FileCode2, FileText } from '@lucide/vue'
import {
  archive,
  demo,
  type ArchiveMessage,
  type ArchiveQuery,
  type ArchiveContact,
} from '../api/bridge'
import { useApp, fmt, failure } from '../stores/app'
import LocalMedia from '../components/LocalMedia.vue'
import MediaLightbox from '../components/MediaLightbox.vue'
import Avatar from '../components/Avatar.vue'
import RichEmojiText from '../components/RichEmojiText.vue'
import { buildInlineEmojiDataUris, tokenizeDouyinEmoji } from '../utils/douyinEmoji'
import { DOUYIN_EMOJI_ALIASES, DOUYIN_EMOJI_MAP } from '../utils/douyinEmojiMap'
const app = useApp(),
  contacts = ref<ArchiveContact[]>([]),
  current = ref<ArchiveContact>(),
  rows = ref<ArchiveMessage[]>([])
const searchName = ref(''),
  query = ref(''),
  term = ref(''),
  platform = ref(''),
  genderFilter = ref(''),
  sort = ref('recent'),
  date = ref(''),
  kind = ref(''),
  all = ref(false),
  wall = ref(false),
  busy = ref(false),
  exportingArchive = ref(false)
const days = ref<{ date: string; count: number }[]>([]),
  target = ref(''),
  preview = ref<ArchiveMessage>(),
  scroller = ref<HTMLElement>()
const older = ref(false),
  newer = ref(false),
  moreContacts = ref(false)
const labels: Record<string, string> = { douyin: '抖音', wechat: '微信', qq: 'QQ', telegram: 'Telegram' }
const genderLabels: Record<string, string> = { male: '♂ 男', female: '♀ 女' }
const kinds: Record<string, string> = {
  image: '照片',
  sticker: '表情包',
  video_cover: '视频封面',
  share: '分享视频',
  voice: '语音',
  text: '文字',
}
function time(ts: number) {
  return new Date(ts * 1000).toLocaleString('zh-CN', { hour12: false })
}
const results = computed(() => !!term.value || (all.value && !wall.value))
let serial = 0,
  groupSerial = 0
async function list(append = false) {
  const key = ++groupSerial
  try {
    const page = await archive.contacts({
      query: searchName.value,
      sort: sort.value,
      filterPlatform: platform.value,
      genderFilter: genderFilter.value,
      page: append ? 1 + contacts.value.length / 60 : 1,
    })
    if (key !== groupSerial) return
    contacts.value = append ? [...contacts.value, ...page] : page
    moreContacts.value = page.length === 60
  } catch (e) {
    app.toast(String(e))
  }
}
async function updateGender(c: ArchiveContact, gender: '' | 'male' | 'female') {
  try {
    await archive.setGender(c.id, gender)
    c.gender = gender
    const found = contacts.value.find((x) => x.id === c.id)
    if (found) found.gender = gender
    await app.refresh()
    app.toast(
      gender === 'male'
        ? `已将「${app.displayName(c.name, c.id)}」标注为男`
        : gender === 'female'
          ? `已将「${app.displayName(c.name, c.id)}」标注为女`
          : `已清除「${app.displayName(c.name, c.id)}」的性别标注`,
    )
    if (genderFilter.value) await list()
  } catch (e) {
    app.toast(failure(e))
  }
}
async function exportSingleArchive(format: 'html' | 'md') {
  if (!current.value || exportingArchive.value) return
  exportingArchive.value = true
  try {
    let emojiMap: Record<string, string> | undefined
    if (format === 'html') {
      // 收集本页常见与官方高频表情的 Base64 Data URI 嵌入单文件 HTML，彻底离线可看
      const codes = new Set<string>([
        ...Object.keys(DOUYIN_EMOJI_ALIASES),
        '[憨笑]',
        '[捂脸]',
        '[流泪]',
        '[大笑]',
        '[撇嘴]',
        '[赞]',
        '[微笑]',
        '[呲牙]',
        '[偷笑]',
        '[玫瑰]',
        '[比心]',
        '[爱心]',
        '[鼓掌]',
        '[笑哭]',
      ])
      for (const m of rows.value) {
        for (const t of tokenizeDouyinEmoji(m.text)) {
          if (t.type === 'emoji') codes.add(t.value)
        }
      }
      for (const [k] of app.stats?.emoji ?? []) {
        if (DOUYIN_EMOJI_MAP[k] || DOUYIN_EMOJI_ALIASES[k]) codes.add(k)
      }
      emojiMap = await buildInlineEmojiDataUris([...codes])
    }
    const saved = await archive.exportArchive(current.value.id, format, emojiMap)
    if (saved) {
      app.toast(`已导出${format === 'html' ? '离线 HTML' : ' Markdown'} 聊天档案 · ${saved}`)
    }
  } catch (e) {
    app.toast(failure(e))
  } finally {
    exportingArchive.value = false
  }
}
async function select(c: ArchiveContact, msgId = '', day = '', filter = '') {
  current.value = c
  date.value = day
  kind.value = filter
  all.value = false
  query.value = term.value = ''
  wall.value = false
  days.value = []
  archive
    .days(c.id)
    .then((d) => {
      if (current.value?.id === c.id) days.value = d
    })
    .catch((e) => app.toast(String(e)))
  await load('', msgId)
}
async function locate(m: ArchiveMessage) {
  preview.value = undefined
  try {
    const c =
      contacts.value.find((c) => c.id === m.convId) ?? (await archive.contacts({ convId: m.convId }))[0]
    if (c) await select(c, m.msgId)
  } catch (e) {
    app.toast(String(e))
  }
}
async function load(direction = '', msgId = '') {
  const key = ++serial
  busy.value = true
  if (!direction) {
    rows.value = []
    target.value = msgId
    newer.value = older.value = false
  }
  const pane = scroller.value
  const anchor =
    direction === 'older' && !wall.value && !results.value ? pane?.querySelector('article') : null
  const position = anchor?.getBoundingClientRect().top ?? 0
  try {
    const reverse = wall.value || results.value
    const edge = direction === 'newer' || reverse ? rows.value.at(-1) : rows.value[0]
    const q: ArchiveQuery = {
      convId: all.value ? undefined : current.value?.id,
      kindFilter: kind.value,
      query: term.value,
      dateFilter: date.value,
      direction,
      cursorId: edge?.msgId,
      cursorTs: edge?.ts,
    }
    if (!q.convId && !all.value) return
    const page = await (msgId
      ? archive.locate({ convId: q.convId, msgId })
      : wall.value
        ? archive.wall(q)
        : results.value
          ? archive.search(q)
          : archive.messages(q))
    if (key !== serial) return
    if (msgId && !page.length) app.toast('找不到这条消息，请检查原记录是否仍在')
    if (direction === 'newer') newer.value = page.length === 60
    else older.value = page.length === 60 || !!msgId
    if (msgId) newer.value = true
    rows.value = direction === 'older' && !reverse ? [...page, ...rows.value] : [...rows.value, ...page]
    if (rows.value.length > 240 && !reverse) {
      if (direction === 'older') {
        rows.value = rows.value.slice(0, 240)
        newer.value = true
      } else {
        rows.value = rows.value.slice(-240)
        older.value = true
      }
    }
    await nextTick()
    if (!pane || key !== serial) return
    if (anchor) pane.scrollTop += anchor.getBoundingClientRect().top - position
    else if (msgId) pane.querySelector('.focus')?.scrollIntoView({ block: 'center' })
    else if (!direction) pane.scrollTop = reverse ? 0 : pane.scrollHeight
  } catch (e) {
    app.toast(String(e))
  } finally {
    if (key === serial) busy.value = false
  }
}
function search() {
  term.value = query.value.trim()
  wall.value = false
  void load()
}
function toggleWall() {
  term.value = query.value = kind.value = ''
  wall.value = !wall.value
  void load()
}
async function toggleExcluded(c: ArchiveContact) {
  try {
    await archive.exclude(c.id, !c.excluded)
    c.excluded = !c.excluded
    await list()
    await app.refresh()
    app.toast(c.excluded ? '已从全员统计与年度报告中排除' : '已恢复全员统计')
  } catch (e) {
    app.toast(String(e))
  }
}
onMounted(async () => {
  const route = app.archiveTarget
  app.archiveTarget = undefined
  await list()
  if (route) {
    try {
      if (route.query && !route.convId) {
        all.value = true
        query.value = term.value = route.query
        await load()
        return
      }
      if (route.convId) {
        const c =
          contacts.value.find((c) => c.id === route.convId) ??
          (await archive.contacts({ convId: route.convId }))[0]
        if (c) {
          await select(c, route.msgId, route.msgId ? '' : route.date, route.kind)
          if (route.query) {
            query.value = term.value = route.query
            await load()
          }
          return
        }
      }
    } catch (e) {
      app.toast(String(e))
    }
  }
  if (contacts.value[0]) await select(contacts.value[0])
})
</script>
<template>
  <header class="between wrap">
    <h1>聊天档案</h1>
    <form class="row wrap" @submit.prevent="search">
      <select v-model="all" @change="load()">
        <option :value="false">当前会话</option>
        <option :value="true">全部会话</option>
      </select>
      <input type="search" v-model="query" placeholder="搜索原话" aria-label="搜索原话" /><button
        class="primary"
      >
        搜索</button
      ><button type="button" @click="toggleWall">{{ wall ? '返回消息' : '媒体墙' }}</button>
    </form>
  </header>
  <div class="archive">
    <section class="panel contacts">
      <form class="stack" @submit.prevent="list()">
        <input
          type="search"
          v-model="searchName"
          placeholder="查找会话，按回车"
          aria-label="查找会话"
          @search="list()"
        />
        <div class="row">
          <select v-model="platform" @change="list()">
            <option value="">全部平台</option>
            <option v-for="(name, id) in labels" :key="id" :value="id">{{ name }}</option>
          </select>
          <select v-model="sort" @change="list()">
            <option value="recent">最近活跃</option>
            <option value="messages">消息数</option>
          </select>
        </div>
        <div class="gender-filter row">
          <button
            v-for="[val, label] in [
              ['', '全部'],
              ['male', '♂ 男'],
              ['female', '♀ 女'],
              ['unknown', '未标注'],
            ]"
            :key="val"
            type="button"
            class="chip-filter"
            :aria-pressed="genderFilter === val"
            @click="
              genderFilter = val;
              list()
            "
          >
            {{ label }}
          </button>
        </div>
      </form>
      <button
        v-for="c in contacts"
        :key="c.id"
        class="person"
        :class="{ active: current?.id === c.id && !all }"
        @click="select(c)"
      >
        <Avatar :name="c.name" :id="c.id" :sha="c.avatarSha" /><span
          ><b class="person-name-row"
            >{{ app.displayName(c.name, c.id)
            }}<em
              v-if="c.gender && genderLabels[c.gender]"
              class="gender-badge"
              :class="c.gender"
              >{{ genderLabels[c.gender] }}</em
            ></b
          ><small
            >{{ labels[c.platform] || c.platform }} · {{ fmt(c.messages) }} 条
            {{ c.excluded ? '· 已排除' : '' }}</small
          ><small v-if="c.lastTs">{{ time(c.lastTs) }}</small></span
        >
      </button>
      <p v-if="!contacts.length" class="muted">
        {{ demo ? '请在桌面端查看本机记录' : '没有匹配的会话' }}
      </p>
      <button v-if="moreContacts" @click="list(true)">更多会话</button>
    </section>
    <section class="panel conversation">
      <div class="between wrap">
        <div class="row">
          <Avatar
            v-if="current && !all"
            :name="current.name"
            :id="current.id"
            :sha="current.avatarSha"
          />
          <h2>
            {{ all ? '全部会话' : current ? app.displayName(current.name, current.id) : '选择会话' }}
          </h2>
          <span
            v-if="current && !all && current.gender && genderLabels[current.gender]"
            class="gender-badge"
            :class="current.gender"
          >
            {{ genderLabels[current.gender] }}
          </span>
        </div>
        <small>{{ wall ? '媒体墙' : term ? '搜索结果 · ' + term : '消息记录' }}</small>
      </div>
      <div class="stream" ref="scroller" :aria-busy="busy">
        <button class="quiet" v-if="older && !wall && !results" :disabled="busy" @click="load('older')">
          加载更早消息
        </button>
        <p v-if="!rows.length" class="empty muted">
          {{ busy ? '正在读取…' : wall ? '没有已缓存的图片或表情包' : '这个范围没有消息' }}
        </p>
        <div v-if="wall" class="wall">
          <button v-for="m in rows" :key="m.msgId" @click="preview = m">
            <LocalMedia :sha="m.sha!" :label="m.label || m.contact" /><small
              >{{ m.contact }} · {{ time(m.ts).split(' ')[0] }}</small
            >
          </button>
        </div>
        <template v-else>
          <article
            v-for="m in rows"
            :key="m.msgId"
            :class="{ mine: m.mine && !results, focus: m.msgId === target }"
          >
            <small
              >{{
                results
                  ? app.displayName(m.contact, m.convId) +
                    ' · ' +
                    (labels[m.platform] || m.platform) +
                    ' · '
                  : ''
              }}{{ m.mine ? '我' : app.displayName(m.sender, m.convId) }} · {{ time(m.ts) }}</small
            >
            <small v-if="m.previous" :class="{ 'stealth-blur': app.stealth }">
              <RichEmojiText :text="m.previous" />
            </small>
            <div class="bubble" :class="{ 'stealth-blur': app.stealth }">
              <button v-if="m.sha" class="photo" @click="preview = m">
                <LocalMedia :sha="m.sha" :label="m.label || m.text" />
              </button>
              <div v-else-if="m.kind === 'image'" class="muted">▧ 照片未缓存</div>
              <template v-if="m.kind === 'share'"
                ><strong>▶ {{ m.title || '分享视频' }}</strong
                ><small>{{ m.author }}</small></template
              >
              <small v-if="m.kind === 'voice'">语音转写</small>
              <template v-if="(!m.sha || m.mediaKind === 'video_cover') && m.kind !== 'image'">
                <blockquote v-if="m.text.startsWith('（回复') && m.text.includes('」）')">
                  <RichEmojiText :text="m.text.split('」）')[0].slice(1) + '」'" />
                </blockquote>
                <RichEmojiText :text="m.text.replace(/^（回复.*?」）/, '')" /></template
              >
            </div>
            <small v-if="m.next" :class="{ 'stealth-blur': app.stealth }">
              <RichEmojiText :text="m.next" />
            </small>
            <button class="quiet" v-if="results" @click="locate(m)">在档案中查看</button>
          </article></template
        >
        <button class="quiet" v-if="older && (wall || results)" :disabled="busy" @click="load('older')">
          加载更多
        </button>
        <button class="quiet" v-if="newer" :disabled="busy" @click="load('newer')">加载更新消息</button>
      </div>
    </section>
    <section class="panel tools stack">
      <h2>筛选</h2>
      <select aria-label="消息类型" v-model="kind" @change="load()">
        <option value="">所有类型</option>
        <option
          v-for="(name, k) in kinds"
          :key="k"
          :value="k"
          :disabled="wall && !['image', 'sticker', 'video_cover'].includes(k)"
        >
          {{ name }}
        </option>
      </select>
      <label>跳转日期<input type="date" v-model="date" @change="load()" /></label>
      <button
        v-if="date || kind || term"
        @click="
          date = kind = query = term = '';
          load()
        "
      >
        清除筛选
      </button>
      <template v-if="current && !all">
        <div class="tool-block stack">
          <small>联系人性别</small>
          <div class="row gender-picker">
            <button
              v-for="[g, label] in [
                ['male', '♂ 男'],
                ['female', '♀ 女'],
                ['', '未设'],
              ] as const"
              :key="g"
              type="button"
              class="chip-filter"
              :aria-pressed="(current.gender || '') === g"
              @click="updateGender(current, g)"
            >
              {{ label }}
            </button>
          </div>
        </div>
        <div class="tool-block stack">
          <small class="row"><Download />离线留念导出</small>
          <button
            type="button"
            class="quiet"
            :disabled="exportingArchive"
            @click="exportSingleArchive('html')"
          >
            <FileCode2 />{{ exportingArchive ? '导出中…' : '导出离线 HTML' }}
          </button>
          <button
            type="button"
            class="quiet"
            :disabled="exportingArchive"
            @click="exportSingleArchive('md')"
          >
            <FileText />导出 Markdown
          </button>
        </div>
        <button class="quiet" @click="toggleExcluded(current)" title="从全员统计与年度报告中排除或恢复">
          {{ current.excluded ? '恢复全员统计' : '从全员统计中排除' }}
        </button>
        <small>活跃日 · {{ days.length }} 天</small>
        <div class="calendar">
          <button
            v-for="d in days"
            :key="d.date"
            :class="{ active: date === d.date }"
            @click="
              date = d.date;
              load()
            "
          >
            <i :style="{ opacity: Math.min(0.85, 0.12 + Math.log(d.count) / 8) }" />{{ d.date }}
            <small>{{ d.count }}</small>
          </button>
        </div>
      </template>
    </section>
  </div>
  <MediaLightbox v-if="preview" :item="preview" @close="preview = undefined" @locate="locate" />
</template>
<style scoped>
.archive {
  display: grid;
  grid-template-columns: minmax(210px, 23%) minmax(0, 1fr) 208px;
  gap: 14px;
  height: calc(100dvh - 154px);
  min-height: 460px;
}
.archive > .panel {
  overflow: auto;
  padding: 16px;
  min-width: 0;
}
.contacts form {
  margin-bottom: 12px;
}
.contacts select {
  padding: 8px 4px;
  flex: 1;
}
.person {
  width: 100%;
  border: 0;
  background: transparent;
  justify-content: flex-start;
  text-align: left;
  padding: 11px 8px;
}
.person span,
.person b,
.wall small {
  display: block;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
}
.person-name-row {
  display: flex !important;
  align-items: center;
  gap: 5px;
}
.gender-filter,
.gender-picker {
  gap: 4px;
  flex-wrap: wrap;
}
.chip-filter {
  font-size: 12px;
  padding: 4px 8px;
  border-radius: 999px;
}
.chip-filter[aria-pressed='true'] {
  background: var(--selected);
  color: var(--accent);
  border-color: var(--accent);
}
.tool-block {
  gap: 6px;
  padding-top: 8px;
  border-top: 1px solid var(--line);
}
small {
  display: block;
  color: var(--muted);
  font-size: 12px;
}
.active,
.calendar .active {
  background: var(--selected);
  color: var(--accent);
}
.conversation,
.tools {
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.stream,
.calendar {
  overflow: auto;
  min-height: 0;
  scrollbar-width: thin;
  overflow-anchor: none;
}
.stream {
  flex: 1;
  padding: 4px 8px;
  overflow-wrap: anywhere;
}
article {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 5px;
  margin: 12px 0;
}
.mine {
  align-items: flex-end;
}
.bubble {
  background: var(--card);
  border-radius: 4px 16px 16px;
  padding: 10px 14px;
  max-width: 88%;
  white-space: pre-wrap;
}
.mine .bubble {
  background: var(--selected);
  border-radius: 16px 4px 16px 16px;
}
.focus .bubble {
  outline: 2px solid var(--orange);
}
blockquote {
  border-left: 3px solid var(--accent);
  margin: 0 0 6px;
  padding-left: 8px;
  color: var(--muted);
}
.wall {
  display: grid;
  gap: 8px;
  grid-template-columns: repeat(auto-fill, minmax(126px, 1fr));
}
.wall button {
  display: grid;
  white-space: normal;
  padding: 6px;
}
.wall :deep(img) {
  width: 100%;
  aspect-ratio: 1;
  object-fit: cover;
  border-radius: 10px;
}
.photo {
  padding: 0;
  border: 0;
  background: none;
  max-width: 100%;
}
.photo :deep(img) {
  max-width: min(100%, 240px);
  max-height: 260px;
  border-radius: 10px;
}
.calendar button {
  width: 100%;
  justify-content: space-between;
  background: transparent;
  border: none;
  padding: 7px;
}
.calendar i {
  height: 10px;
  width: 10px;
  border-radius: 3px;
  background: var(--blue);
}
.tools input {
  display: block;
  width: 100%;
  margin-top: 5px;
}
.empty {
  margin: 20vh auto;
  text-align: center;
}
@media (max-width: 1150px) {
  .archive {
    grid-template-columns: 220px minmax(0, 1fr);
    grid-template-rows: auto 1fr;
  }
  .tools {
    grid-column: 1/-1;
    grid-row: 1;
    flex-direction: row;
    align-items: center;
    flex-wrap: wrap;
  }
  .calendar,
  .tools h2,
  .tools > small {
    display: none;
  }
  .tools input {
    display: inline;
    width: auto;
    margin: 0;
  }
}
@media (max-width: 760px) {
  .archive {
    display: flex;
    flex-direction: column;
    height: auto;
  }
  .contacts {
    max-height: 210px;
  }
  .tools {
    order: -1;
  }
  .conversation {
    height: 70vh;
  }
}
</style>
