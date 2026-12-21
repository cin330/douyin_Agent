<script setup lang="ts">
import { ref, watch, onMounted, onUnmounted } from 'vue'
import { useRouter, useRoute } from 'vue-router'
import {
  LibraryBig,
  Archive,
  MessagesSquare,
  RefreshCw,
  Settings2,
  Plus,
  MessageCircle,
  Database,
  PanelLeft,
  Sun,
  Moon,
  Menu,
  X,
  Trash2,
  ChevronDown,
  SquarePen,
  Lock,
  Info,
  Eye,
  EyeOff,
} from '@lucide/vue'
import { bridge, demo, onAppCloseRequested, onAppLocked, type AppLockStatus } from './api/bridge'
import { fmt, useApp } from './stores/app'
import { useChat } from './stores/chat'
import Overlay from './components/Overlay.vue'
import TaskBanner from './components/TaskBanner.vue'
import ViewSwitch from './components/ViewSwitch.vue'
import ChangelogModal from './components/ChangelogModal.vue'
import DisclaimerModal from './components/DisclaimerModal.vue'
import AppLockScreen from './components/AppLockScreen.vue'
import { shouldShowChangelog } from './changelog'
import { shouldShowDisclaimer } from './disclaimer'
const app = useApp(),
  chat = useChat(),
  router = useRouter(),
  route = useRoute()
const nav = [
  ['/memory', '记忆空间', LibraryBig],
  ['/archive', '聊天档案', Archive],
  ['/chat', '栖语 AI', MessagesSquare],
  ['/sync', '记忆同步', RefreshCw],
  ['/setup', '模型设置', Settings2],
  ['/about', '关于作者', Info],
] as const
const compact = ref(false),
  open = ref(false),
  recent = ref(true),
  deleting = ref(''),
  closePromptOpen = ref(false),
  rememberCloseChoice = ref(false)
let unlistenLock: (() => void) | undefined
let unlistenClose: (() => void) | undefined
let idleTimer: number | undefined

function resetIdleTimer() {
  if (idleTimer) window.clearTimeout(idleTimer)
  const mins = app.lockStatus.autoLockMinutes
  if (!app.lockStatus.configured || app.lockStatus.locked || !mins || mins <= 0) return
  idleTimer = window.setTimeout(() => {
    if (app.lockStatus.configured && !app.lockStatus.locked) {
      void app.lockNow()
    }
  }, mins * 60 * 1000)
}

watch(
  () => [app.lockStatus.configured, app.lockStatus.locked, app.lockStatus.autoLockMinutes],
  () => resetIdleTimer(),
  { immediate: true },
)

function navTo(path: string) {
  if (path !== '/chat') return path
  const targetId = chat.streamingSessionId || chat.current
  return targetId ? '/chat/' + encodeURIComponent(targetId) : '/chat'
}
function newChat() {
  chat.current = ''
  router.push('/chat')
  open.value = false
}
function shortcut(e: KeyboardEvent) {
  resetIdleTimer()
  if (app.lockStatus.locked) return
  if (e.key === 'Escape') open.value = false
  if (document.querySelector('dialog[open]')) return
  if (e.ctrlKey && e.shiftKey && e.key.toLowerCase() === 'l' && app.lockStatus.configured) {
    e.preventDefault()
    void app.lockNow()
    return
  }
  if (e.ctrlKey && e.shiftKey && e.key.toLowerCase() === 'h') {
    e.preventDefault()
    app.toggleStealth()
    return
  }
  if (e.ctrlKey && e.key.toLowerCase() === 'k') {
    e.preventDefault()
    newChat()
  }
  if (e.ctrlKey && e.key.toLowerCase() === 'b') {
    e.preventDefault()
    compact.value = !compact.value
  }
}
watch(
  () => route.fullPath,
  () => {
    open.value = false
    app.notice = ''
  },
)
onMounted(async () => {
  const st = await app.refreshLockStatus()
  if (!st.locked) {
    void app.refresh()
    // 桌面端读取历史可能触发旧会话迁移。概览页启动时只读取统计。
    if (demo) void chat.init()
  }
  if (shouldShowDisclaimer()) {
    app.openDisclaimer(true)
  } else if (shouldShowChangelog()) {
    app.openChangelog()
  }
  try {
    unlistenLock = await onAppLocked((locked) => {
      app.lockStatus = { ...app.lockStatus, locked }
    })
    unlistenClose = await onAppCloseRequested(() => {
      closePromptOpen.value = true
    })
  } catch {
    // 非完整 Tauri 事件环境（如单元测试）中安全降级
  }
  window.addEventListener('keydown', shortcut)
  window.addEventListener('pointerdown', resetIdleTimer)
})
onUnmounted(() => {
  window.removeEventListener('keydown', shortcut)
  window.removeEventListener('pointerdown', resetIdleTimer)
  if (idleTimer) window.clearTimeout(idleTimer)
  unlistenLock?.()
  unlistenClose?.()
})
function onUnlocked(next: AppLockStatus) {
  app.lockStatus = next
  void app.refresh()
}
async function chooseCloseAction(action: 'tray' | 'exit') {
  closePromptOpen.value = false
  try {
    await bridge.applyWindowCloseAction(action, rememberCloseChoice.value)
  } catch {
    // 忽略窗口关闭失败
  }
}
function onDisclaimerAccepted() {
  app.confirmDisclaimer()
  if (shouldShowChangelog()) app.openChangelog()
}
async function onDisclaimerDeclined() {
  if (demo) return
  try {
    await bridge.applyWindowCloseAction('exit', false)
  } catch {
    // 忽略测试环境退出异常
  }
}
async function remove() {
  const id = deleting.value
  await chat.remove(id)
  if (chat.current === id && !chat.active) newChat()
  deleting.value = ''
}
</script>

<template>
  <div class="shell" :class="{ compact, open }">
    <div class="scrim" @click="open = false"></div>
    <aside>
      <div class="brand row">
        <img class="app-avatar" src="/icon-192.png" alt="" /><strong>栖语</strong>
        <button class="icon collapse" title="收起或展开侧栏 (Ctrl+B)" @click="compact = !compact">
          <PanelLeft />
        </button>
        <button class="icon mobile" title="关闭侧栏" @click="open = false"><X /></button>
      </div>
      <nav>
        <RouterLink
          v-for="[path, label, icon] in nav"
          :key="path"
          :to="navTo(path)"
          :title="label"
          :class="{ active: route.path.startsWith(path) }"
          @click="open = false"
          ><component :is="icon" /><span>{{ label }}</span></RouterLink
        >
      </nav>
      <div class="recent">
        <div class="between">
          <button class="quiet" @click="recent = !recent" :aria-expanded="recent">
            <ChevronDown :class="{ fold: !recent }" />最近对话</button
          ><button class="icon" title="新建对话 (Ctrl+K)" @click="newChat"><Plus /></button>
        </div>
        <template v-if="recent">
          <div
            v-for="s in chat.sessions"
            :key="s.id"
            class="history row"
            :class="{ chosen: route.params.id === s.id }"
          >
            <RouterLink :to="'/chat/' + encodeURIComponent(s.id)" @click="open = false"
              ><MessageCircle /><span>{{ s.title }}</span
              ><em v-if="chat.streaming && chat.streamingSessionId === s.id" class="streaming-tag"
                >生成中</em
              ></RouterLink
            >
            <button class="icon" title="删除对话" @click="deleting = s.id"><Trash2 /></button>
          </div>
          <template v-if="!chat.historyLoaded">
            <p v-if="chat.error" class="muted">{{ chat.error }}</p>
            <button class="quiet load-history" :disabled="chat.loadingHistory" @click="chat.init">
              {{ chat.loadingHistory ? '正在读取…' : chat.error ? '重新读取对话' : '读取历史对话' }}
            </button>
          </template>
          <p v-else-if="!chat.sessions.length" class="muted">新对话会显示在这里</p>
        </template>
      </div>
      <div class="side-end">
        <button
          class="quiet"
          :class="{ 'stealth-on': app.stealth }"
          title="截图/录屏隐身脱敏模式 (Ctrl+Shift+H)"
          @click="app.toggleStealth()"
        >
          <component :is="app.stealth ? EyeOff : Eye" />
          <span>{{ app.stealth ? '退出隐身' : '隐身展示' }}</span>
        </button>
        <button
          v-if="app.lockStatus.configured"
          class="quiet"
          title="立即锁定栖语 (Ctrl+Shift+L)"
          @click="app.lockNow()"
        >
          <Lock /><span>立即锁定</span>
        </button>
        <button class="icon mini-new" title="新建对话 (Ctrl+K)" @click="newChat"><SquarePen /></button>
        <RouterLink to="/sync" class="storage" title="QY Memory Engine · 本地存储与索引">
          <div class="row"><Database /><b>QY Memory Engine</b><i v-if="app.overview"></i></div>
          <small
            >{{ demo ? '演示数据' : '本机存储' }} ·
            {{ app.overview ? fmt(app.overview.messages) + ' 条消息' : '等待连接' }}</small
          >
        </RouterLink>
        <div class="theme row">
          <button
            v-for="(item, i) in ['浅色', '深色']"
            :key="i"
            :aria-pressed="app.dark === !!i"
            @click="app.dark = !!i"
          >
            <component :is="i ? Moon : Sun" />{{ item }}
          </button>
        </div>
        <button class="icon mini-theme" title="切换主题" @click="app.dark = !app.dark">
          <component :is="app.dark ? Sun : Moon" />
        </button>
      </div>
    </aside>
    <main>
      <div class="mobile top row">
        <button class="icon" title="导航菜单" @click="open = true"><Menu /></button
        ><img class="app-avatar" src="/icon-192.png" width="29" alt="" />栖语
        <small v-if="demo">演示数据</small>
      </div>
      <div class="content">
        <div v-if="app.stealth" class="stealth-banner between wrap" role="status">
          <span class="row"><EyeOff />隐身脱敏展示已开启：真实昵称、头像与聊天原话已隐藏，适合截图/录屏分享。</span>
          <button type="button" class="quiet" @click="app.toggleStealth()">退出隐身 (Ctrl+Shift+H)</button>
        </div>
        <TaskBanner />
        <RouterView v-slot="{ Component, route: page }">
          <!-- 用路由模式作为键，切换会话或首次发送消息时不重建聊天页。 -->
          <ViewSwitch v-if="Component" :view-key="page.matched[0]?.path ?? page.path">
            <component :is="Component" />
          </ViewSwitch>
        </RouterView>
      </div>
    </main>
    <Overlay v-if="deleting" title="删除这段对话？" @close="deleting = ''"
      ><p>这段问答将被删除，导入的原始聊天记录会保留。</p>
      <div class="actions">
        <button @click="deleting = ''">取消</button
        ><button class="danger" @click="remove">确认删除</button>
      </div></Overlay
    >
    <Overlay v-if="closePromptOpen" title="关闭栖语主窗口" @close="closePromptOpen = false">
      <p>请选择关闭窗口时的行为（最小化到托盘后可继续执行定时同步与每日记忆提醒）。</p>
      <label class="row">
        <input type="checkbox" v-model="rememberCloseChoice" />
        <span>记住我的选择，以后不再询问</span>
      </label>
      <div class="actions">
        <button @click="closePromptOpen = false">取消</button>
        <button @click="chooseCloseAction('tray')">最小化到托盘</button>
        <button class="danger" @click="chooseCloseAction('exit')">直接退出</button>
      </div>
    </Overlay>
    <AppLockScreen
      v-if="app.lockStatus.locked"
      :status="app.lockStatus"
      @unlocked="onUnlocked"
    />
    <DisclaimerModal
      v-if="app.disclaimerOpen && !app.lockStatus.locked"
      :required="app.disclaimerRequired"
      @accept="onDisclaimerAccepted"
      @decline="onDisclaimerDeclined"
      @close="app.closeDisclaimer()"
    />
    <ChangelogModal
      v-if="app.changelogOpen && !app.disclaimerOpen && !app.lockStatus.locked"
      @close="app.dismissChangelog()"
    />
    <div v-if="app.notice" role="status" class="toast">{{ app.notice }}</div>
  </div>
</template>
