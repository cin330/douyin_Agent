<script setup lang="ts">
import { ref } from 'vue'
import { Lock, Fingerprint, ShieldAlert, KeyRound } from '@lucide/vue'
import { bridge, type AppLockStatus } from '../api/bridge'
import { failure, useApp } from '../stores/app'

const props = defineProps<{
  status: AppLockStatus
}>()
const emit = defineEmits<{
  unlocked: [status: AppLockStatus]
}>()

const app = useApp()
const password = ref('')
const busy = ref(false)
const error = ref('')
const forgotOpen = ref(false)
const forgotConfirmed = ref(false)

async function unlockWithPassword() {
  if (busy.value) return
  if (!password.value) {
    error.value = '请输入应用锁密码'
    return
  }
  busy.value = true
  error.value = ''
  try {
    const next = await bridge.unlockAppWithPassword(password.value)
    password.value = ''
    emit('unlocked', next)
  } catch (e) {
    error.value = failure(e)
  } finally {
    busy.value = false
  }
}

async function unlockWithHello() {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    const next = await bridge.unlockAppWithWindowsHello()
    emit('unlocked', next)
  } catch (e) {
    error.value = failure(e)
  } finally {
    busy.value = false
  }
}

async function confirmForgotReset() {
  if (!forgotConfirmed.value || busy.value) return
  busy.value = true
  error.value = ''
  try {
    await bridge.forgotAppLockReset(true)
    const next = await bridge.getAppLockStatus()
    forgotOpen.value = false
    forgotConfirmed.value = false
    app.toast('应用锁已安全重置：已清除保存的 API Key 与采集 Cookie，聊天记录已完整保留')
    emit('unlocked', next)
  } catch (e) {
    error.value = failure(e)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <div class="lock-backdrop" role="dialog" aria-modal="true" aria-label="栖语应用锁">
    <div class="lock-card panel stack">
      <div class="lock-head">
        <div class="lock-icon"><Lock /></div>
        <h2>栖语已锁定</h2>
        <p class="muted">本机数据与本地 MCP 访问均已挂起，请验证身份后继续使用。</p>
      </div>

      <form v-if="!forgotOpen" class="stack" @submit.prevent="unlockWithPassword">
        <label>
          应用密码
          <input
            type="password"
            v-model="password"
            autocomplete="current-password"
            placeholder="输入应用锁密码"
            autofocus
            :disabled="busy"
          />
        </label>
        <p v-if="error" class="error" role="alert">{{ error }}</p>
        <button type="submit" class="primary" :disabled="busy || !password">
          <KeyRound />{{ busy ? '验证中…' : '解锁栖语' }}
        </button>
        <button
          v-if="props.status.windowsHelloEnabled && props.status.windowsHelloSupported"
          type="button"
          :disabled="busy"
          @click="unlockWithHello"
        >
          <Fingerprint />使用 Windows Hello 解锁
        </button>
        <button type="button" class="quiet" :disabled="busy" @click="forgotOpen = true">
          忘记密码？安全重置应用锁
        </button>
      </form>

      <div v-else class="stack forgot-box">
        <div class="row forgot-title">
          <ShieldAlert /><strong>忘记密码安全重置</strong>
        </div>
        <p class="muted">
          为防止未授权绕过保护，重置应用锁会<strong>立即清除</strong>已保存的模型 API Key 与抖音采集
          Cookie，需要您解锁后重新填写；<strong>所有本地聊天记录、心象与年度报告均会完整保留</strong>。
        </p>
        <label class="row">
          <input type="checkbox" v-model="forgotConfirmed" :disabled="busy" />
          <span>我已知晓将清除已保存的 API Key 与采集 Cookie，确认重置应用锁</span>
        </label>
        <p v-if="error" class="error" role="alert">{{ error }}</p>
        <div class="row wrap">
          <button type="button" :disabled="busy" @click="forgotOpen = false; forgotConfirmed = false">
            返回输入密码
          </button>
          <button
            type="button"
            class="danger"
            :disabled="busy || !forgotConfirmed"
            @click="confirmForgotReset"
          >
            {{ busy ? '重置中…' : '确认安全重置' }}
          </button>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.lock-backdrop {
  position: fixed;
  inset: 0;
  z-index: 9999;
  display: grid;
  place-items: center;
  padding: 24px;
  background: color-mix(in srgb, var(--bg) 76%, transparent);
  backdrop-filter: blur(22px) saturate(135%);
}
.lock-card {
  width: min(420px, 100%);
  padding: 28px;
  box-shadow: 0 24px 64px rgba(15, 23, 42, 0.22);
}
.lock-head {
  text-align: center;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
}
.lock-icon {
  width: 52px;
  height: 52px;
  border-radius: 16px;
  display: grid;
  place-items: center;
  background: color-mix(in srgb, var(--accent) 16%, transparent);
  color: var(--accent);
}
.lock-head h2 {
  margin: 0;
}
.lock-head p {
  margin: 0;
  font-size: 0.9rem;
}
.forgot-title {
  color: var(--danger, #dc2626);
}
.forgot-box p {
  margin: 0;
  line-height: 1.6;
  font-size: 0.9rem;
}
</style>
