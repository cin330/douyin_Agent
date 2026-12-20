<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import {
  FolderOpen,
  RotateCcw,
  Lock,
  Unlock,
  ShieldCheck,
  HardDrive,
  Trash2,
  Globe,
  Activity,
  MonitorCog,
  CheckCircle2,
  AlertTriangle,
  XCircle,
  Save,
} from '@lucide/vue'
import {
  bridge,
  demo,
  type DataLocationInfo,
  type DiagnosticsReport,
  type GovernanceSettings,
  type StorageUsageReport,
} from '../api/bridge'
import { failure, useApp } from '../stores/app'

const app = useApp()

// ———— 1. 自定义数据存放位置 ————
const dataLoc = ref<DataLocationInfo | null>(null)
const dataTargetInput = ref('')
const migrateExisting = ref(true)
const dataBusy = ref(false)
const dataMessage = ref('')
const dataError = ref('')

// ———— 2. 应用锁 ————
const curLockPwd = ref('')
const newLockPwd = ref('')
const confirmLockPwd = ref('')
const disablePwd = ref('')
const lockBusy = ref(false)
const lockError = ref('')
const autoLockMinutes = ref(0)
const windowsHelloEnabled = ref(false)

// ———— 3. 桌面行为、网络代理、更新镜像 ————
const gov = ref<GovernanceSettings>({
  desktop: { closeAction: 'ask', launchOnStartup: false },
  network: { mode: 'system', proxyUrl: '' },
  updater: { mirrors: [], verifySha256: true },
})
const mirrorsText = ref('')
const govBusy = ref(false)
const govStatus = ref('')
const govError = ref('')

// ———— 4. 存储空间透视与清理 ————
const storage = ref<StorageUsageReport | null>(null)
const storageBusy = ref(false)
const cleanupBusy = ref(false)
const storageMsg = ref('')

// ———— 5. 一键诊断自检 ————
const diag = ref<DiagnosticsReport | null>(null)
const diagBusy = ref(false)
const diagError = ref('')

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`
}

const maxCategoryBytes = computed(() => {
  const list = storage.value?.categories ?? []
  return Math.max(1, ...list.map((c) => c.bytes))
})

async function loadAll() {
  try {
    const [loc, lock, g, st] = await Promise.all([
      bridge.getDataLocation(),
      app.refreshLockStatus(),
      bridge.getGovernanceSettings(),
      bridge.getStorageUsage(),
    ])
    if (loc && typeof loc === 'object') {
      dataLoc.value = loc
      dataTargetInput.value = loc.customDir ?? loc.currentDir
    }
    if (lock && typeof lock === 'object') {
      autoLockMinutes.value = lock.autoLockMinutes
      windowsHelloEnabled.value = lock.windowsHelloEnabled
    }
    if (g && typeof g === 'object' && g.desktop && g.network && g.updater) {
      gov.value = g
      mirrorsText.value = g.updater.mirrors.join('\n')
    }
    if (st && typeof st === 'object') {
      storage.value = st
    }
  } catch (e) {
    dataError.value = failure(e)
  }
}

onMounted(() => {
  void loadAll()
})

async function pickDataDir() {
  try {
    const picked = await bridge.chooseDirectory('选择自定义数据存放目录')
    if (picked) {
      dataTargetInput.value = picked
      dataError.value = ''
    }
  } catch (e) {
    dataError.value = failure(e)
  }
}

async function applyDataLocation() {
  const target = dataTargetInput.value.trim()
  if (!target) {
    dataError.value = '请先选择或填写自定义数据存放目录的完整路径'
    return
  }
  dataBusy.value = true
  dataError.value = ''
  dataMessage.value = ''
  try {
    const res = await bridge.changeDataLocation(target, migrateExisting.value)
    dataLoc.value = await bridge.getDataLocation()
    storage.value = await bridge.getStorageUsage()
    await app.refresh()
    dataMessage.value =
      res.migratedFiles > 0
        ? `数据存放位置已切换至 ${res.currentDir}（已迁移 ${res.migratedFiles} 个文件，共 ${formatBytes(res.migratedBytes)}）`
        : `数据存放位置已切换至 ${res.currentDir}`
    app.toast('数据存放位置已生效')
  } catch (e) {
    dataError.value = failure(e)
  } finally {
    dataBusy.value = false
  }
}

async function resetDataLocation() {
  dataBusy.value = true
  dataError.value = ''
  dataMessage.value = ''
  try {
    const res = await bridge.resetDataLocation(migrateExisting.value)
    dataLoc.value = await bridge.getDataLocation()
    dataTargetInput.value = dataLoc.value.currentDir
    storage.value = await bridge.getStorageUsage()
    await app.refresh()
    dataMessage.value = `已恢复默认数据目录：${res.currentDir}`
    app.toast('已恢复默认数据存放位置')
  } catch (e) {
    dataError.value = failure(e)
  } finally {
    dataBusy.value = false
  }
}

async function saveLockPassword() {
  lockError.value = ''
  if (newLockPwd.value.length < 4) {
    lockError.value = '应用锁密码长度至少 4 个字符'
    return
  }
  if (newLockPwd.value !== confirmLockPwd.value) {
    lockError.value = '两次输入的新密码不一致'
    return
  }
  lockBusy.value = true
  try {
    app.lockStatus = await bridge.setAppLockPassword({
      currentPassword: app.lockStatus.configured ? curLockPwd.value : null,
      newPassword: newLockPwd.value,
      autoLockMinutes: autoLockMinutes.value,
      windowsHelloEnabled: windowsHelloEnabled.value,
    })
    curLockPwd.value = ''
    newLockPwd.value = ''
    confirmLockPwd.value = ''
    app.toast(app.lockStatus.configured ? '应用锁密码已保存' : '应用锁已更新')
  } catch (e) {
    lockError.value = failure(e)
  } finally {
    lockBusy.value = false
  }
}

async function saveLockPolicy() {
  lockError.value = ''
  lockBusy.value = true
  try {
    app.lockStatus = await bridge.updateAppLockSettings(
      autoLockMinutes.value,
      windowsHelloEnabled.value,
    )
    app.toast('应用锁策略已更新')
  } catch (e) {
    lockError.value = failure(e)
  } finally {
    lockBusy.value = false
  }
}

async function turnOffAppLock() {
  lockError.value = ''
  if (!disablePwd.value) {
    lockError.value = '关闭应用锁需要先输入当前密码'
    return
  }
  lockBusy.value = true
  try {
    app.lockStatus = await bridge.disableAppLock(disablePwd.value)
    disablePwd.value = ''
    app.toast('已关闭应用锁')
  } catch (e) {
    lockError.value = failure(e)
  } finally {
    lockBusy.value = false
  }
}

async function saveGovernance() {
  govBusy.value = true
  govError.value = ''
  govStatus.value = ''
  try {
    const mirrors = mirrorsText.value
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter(Boolean)
    const saved = await bridge.saveGovernanceSettings({
      desktop: { ...gov.value.desktop },
      network: { ...gov.value.network },
      updater: {
        mirrors,
        verifySha256: gov.value.updater.verifySha256,
      },
    })
    gov.value = saved
    mirrorsText.value = saved.updater.mirrors.join('\n')
    govStatus.value = demo ? '演示治理设置已保存' : '桌面行为、网络代理与更新镜像设置已保存'
    app.toast(govStatus.value)
  } catch (e) {
    govError.value = failure(e)
  } finally {
    govBusy.value = false
  }
}

async function refreshStorage() {
  storageBusy.value = true
  storageMsg.value = ''
  try {
    storage.value = await bridge.getStorageUsage()
  } catch (e) {
    storageMsg.value = failure(e)
  } finally {
    storageBusy.value = false
  }
}

async function cleanCache() {
  cleanupBusy.value = true
  storageMsg.value = ''
  try {
    const res = await bridge.clearReclaimableCache()
    storage.value = await bridge.getStorageUsage()
    storageMsg.value =
      res.removedFiles > 0
        ? `已安全清理 ${res.removedFiles} 个临时/日志文件，释放 ${formatBytes(res.freedBytes)}`
        : '当前没有需要清理的可再生缓存文件'
    app.toast(storageMsg.value)
  } catch (e) {
    storageMsg.value = failure(e)
  } finally {
    cleanupBusy.value = false
  }
}

async function startDiagnostics() {
  diagBusy.value = true
  diagError.value = ''
  try {
    diag.value = await bridge.runDiagnostics()
  } catch (e) {
    diagError.value = failure(e)
  } finally {
    diagBusy.value = false
  }
}
</script>

<template>
  <!-- 1. 自定义数据存放位置 -->
  <section class="panel stack">
    <div class="between wrap">
      <div>
        <h2 class="row"><FolderOpen />数据存放位置</h2>
        <small>自定义聊天数据库、配置、本地模型与原始记录的存储目录，支持一键安全迁移现有数据。</small>
      </div>
      <span v-if="dataLoc?.envOverridden" class="pill warn">已由环境变量 DOUYIN_AGENT_DATA_DIR 覆盖</span>
    </div>

    <div v-if="dataLoc" class="meta-line">
      <small>当前目录：<code>{{ dataLoc.currentDir }}</code></small>
      <small>默认目录：<code>{{ dataLoc.defaultDir }}</code></small>
    </div>

    <div class="row wrap path-row">
      <input
        v-model.trim="dataTargetInput"
        class="grow"
        placeholder="选择或输入自定义数据目录绝对路径（例如 D:\QiyuData）"
        :disabled="dataBusy || dataLoc?.envOverridden"
        aria-label="自定义数据存放路径"
      />
      <button
        v-if="!demo"
        type="button"
        :disabled="dataBusy || dataLoc?.envOverridden"
        @click="pickDataDir"
      >
        <FolderOpen />选择文件夹
      </button>
    </div>

    <label class="row">
      <input
        type="checkbox"
        v-model="migrateExisting"
        :disabled="dataBusy || dataLoc?.envOverridden"
      />
      <span>切换时将当前目录下的聊天库（app.db）、配置、密钥、心象与媒体文件一并迁移到新位置</span>
    </label>

    <div class="row wrap">
      <button
        type="button"
        class="primary"
        :disabled="dataBusy || dataLoc?.envOverridden || !dataTargetInput.trim()"
        @click="applyDataLocation"
      >
        <Save />{{ dataBusy ? '正在应用…' : '应用数据存放位置' }}
      </button>
      <button
        v-if="dataLoc?.customDir"
        type="button"
        class="quiet"
        :disabled="dataBusy || dataLoc?.envOverridden"
        @click="resetDataLocation"
      >
        <RotateCcw />恢复默认目录
      </button>
      <span v-if="dataError" class="error" role="alert">{{ dataError }}</span>
      <span v-else-if="dataMessage" role="status" class="ok-text">{{ dataMessage }}</span>
    </div>
  </section>

  <!-- 2. 本地应用锁与安全护盾 -->
  <section class="panel stack">
    <div class="between wrap">
      <div>
        <h2 class="row"><Lock />本地应用锁与隐私护盾</h2>
        <small>启用后启动应用需验证密码或 Windows Hello；锁定时同步挂起桌面数据接口与本地只读 MCP。</small>
      </div>
      <div class="row wrap">
        <span class="pill" :class="app.lockStatus.configured ? 'ok' : 'muted'">
          {{ app.lockStatus.configured ? '已开启应用锁' : '未启用' }}
        </span>
        <button
          v-if="app.lockStatus.configured"
          type="button"
          :disabled="lockBusy"
          @click="app.lockNow()"
        >
          <Lock />立即锁定
        </button>
      </div>
    </div>

    <div class="two">
      <label v-if="app.lockStatus.configured">
        当前应用密码
        <input
          type="password"
          v-model="curLockPwd"
          autocomplete="current-password"
          placeholder="修改密码时必填"
          :disabled="lockBusy"
        />
      </label>
      <label>
        {{ app.lockStatus.configured ? '新应用密码' : '设置应用密码（至少 4 位）' }}
        <input
          type="password"
          v-model="newLockPwd"
          autocomplete="new-password"
          placeholder="输入新密码"
          :disabled="lockBusy"
        />
      </label>
      <label>
        确认新密码
        <input
          type="password"
          v-model="confirmLockPwd"
          autocomplete="new-password"
          placeholder="再次输入新密码"
          :disabled="lockBusy"
        />
      </label>
    </div>

    <div class="two">
      <label>
        空闲自动锁定
        <select v-model.number="autoLockMinutes" :disabled="lockBusy">
          <option :value="0">仅手动锁定</option>
          <option :value="5">无操作 5 分钟后锁定</option>
          <option :value="15">无操作 15 分钟后锁定</option>
          <option :value="30">无操作 30 分钟后锁定</option>
        </select>
      </label>
      <label class="between">
        <div>
          允许 Windows Hello 解锁
          <small>
            {{
              app.lockStatus.windowsHelloSupported
                ? '使用指纹、人脸或系统 PIN 快捷解锁，失败时自动回退至密码。'
                : '当前操作系统不支持 Windows Hello。'
            }}
          </small>
        </div>
        <input
          type="checkbox"
          role="switch"
          v-model="windowsHelloEnabled"
          :disabled="lockBusy || !app.lockStatus.windowsHelloSupported"
        />
      </label>
    </div>

    <div class="row wrap">
      <button type="button" class="primary" :disabled="lockBusy" @click="saveLockPassword">
        <ShieldCheck />{{ app.lockStatus.configured ? '修改密码并保存' : '开启应用锁' }}
      </button>
      <button
        v-if="app.lockStatus.configured"
        type="button"
        :disabled="lockBusy"
        @click="saveLockPolicy"
      >
        仅保存锁定策略
      </button>
    </div>

    <div v-if="app.lockStatus.configured" class="row wrap disable-row">
      <input
        type="password"
        v-model="disablePwd"
        autocomplete="current-password"
        placeholder="输入当前密码以关闭应用锁"
        :disabled="lockBusy"
      />
      <button type="button" class="danger" :disabled="lockBusy || !disablePwd" @click="turnOffAppLock">
        <Unlock />关闭应用锁
      </button>
    </div>
    <p v-if="lockError" class="error" role="alert">{{ lockError }}</p>
  </section>

  <!-- 3. 桌面行为、网络代理与更新加速镜像 -->
  <section class="panel stack">
    <div class="between wrap">
      <div>
        <h2 class="row"><MonitorCog />桌面行为、网络代理与更新镜像</h2>
        <small>统一作用于对话模型、精排、模型下载与版本更新；代理与镜像均在本地校验协议安全。</small>
      </div>
      <button type="button" class="primary" :disabled="govBusy" @click="saveGovernance">
        <Save />{{ govBusy ? '保存中…' : '保存系统设置' }}
      </button>
    </div>

    <div class="two">
      <label>
        关闭主窗口行为
        <select v-model="gov.desktop.closeAction" :disabled="govBusy">
          <option value="ask">每次询问（最小化到托盘或退出）</option>
          <option value="tray">直接最小化到系统托盘</option>
          <option value="exit">直接退出程序</option>
        </select>
      </label>
      <label class="between">
        <div>
          开机自动启动
          <small>仅写入当前用户级自启项（HKCU），无需管理员权限。</small>
        </div>
        <input type="checkbox" role="switch" v-model="gov.desktop.launchOnStartup" :disabled="govBusy" />
      </label>
    </div>

    <div class="two">
      <label>
        <span class="row"><Globe />网络代理模式</span>
        <select v-model="gov.network.mode" :disabled="govBusy">
          <option value="system">跟随系统代理（默认）</option>
          <option value="direct">直连（忽略系统代理）</option>
          <option value="custom">自定义代理</option>
        </select>
      </label>
      <label v-if="gov.network.mode === 'custom'">
        自定义代理地址
        <input
          v-model.trim="gov.network.proxyUrl"
          placeholder="http://127.0.0.1:7890 或 socks5://127.0.0.1:1080"
          :disabled="govBusy"
        />
      </label>
    </div>

    <label>
      国内 GitHub 更新加速镜像（每行一个 HTTPS 前缀，留空则直连官方源；镜像异常自动回退官方）
      <textarea
        v-model="mirrorsText"
        rows="2"
        placeholder="例如：https://ghfast.top"
        :disabled="govBusy"
      />
    </label>
    <label class="between">
      <div>
        安装包 SHA-256 强制校验
        <small>当发布页附带 SHA256SUMS.txt 时自动核对哈希，发现异常立即丢弃并切换备用源。</small>
      </div>
      <input type="checkbox" role="switch" v-model="gov.updater.verifySha256" :disabled="govBusy" />
    </label>

    <p v-if="govError" class="error" role="alert">{{ govError }}</p>
    <p v-else-if="govStatus" class="ok-text" role="status">{{ govStatus }}</p>
  </section>

  <!-- 4. 存储空间透视与一键清理缓存 -->
  <section class="panel stack">
    <div class="between wrap">
      <div>
        <h2 class="row"><HardDrive />存储空间透视</h2>
        <small v-if="storage">
          总计占用 {{ formatBytes(storage.totalBytes) }} · 可安全释放缓存
          {{ formatBytes(storage.reclaimableBytes) }}
        </small>
      </div>
      <div class="row wrap">
        <button type="button" class="quiet" :disabled="storageBusy" @click="refreshStorage">
          {{ storageBusy ? '扫描中…' : '重新扫描' }}
        </button>
        <button
          type="button"
          :disabled="cleanupBusy || !storage?.reclaimableBytes"
          @click="cleanCache"
        >
          <Trash2 />{{ cleanupBusy ? '清理中…' : '一键清理可再生缓存' }}
        </button>
      </div>
    </div>

    <div v-if="storage" class="storage-list stack">
      <div v-for="cat in storage.categories" :key="cat.id" class="storage-item">
        <div class="between wrap">
          <div class="row wrap">
            <strong>{{ cat.label }}</strong>
            <span class="pill" :class="cat.reclaimable ? 'warn' : 'muted'">
              {{ cat.reclaimable ? '含可清理缓存' : '核心受保护' }}
            </span>
          </div>
          <span>{{ formatBytes(cat.bytes) }} · {{ cat.fileCount }} 个文件</span>
        </div>
        <div class="bar-track">
          <div
            class="bar-fill"
            :style="{ width: Math.max(2, Math.round((cat.bytes / maxCategoryBytes) * 100)) + '%' }"
          />
        </div>
        <small>{{ cat.description }}</small>
      </div>
    </div>
    <p v-if="storageMsg" role="status">{{ storageMsg }}</p>
  </section>

  <!-- 5. 一键诊断自检探针 -->
  <section class="panel stack">
    <div class="between wrap">
      <div>
        <h2 class="row"><Activity />一键系统诊断自检</h2>
        <small>逐项检查数据目录与数据库完整性、本地模型精度、采集运行库、网络代理与全局快捷键。</small>
      </div>
      <button type="button" :disabled="diagBusy" @click="startDiagnostics">
        <Activity />{{ diagBusy ? '诊断中…' : '运行全链路自检' }}
      </button>
    </div>

    <p v-if="diagError" class="error" role="alert">{{ diagError }}</p>

    <div v-if="diag" class="diag-list stack">
      <div v-for="item in diag.items" :key="item.id" class="diag-item" :class="item.status">
        <div class="between wrap">
          <div class="row">
            <CheckCircle2 v-if="item.status === 'ok'" class="icon-ok" />
            <AlertTriangle v-else-if="item.status === 'warn'" class="icon-warn" />
            <XCircle v-else class="icon-err" />
            <strong>{{ item.title }}</strong>
          </div>
          <span class="pill" :class="item.status">
            {{ item.status === 'ok' ? '正常' : item.status === 'warn' ? '需注意' : '异常' }}
          </span>
        </div>
        <p class="diag-summary">{{ item.summary }}</p>
        <small v-if="item.detail">{{ item.detail }}</small>
        <small v-if="item.fixHint" class="fix-hint">建议：{{ item.fixHint }}</small>
      </div>
    </div>
  </section>
</template>

<style scoped>
.meta-line {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.meta-line code {
  font-size: 0.85em;
  word-break: break-all;
}
.path-row .grow {
  flex: 1 1 280px;
}
.disable-row {
  padding-top: 8px;
  border-top: 1px solid var(--border);
}
.ok-text {
  color: var(--ok, #16a34a);
  font-size: 0.9rem;
}
.pill {
  font-size: 0.78rem;
  padding: 2px 8px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--ink) 8%, transparent);
}
.pill.ok {
  background: rgba(22, 163, 74, 0.14);
  color: #15803d;
}
.pill.warn {
  background: rgba(234, 179, 8, 0.16);
  color: #a16207;
}
.pill.error {
  background: rgba(220, 38, 38, 0.14);
  color: #b91c1c;
}
.storage-item {
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.bar-track {
  height: 6px;
  border-radius: 999px;
  background: color-mix(in srgb, var(--ink) 10%, transparent);
  overflow: hidden;
}
.bar-fill {
  height: 100%;
  border-radius: 999px;
  background: var(--accent);
}
.diag-item {
  padding: 12px 14px;
  border-radius: 12px;
  border: 1px solid var(--border);
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.diag-summary {
  margin: 2px 0 0;
  font-size: 0.92rem;
}
.fix-hint {
  color: var(--accent);
}
.icon-ok {
  color: #16a34a;
}
.icon-warn {
  color: #ca8a04;
}
.icon-err {
  color: #dc2626;
}
</style>
