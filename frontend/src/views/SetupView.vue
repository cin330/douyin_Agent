<script setup lang="ts">
import Exclusions from '../components/Exclusions.vue'
import QuickSettings from "../components/QuickSettings.vue"
import SystemGovernancePanel from "../components/SystemGovernancePanel.vue"
import { ref, computed, watch } from 'vue'
import {
  Cpu,
  ShieldCheck,
  PlugZap,
  Save,
  Cloud,
  RefreshCw,
  Download,
  ExternalLink,
  Sparkles,
  Play,
} from '@lucide/vue'
import {
  bridge,
  demo,
  normalizeBaseUrl,
  type AppConfig,
  type UpdateCheckResult,
  type UpdateDownloadProgress,
  type UpdateDownloadResult,
} from '../api/bridge'
import { useApp, failure } from '../stores/app'
import { APP_VERSION, RELEASES_PAGE_URL, formatBytesMb } from '../changelog'
import Overlay from '../components/Overlay.vue'
import MarkdownStream from '../components/MarkdownStream.vue'
const presets = [
  ['DeepSeek', 'https://api.deepseek.com', 'deepseek-flash'],
  ['通义千问', 'https://dashscope.aliyuncs.com/compatible-mode/v1', 'qwen-plus'],
  ['智谱 GLM', 'https://open.bigmodel.cn/api/paas/v4', ''],
  ['Kimi', 'https://api.moonshot.cn/v1', ''],
  ['豆包', 'https://ark.cn-beijing.volces.com/api/v3', ''],
  ['本地 Ollama', 'http://localhost:11434/v1', 'qwen3:8b'],
  ['自定义 OpenAI 兼容接口', '', ''],
]
const app = useApp()
const cfg = ref<AppConfig>(),
  preset = ref(0),
  models = ref<string[]>([])
const error = ref(''),
  busy = ref(''),
  status = ref('')
const local = computed(() => preset.value === 5)
const savedUrl = ref('')
const savedKey = ref(false)
const confirmRemoval = ref(false)
const savedGroups = ref(false)
const removingKey = computed(() => savedKey.value && !cfg.value?.llm.hasKey && !cfg.value?.llm.apiKey)
const dailyMemoryEnabled = computed({
  get: () => !!cfg.value?.notifications?.dailyMemoryEnabled,
  set: (v: boolean) => {
    if (!cfg.value) return
    cfg.value.notifications = {
      dailyMemoryEnabled: v,
      fadingDays: cfg.value.notifications?.fadingDays ?? 30,
    }
  },
})
const fadingDays = computed({
  get: () => cfg.value?.notifications?.fadingDays ?? 30,
  set: (v: number) => {
    if (!cfg.value) return
    const clamped = Math.min(365, Math.max(7, Math.round(Number(v) || 30)))
    cfg.value.notifications = {
      dailyMemoryEnabled: !!cfg.value.notifications?.dailyMemoryEnabled,
      fadingDays: clamped,
    }
  },
})
function remember(value: AppConfig) {
  savedUrl.value = normalizeBaseUrl(value.llm.baseUrl)
  savedKey.value = !!value.llm.hasKey
  savedGroups.value = value.privacy.includeGroups
}
async function init() {
  error.value = ''
  try {
    cfg.value = await bridge.getConfig()
    remember(cfg.value)
    const index = presets.findIndex((p) => p[1] === cfg.value!.llm.baseUrl)
    preset.value = index < 0 ? 6 : index
  } catch (e) {
    error.value = failure(e)
  }
}
void init()
function change() {
  if (!cfg.value) return
  const [, baseUrl, model] = presets[preset.value]!
  cfg.value.llm = { baseUrl, model, hasKey: savedKey.value && savedUrl.value === baseUrl }
  status.value = error.value = ''
  models.value = []
}
function isAllowedHttpHost(hostname: string) {
  if (['localhost', '127.0.0.1', '[::1]'].includes(hostname) || hostname.endsWith('.local'))
    return true
  if (/^10\.\d+\.\d+\.\d+$/.test(hostname) || /^192\.168\.\d+\.\d+$/.test(hostname)) return true
  const m = hostname.match(/^172\.(\d+)\.\d+\.\d+$/)
  return !!m && Number(m[1]) >= 16 && Number(m[1]) <= 31
}
// 新输入的密钥也只属于当前接口，补协议或尾斜杠不改变归属。
watch(
  () => normalizeBaseUrl(cfg.value?.llm.baseUrl ?? ''),
  () => {
    if (cfg.value?.llm.apiKey) delete cfg.value.llm.apiKey
  },
  { flush: 'sync' },
)
async function run(action: 'list' | 'test' | 'save', confirmed = false) {
  const value = cfg.value
  if (!value || busy.value) return
  error.value = status.value = ''
  value.llm.baseUrl = normalizeBaseUrl(value.llm.baseUrl)
  try {
    const { protocol, hostname, username, password, search, hash } = new URL(value.llm.baseUrl)
    if (username || password || search || hash) {
      error.value = '请只填写接口地址，不要在地址中包含账号、密码或查询参数。'
      return
    }
    if (protocol !== 'https:' && !(protocol === 'http:' && isAllowedHttpHost(hostname))) throw 0
  } catch {
    error.value = '请填写 HTTPS 接口地址，本机或局域网服务可使用 http://localhost 或内网地址。'
    return
  }
  if (action !== 'list' && !value.llm.model) {
    error.value = '请填写模型名称，或先获取模型列表。'
    return
  }
  if (action === 'save' && removingKey.value && !confirmed) {
    confirmRemoval.value = true
    return
  }
  confirmRemoval.value = false
  busy.value = action
  try {
    if (action === 'list') {
      models.value = await bridge.listModels(value.llm)
      status.value = models.value.length ? '已获取模型，请从列表选择。' : '没有返回模型，请手动输入。'
    } else if (action === 'test') {
      const result = await bridge.testLlmConnection(value.llm)
      if (result.ok) status.value = result.message
      else error.value = result.message
    } else {
      await bridge.saveConfig(value)
      if (value.llm.apiKey) value.llm.hasKey = true
      delete value.llm.apiKey
      if (savedGroups.value !== value.privacy.includeGroups) void app.refresh()
      remember(value)
      app.toast(demo ? '演示设置已保存，刷新页面后重置' : '设置已保存')
    }
  } catch (e) {
    error.value = failure(e)
  } finally {
    busy.value = ''
  }
}
function clearConnection() {
  if (!cfg.value) return
  cfg.value.llm.hasKey =
    savedKey.value && normalizeBaseUrl(savedUrl.value) === normalizeBaseUrl(cfg.value.llm.baseUrl)
  models.value = []
  status.value = ''
  error.value = ''
}
function toggleStoredKey() {
  if (!cfg.value) return
  cfg.value.llm.apiKey = undefined
  cfg.value.llm.hasKey = !cfg.value.llm.hasKey
  error.value = status.value = ''
}

const checkingUpdate = ref(false)
const updateInfo = ref<UpdateCheckResult | null>(null)
const updateError = ref('')
const downloadingUpdate = ref(false)
const downloadProgress = ref<UpdateDownloadProgress | null>(null)
const downloadedUpdate = ref<UpdateDownloadResult | null>(null)

async function checkUpdate() {
  if (checkingUpdate.value) return
  checkingUpdate.value = true
  updateError.value = ''
  downloadedUpdate.value = null
  downloadProgress.value = null
  try {
    updateInfo.value = await bridge.checkUpdate()
  } catch (e) {
    updateError.value = failure(e)
  } finally {
    checkingUpdate.value = false
  }
}

async function downloadInApp() {
  const asset = updateInfo.value?.installerAsset
  if (!asset || downloadingUpdate.value) return
  downloadingUpdate.value = true
  updateError.value = ''
  downloadedUpdate.value = null
  try {
    downloadedUpdate.value = await bridge.downloadUpdateInstaller(
      asset,
      updateInfo.value?.expectedSha256,
      (p) => {
        downloadProgress.value = p
      },
    )
    app.toast(
      downloadedUpdate.value.verified
        ? '安装包下载完成，SHA-256 校验通过'
        : '安装包下载完成',
    )
  } catch (e) {
    updateError.value = failure(e)
  } finally {
    downloadingUpdate.value = false
  }
}

async function launchDownloaded() {
  if (!downloadedUpdate.value) return
  try {
    await bridge.launchUpdateInstaller(downloadedUpdate.value.filePath)
    app.toast('已启动安装程序，请按向导完成更新')
  } catch (e) {
    updateError.value = failure(e)
  }
}

async function openRelease(url: string) {
  try {
    await bridge.openReleaseUrl(url)
  } catch (e) {
    updateError.value = failure(e)
  }
}

function formatPublishedDate(iso?: string | null): string {
  if (!iso) return ''
  const d = new Date(iso)
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleDateString('zh-CN')
}
</script>
<template>
  <header class="between">
    <h1>模型设置</h1>
    <button class="primary" :disabled="!cfg || !!busy" @click="run('save')"><Save />保存设置</button>
  </header>
  <div v-if="!cfg" class="panel empty">
    {{ error || '正在读取配置…' }}<button v-if="error" @click="init">重试</button>
  </div>
  <form v-else @submit.prevent="run('save')">
    <fieldset :disabled="!!busy" class="stack">
      <section class="panel stack">
        <h2 class="row"><Cloud />对话模型</h2>
        <p v-if="demo" class="hint">
          当前为演示模式，连接测试和模型列表均为模拟结果。请勿输入真实密钥。
        </p>
        <div class="two">
          <label
            >模型服务商<select v-model="preset" @change="change">
              <option v-for="([name], i) in presets" :key="name" :value="i">{{ name }}</option>
            </select></label
          >
          <label
            >接口地址<input
              v-model.trim="cfg.llm.baseUrl"
              placeholder="https://…"
              @input="clearConnection"
          /></label>
          <label v-if="!local"
            >API Key<input
              type="password"
              autocomplete="new-password"
              v-model.trim="cfg.llm.apiKey"
              :placeholder="
                demo
                  ? '仅演示，无需填写'
                  : cfg.llm.hasKey
                    ? '已保存，留空保留原密钥'
                    : '请输入服务商提供的密钥'
              "
          /></label>
          <label
            >模型名称<input v-model.trim="cfg.llm.model" placeholder="从列表选择或手动输入"
          /></label>
        </div>
        <div v-if="savedKey" class="between wrap">
          <small>{{
            removingKey
              ? '保存后会移除原接口的密钥。'
              : cfg.llm.apiKey
                ? '保存后将使用新密钥。'
                : '当前接口已保存密钥，留空可继续使用。'
          }}</small>
          <button
            v-if="savedUrl === cfg.llm.baseUrl && !cfg.llm.apiKey"
            class="quiet"
            type="button"
            @click="toggleStoredKey"
          >
            {{ cfg.llm.hasKey ? '移除已保存的密钥' : '撤销移除' }}
          </button>
        </div>
        <select
          v-if="models.length"
          aria-label="模型列表"
          @change="cfg.llm.model = ($event.target as HTMLSelectElement).value"
        >
          <option disabled selected>选择模型</option>
          <option v-for="model in models" :key="model">{{ model }}</option>
        </select>
        <div class="row wrap">
          <button type="button" @click="run('list')">
            <RefreshCw />{{ busy === 'list' ? '获取中…' : '获取模型列表' }}</button
          ><button type="button" @click="run('test')">
            <PlugZap />{{ busy === 'test' ? '测试中…' : '测试连接' }}</button
          ><span role="status" :class="{ error }">{{ error || status }}</span>
        </div>
      </section>
      <section class="panel stack">
        <h2 class="row"><Cpu />本地向量模型</h2>
        <div class="two">
          <label>模型<input v-model="cfg.embedding.model" readonly /></label>
          <label
            >模型目录<input v-model.trim="cfg.embedding.directory" placeholder="留空使用默认目录"
          /></label>
        </div>
        <small>通过 Candle 在本机建立检索索引。更换目录前，请确认模型与已有索引兼容。</small>
        <small>目录需包含本地模型文件。保存设置不会触发下载，也不会重建已有索引。</small>
      </section>
      <section class="panel stack">
        <h2 class="row"><ShieldCheck />隐私与数据</h2>
        <Exclusions />
        <label class="between"
          ><div>发送前脱敏<small>向云端发送前替换手机号、邮箱、链接等敏感信息。</small></div>
          <input type="checkbox" role="switch" v-model="cfg.privacy.masking"
        /></label>
        <label class="between"
          ><div>包含群聊<small>将群聊内容用于检索和心象。</small></div>
          <input type="checkbox" role="switch" v-model="cfg.privacy.includeGroups"
        /></label>
        <label class="between"
          ><div>
            每日记忆托盘提醒<small
              >每天巡检「那年今日」与长期未联系好友；系统通知隐藏聊天正文与姓名，同一天不重复推送。</small
            >
          </div>
          <input type="checkbox" role="switch" v-model="dailyMemoryEnabled"
        /></label>
        <label v-if="dailyMemoryEnabled" class="between">
          <div>渐淡提醒阈值（天）<small>历史高频好友连续超过该天数未联系时提醒（7–365 天）。</small></div>
          <input
            type="number"
            min="7"
            max="365"
            v-model.number="fadingDays"
            class="days-input"
            aria-label="渐淡提醒天数阈值"
          />
        </label>
      </section>
    </fieldset>
    <QuickSettings />
    <SystemGovernancePanel />
    <section class="panel stack update-card">
      <div class="between wrap">
        <div>
          <h2 class="row"><Sparkles />软件版本与更新</h2>
          <small>当前版本：v{{ updateInfo?.currentVersion || APP_VERSION }} · 仅在手动点击时联网检查 GitHub Releases</small>
        </div>
        <div class="row wrap">
          <button type="button" class="quiet" @click="app.openChangelog()">
            <Sparkles />查看本次更新公告
          </button>
          <button type="button" :disabled="checkingUpdate" @click="checkUpdate">
            <RefreshCw />{{ checkingUpdate ? '检查中…' : '检查更新' }}
          </button>
        </div>
      </div>

      <div
        v-if="updateInfo"
        class="update-banner stack"
        :class="{ fresh: updateInfo.hasUpdate }"
        role="status"
      >
        <div class="between wrap">
          <div>
            <strong>
              {{
                updateInfo.hasUpdate
                  ? `发现新版本：${updateInfo.releaseName}（v${updateInfo.latestVersion}）`
                  : `当前已是最新版本（v${updateInfo.currentVersion}）`
              }}
            </strong>
            <small v-if="updateInfo.publishedAt">
              · 发布于 {{ formatPublishedDate(updateInfo.publishedAt) }}
            </small>
          </div>
          <div class="row wrap">
            <button
              v-if="updateInfo.hasUpdate && updateInfo.installerAsset"
              type="button"
              class="primary"
              :disabled="downloadingUpdate"
              @click="downloadInApp"
            >
              <Download />{{ downloadingUpdate ? '下载校验中…' : '应用内下载安装包' }}
              <small v-if="updateInfo.installerAsset.size">
                ({{ formatBytesMb(updateInfo.installerAsset.size) }})
              </small>
            </button>
            <button
              v-if="downloadedUpdate"
              type="button"
              class="primary"
              @click="launchDownloaded"
            >
              <Play />立即安装
            </button>
            <button
              type="button"
              class="quiet"
              @click="openRelease(updateInfo.releaseUrl || RELEASES_PAGE_URL)"
            >
              <ExternalLink />前往发布页
            </button>
          </div>
        </div>
        <small v-if="updateInfo.expectedSha256">
          SHA-256 校验值已就绪（{{ updateInfo.expectedSha256.slice(0, 16) }}…），下载完成后将自动核验完整性。
        </small>
        <div v-if="downloadProgress" class="stack">
          <small>
            {{ downloadProgress.status }} · {{ downloadProgress.sourceLabel }} ·
            {{ Math.round(downloadProgress.percent) }}%
          </small>
          <progress max="100" :value="Math.round(downloadProgress.percent)" />
        </div>
        <small v-if="downloadedUpdate">
          已保存至：{{ downloadedUpdate.filePath }}
          {{ downloadedUpdate.verified ? '（SHA-256 校验通过）' : '' }}
        </small>
        <MarkdownStream
          v-if="updateInfo.releaseNotes"
          class="update-notes"
          :text="updateInfo.releaseNotes"
        />
      </div>

      <div v-if="updateError" class="between wrap" role="status">
        <span class="error">{{ updateError }}</span>
        <button type="button" class="quiet" @click="openRelease(RELEASES_PAGE_URL)">
          <ExternalLink />手动打开 Releases
        </button>
      </div>
    </section>
  </form>
  <Overlay v-if="confirmRemoval" title="移除已保存的密钥？" @close="confirmRemoval = false">
    <p>保存这次修改会清除原接口的密钥。再次使用原接口时需要重新填写。</p>
    <div class="actions">
      <button @click="confirmRemoval = false">返回编辑</button
      ><button class="danger" @click="run('save', true)">移除并保存</button>
    </div>
  </Overlay>
</template>
