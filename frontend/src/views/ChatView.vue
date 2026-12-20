<script setup lang="ts">
import { ref, computed, watch, nextTick, onMounted, onBeforeUnmount } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import {
  Users,
  CalendarDays,
  SlidersHorizontal,
  ArrowUp,
  Square,
  Plus,
  HeartHandshake,
  History,
  MessageCircle,
  Feather,
  RotateCcw,
  BookmarkCheck,
  Check,
  X,
  Trash2,
  Share2,
} from '@lucide/vue'
import { useChat } from '../stores/chat'
import { useApp, failure } from '../stores/app'
import {
  demo,
  bridge,
  type ChunkHit,
  type MemorySuggestion,
  type Rank,
  type UserFact,
} from '../api/bridge'
import MarkdownStream from '../components/MarkdownStream.vue'
import CitationDrawer from '../components/CitationDrawer.vue'
import AgentReplyShareModal from '../components/AgentReplyShareModal.vue'
import Overlay from '../components/Overlay.vue'
const chat = useChat(),
  app = useApp(),
  route = useRoute(),
  router = useRouter()
const prompt = ref(''),
  reply = ref(false),
  modal = ref(''),
  search = ref(''),
  since = ref(''),
  until = ref('')
const selected = ref<string[]>([]),
  source = ref<ChunkHit>(),
  shareTarget = ref<{ question: string; answer: string; sourceCount: number }>()
const skillList = ['说人话', '不只靠记录', '先接住情绪', '出主意', '聊人和关系', '讲回忆', '闲聊']
const skills = ref([...skillList])
const examples = [
  [HeartHandshake, '羁绊 · 关系分析', '最近我和谁聊得最多？帮我分析一下关系变化。'],
  [History, '近期聊天复盘', '最近我们聊到了哪些值得回顾的事情？'],
  [MessageCircle, '我的聊天习惯', '我的聊天习惯有哪些特点？'],
] as const
const thread = ref<HTMLElement>(),
  box = ref<HTMLTextAreaElement>()
const contacts = ref<Rank[]>()
const facts = ref<UserFact[]>([])
const loadingFacts = ref(false)
const factDraft = ref('')
const factConvId = ref('')
const editingFactId = ref<string | undefined>()
const savingFact = ref(false)

async function openFactsModal() {
  modal.value = '记忆卡片'
  loadingFacts.value = true
  try {
    facts.value = await bridge.listUserFacts({ includeDisabled: true })
    if (!contacts.value?.length) {
      contacts.value = (await bridge.getStats(null)).contacts
    }
  } catch (e) {
    app.toast(failure(e))
  } finally {
    loadingFacts.value = false
  }
}

async function submitFact() {
  const content = factDraft.value.trim()
  if (!content || savingFact.value) return
  savingFact.value = true
  try {
    await bridge.saveUserFact({
      id: editingFactId.value,
      convId: factConvId.value,
      content,
      sourceSessionId: chat.current || 'manual',
      enabled: true,
    })
    factDraft.value = ''
    factConvId.value = ''
    editingFactId.value = undefined
    facts.value = await bridge.listUserFacts({ includeDisabled: true })
    app.toast('记忆卡片已保存')
  } catch (e) {
    app.toast(failure(e))
  } finally {
    savingFact.value = false
  }
}

function editFact(f: UserFact) {
  editingFactId.value = f.id
  factConvId.value = f.convId
  factDraft.value = f.content
}

async function toggleFact(f: UserFact) {
  try {
    await bridge.toggleUserFact(f.id, !f.enabled)
    f.enabled = !f.enabled
  } catch (e) {
    app.toast(failure(e))
  }
}

async function removeFact(id: string) {
  try {
    await bridge.deleteUserFact(id)
    facts.value = facts.value.filter((f) => f.id !== id)
    app.toast('记忆卡片已删除')
  } catch (e) {
    app.toast(failure(e))
  }
}

async function confirmSuggestion(sug: MemorySuggestion) {
  try {
    await bridge.saveUserFact({
      convId: sug.convId,
      content: sug.content,
      sourceSessionId: sug.sourceSessionId,
      enabled: true,
    })
    sug.state = 'saved'
    app.toast('已记住这条事实，可在「记忆卡片」中随时停用或删除')
  } catch (e) {
    app.toast(failure(e))
  }
}

function dismissSuggestion(sug: MemorySuggestion) {
  sug.state = 'dismissed'
}
const filtered = computed(() => {
  const q = search.value.toLowerCase()
  return (contacts.value ?? app.stats?.contacts ?? []).filter((c) =>
    c.name.toLowerCase().includes(q),
  )
})
const knownContactNames = computed(() => {
  const names = new Set<string>()
  for (const c of contacts.value ?? []) names.add(c.name)
  for (const c of app.stats?.contacts ?? []) names.add(c.name)
  for (const c of app.availableContacts ?? []) names.add(c.name)
  for (const m of messages.value) {
    for (const s of m.sources ?? []) {
      if (s.sender && s.sender !== '我') names.add(s.sender)
    }
  }
  return [...names].filter(Boolean)
})
function openShareCard(index: number) {
  const list = messages.value
  const msg = list[index]
  if (!msg || msg.role !== 'assistant' || !msg.text.trim()) return
  const prev = list[index - 1]
  shareTarget.value = {
    question: prev?.role === 'user' ? prev.text : '',
    answer: msg.text,
    sourceCount: msg.sources?.length ?? 0,
  }
}
const messages = computed(() => chat.active?.messages ?? [])
onMounted(async () => {
  await chat.init()
  bottom()
})
async function people() {
  modal.value = '联系人'
  try {
    contacts.value = (await bridge.getStats(null)).contacts
  } catch {
    if (!contacts.value?.length) app.toast('联系人加载失败，请检查记忆空间后重试。')
  }
}
function bottom() {
  nextTick(() => {
    if (thread.value) thread.value.scrollTop = thread.value.scrollHeight
  })
}
watch(
  () => route.params.id,
  (id) => {
    const key = String(id || '')
    if (key !== chat.current) {
      chat.cancel()
      chat.current = key
      prompt.value = ''
    }
    source.value = undefined
    modal.value = ''
    bottom()
  },
  { immediate: true },
)
watch(
  () => messages.value.at(-1)?.text,
  () => {
    const el = thread.value
    if (el && el.scrollHeight - el.scrollTop - el.clientHeight < 100) bottom()
  },
)
onBeforeUnmount(() => chat.cancel())
async function send(question = prompt.value.trim()) {
  if (!question || chat.streaming || chat.loadingHistory) return
  if (since.value && until.value && since.value > until.value) {
    modal.value = '时间范围'
    return
  }
  if (reply.value && selected.value.length !== 1) {
    await people()
    return
  }
  const toTs = (v: string, end = false) =>
    v ? Math.floor(new Date(v + (end ? 'T23:59:59' : 'T00:00:00')).getTime() / 1000) : null
  void chat.send({
    question,
    contacts: [...selected.value],
    skills: skills.value.length === skillList.length ? [] : [...skills.value],
    sinceTs: toTs(since.value),
    untilTs: toTs(until.value, true),
    replyInStyle: reply.value,
  })
  prompt.value = ''
  if (route.params.id !== chat.current)
    await router.replace('/chat/' + encodeURIComponent(chat.current))
  bottom()
  box.value?.focus()
}
function keydown(e: KeyboardEvent) {
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
    e.preventDefault()
    void send()
  }
}
function newChat() {
  chat.cancel()
  chat.current = ''
  prompt.value = ''
  router.push('/chat')
}
function toggleReply() {
  reply.value = !reply.value
  if (reply.value && selected.value.length !== 1) void people()
}
function retryMessage(index: number) {
  if (chat.streaming || chat.loadingHistory) return
  if (since.value && until.value && since.value > until.value) {
    modal.value = '时间范围'
    return
  }
  if (reply.value && selected.value.length !== 1) {
    void people()
    return
  }
  const list = chat.active?.messages
  if (!list) return
  const prev = list[index - 1]
  if (!prev || prev.role !== 'user') return
  const text = prev.text
  if (index === list.length - 1) list.splice(index - 1, 2)
  void send(text)
}
</script>
<template>
  <div class="chat">
    <header class="between">
      <h1>栖语 AI</h1>
      <div class="row">
        <button class="quiet" @click="openFactsModal"><BookmarkCheck />记忆卡片</button>
        <button @click="newChat"><Plus />新建对话 <small>Ctrl K</small></button>
      </div>
    </header>
    <div class="row filters wrap">
      <button :class="{ on: selected.length }" @click="people">
        <Users />{{ selected.length ? '已选 ' + selected.length + ' 人' : '全部联系人' }}
      </button>
      <button :class="{ on: since || until }" @click="modal = '时间范围'">
        <CalendarDays />{{
          since || until ? (since || '最早') + ' 至 ' + (until || '至今') : '全部时间'
        }}
      </button>
      <button @click="modal = '回答技能'">
        <SlidersHorizontal />回答技能 · {{ skills.length || '默认' }}
      </button>
    </div>
    <div
      v-if="app.readiness === 'partial' || app.readiness === 'imported'"
      class="phase-notice between wrap"
      role="status"
    >
      <small v-if="app.busy && app.isIndexingTask">
        正在后台构建语义索引（已完成 {{ app.task?.progress ?? 0 }}%），当前可先用关键词与已完成片段检索，全部完成后回答会更完整。
      </small>
      <small v-else-if="app.readiness === 'imported'">
        聊天记录已导入，但尚未建立检索索引，当前仅能做基础问答。
      </small>
      <small v-else>
        上次建库未全部完成，当前可检索已建好的片段；可随时断点续跑。
      </small>
      <button
        v-if="!app.busy"
        class="quiet"
        @click="app.start({ kind: 'build' })"
      >
        {{ app.readiness === 'imported' ? '开始建库' : '断点续跑建库' }}
      </button>
    </div>
    <div class="thread" ref="thread">
      <p v-if="chat.loadingHistory" class="welcome" role="status">正在读取本机对话…</p>
      <div v-else-if="!messages.length" class="welcome">
        <img class="app-avatar" src="/icon-192.png" alt="" />
        <h1>想回顾哪段记忆？</h1>
        <p>{{ chat.error || '从聊天记录中寻找线索，点击回答中的引用可查看原文。' }}</p>
        <div class="row wrap">
          <button v-for="[icon, label, q] in examples" :key="label" @click="send(q)">
            <component :is="icon" />{{ label }}
          </button>
        </div>
      </div>
      <article v-for="(m, i) in messages" :key="i" :class="m.role">
        <div v-if="m.role === 'user'">{{ m.text }}</div>
        <template v-else-if="modal === '记忆卡片'">
      <small>
        仅「已确认且启用」的记忆卡片会参与后续问答；停用或删除后立即失效。
      </small>
      <div class="stack fact-form">
        <select v-model="factConvId" aria-label="归属对象">
          <option value="">全局（所有对话生效）</option>
          <option v-for="c in contacts ?? app.stats?.contacts ?? []" :key="c.id" :value="c.id">
            仅关于：{{ c.name }}
          </option>
        </select>
        <input
          v-model="factDraft"
          placeholder="例如：我现在在杭州工作，平时不吃香菜"
          aria-label="新增或编辑记忆卡片"
        />
        <div class="row">
          <button
            class="primary"
            :disabled="!factDraft.trim() || savingFact"
            @click="submitFact"
          >
            {{ editingFactId ? '更新卡片' : '新增记忆卡片' }}
          </button>
          <button
            v-if="editingFactId"
            class="quiet"
            @click="editingFactId = undefined; factDraft = ''; factConvId = ''"
          >
            取消编辑
          </button>
        </div>
      </div>
      <p v-if="loadingFacts"><small>正在读取记忆卡片…</small></p>
      <p v-else-if="!facts.length"><small>暂无记忆卡片。可在上方手动添加，或在对话中确认栖语的提议。</small></p>
      <div v-else class="checklist stack">
        <div v-for="f in facts" :key="f.id" class="panel stack fact-row">
          <div class="between wrap">
            <strong>{{ f.contactName ? `关于 ${f.contactName}` : '全局事实' }}</strong>
            <label class="row">
              <small>{{ f.enabled ? '已启用' : '已停用' }}</small>
              <input
                type="checkbox"
                role="switch"
                :checked="f.enabled"
                @change="toggleFact(f)"
              />
            </label>
          </div>
          <p>{{ f.content }}</p>
          <div class="between wrap">
            <small>来源会话：{{ f.sourceSessionId || '手动添加' }}</small>
            <div class="row">
              <button class="quiet" @click="editFact(f)">编辑</button>
              <button class="quiet" title="删除" @click="removeFact(f.id)">
                <Trash2 />删除
              </button>
            </div>
          </div>
        </div>
      </div>
    </template>
    <template v-else>
          <div class="row"><img class="app-avatar" src="/icon-192.png" width="26" alt="" />栖语 AI</div>
          <MarkdownStream
            :text="
              m.text ||
              (!m.note && chat.streaming && i === messages.length - 1 ? '正在查找相关记忆…' : '')
            "
            :sources="m.sources"
            @cite="source = $event"
          />
          <div v-if="m.note" class="row wrap">
            <small>{{ m.note }}</small>
            <button
              v-if="
                !chat.streaming &&
                i === messages.length - 1 &&
                messages[i - 1]?.role === 'user' &&
                m.note !== '示例回答，未调用模型'
              "
              class="quiet"
              @click="retryMessage(i)"
            >
              <RotateCcw />重试这条提问
            </button>
          </div>
          <div class="row wrap">
            <button class="quiet" v-for="(hit, n) in m.sources" :key="n" @click="source = hit">
              [{{ n + 1 }}] {{ hit.sender }} · {{ hit.time }}
            </button>
            <button
              v-if="m.text.trim() && !(chat.streaming && i === messages.length - 1)"
              type="button"
              class="quiet"
              @click="openShareCard(i)"
            >
              <Share2 />生成分享图
            </button>
          </div>
          <div
            v-if="m.memorySuggestion && m.memorySuggestion.state === 'pending'"
            class="panel stack memory-suggestion-card"
            role="region"
            aria-label="记忆提议"
          >
            <div class="between wrap">
              <strong>是否记住这条事实？</strong>
              <small>{{ m.memorySuggestion.reason }} · 未确认前不会写入</small>
            </div>
            <input v-model="m.memorySuggestion.content" aria-label="记忆内容" />
            <div class="row wrap">
              <button class="primary" @click="confirmSuggestion(m.memorySuggestion)">
                <Check />确认记住
              </button>
              <button class="quiet" @click="dismissSuggestion(m.memorySuggestion)">
                <X />忽略
              </button>
            </div>
          </div>
          <small v-else-if="m.memorySuggestion?.state === 'saved'" class="muted-note">
            已保存至「记忆卡片」
          </small>
        </template>
      </article>
    </div>
    <div class="composer panel">
      <textarea
        ref="box"
        v-model="prompt"
        rows="3"
        :placeholder="reply ? '粘贴对方发来的话…' : '问问你的聊天记录…'"
        @keydown="keydown"
      ></textarea>
      <div class="between">
        <button class="quiet" :class="{ on: reply }" :aria-pressed="reply" @click="toggleReply">
          <Feather />语伴 · 按我的语气回复
        </button>
        <div class="row">
          <small>Shift + Enter 换行</small>
          <button v-if="chat.streaming" class="icon primary" title="停止生成" @click="chat.cancel">
            <Square />
          </button>
          <button
            v-else
            class="icon primary"
            title="发送"
            :disabled="!prompt.trim() || chat.loadingHistory"
            @click="send()"
          >
            <ArrowUp />
          </button>
        </div>
      </div>
    </div>
    <small class="fine">{{
      demo ? '演示模式使用固定示例回答，不会发送消息。' : '回答由 AI 生成，请结合原文核对。'
    }}</small>
  </div>
  <Overlay v-if="modal" :title="modal" @close="modal = ''">
    <template v-if="modal === '联系人'">
      <input v-model.trim="search" placeholder="搜索联系人" />
      <small>{{
        reply ? '使用语伴时，请选择一位联系人。' : '可多选，未选择时检索所有联系人。'
      }}</small>
      <div class="checklist">
        <label class="row" v-for="c in filtered" :key="c.id"
          ><input type="checkbox" :value="c.id" v-model="selected" />{{ c.name }}</label
        >
        <p v-if="!filtered.length">没有找到联系人，请更换关键词或先同步消息。</p>
      </div>
      <div class="between">
        <button @click="selected = []">清除选择</button
        ><button class="primary" @click="modal = ''" :disabled="reply && selected.length !== 1">
          完成（{{ selected.length }}）
        </button>
      </div>
    </template>
    <template v-else-if="modal === '时间范围'">
      <label>开始日期<input type="date" v-model="since" /></label>
      <label>结束日期<input type="date" v-model="until" /></label>
      <p class="error" v-if="since && until && since > until">结束日期不能早于开始日期，请重新选择。</p>
      <div class="between">
        <button @click="since = until = ''">清除时间</button
        ><button class="primary" @click="modal = ''" :disabled="!!(since && until && since > until)">
          完成
        </button>
      </div>
    </template>
    <template v-else-if="modal === '记忆卡片'">
      <small>
        仅「已确认且启用」的记忆卡片会参与后续问答；停用或删除后立即失效。
      </small>
      <div class="stack fact-form">
        <select v-model="factConvId" aria-label="归属对象">
          <option value="">全局（所有对话生效）</option>
          <option v-for="c in contacts ?? app.stats?.contacts ?? []" :key="c.id" :value="c.id">
            仅关于：{{ c.name }}
          </option>
        </select>
        <input
          v-model="factDraft"
          placeholder="例如：我现在在杭州工作，平时不吃香菜"
          aria-label="新增或编辑记忆卡片"
        />
        <div class="row">
          <button
            class="primary"
            :disabled="!factDraft.trim() || savingFact"
            @click="submitFact"
          >
            {{ editingFactId ? '更新卡片' : '新增记忆卡片' }}
          </button>
          <button
            v-if="editingFactId"
            class="quiet"
            @click="editingFactId = undefined; factDraft = ''; factConvId = ''"
          >
            取消编辑
          </button>
        </div>
      </div>
      <p v-if="loadingFacts"><small>正在读取记忆卡片…</small></p>
      <p v-else-if="!facts.length"><small>暂无记忆卡片。可在上方手动添加，或在对话中确认栖语的提议。</small></p>
      <div v-else class="checklist stack">
        <div v-for="f in facts" :key="f.id" class="panel stack fact-row">
          <div class="between wrap">
            <strong>{{ f.contactName ? `关于 ${f.contactName}` : '全局事实' }}</strong>
            <label class="row">
              <small>{{ f.enabled ? '已启用' : '已停用' }}</small>
              <input
                type="checkbox"
                role="switch"
                :checked="f.enabled"
                @change="toggleFact(f)"
              />
            </label>
          </div>
          <p>{{ f.content }}</p>
          <div class="between wrap">
            <small>来源会话：{{ f.sourceSessionId || '手动添加' }}</small>
            <div class="row">
              <button class="quiet" @click="editFact(f)">编辑</button>
              <button class="quiet" title="删除" @click="removeFact(f.id)">
                <Trash2 />删除
              </button>
            </div>
          </div>
        </div>
      </div>
    </template>
    <template v-else>
      <small>选择本次问答可用的技能。全选或全部取消时采用默认技能配置（含自定义技能）。</small>
      <label v-for="s in skillList" :key="s" class="between"
        >{{ s }}<input type="checkbox" role="switch" v-model="skills" :value="s"
      /></label>
      <button class="primary" @click="modal = ''">完成</button>
    </template>
  </Overlay>
  <CitationDrawer v-if="source" :key="source.chunkId" :source="source" @close="source = undefined" />
  <AgentReplyShareModal
    v-if="shareTarget"
    :question="shareTarget.question"
    :answer="shareTarget.answer"
    :source-count="shareTarget.sourceCount"
    :contact-names="knownContactNames"
    @close="shareTarget = undefined"
  />
</template>
