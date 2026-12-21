<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { ShieldAlert, Scale, CheckCircle2, LogOut } from '@lucide/vue'
import {
  DISCLAIMER_CLAUSES,
  DISCLAIMER_TITLE,
  DISCLAIMER_VERSION,
  FREE_WARNING_TEXT,
} from '../disclaimer'

const props = defineProps<{
  required?: boolean
}>()

const emit = defineEmits<{
  accept: []
  decline: []
  close: []
}>()

const dialog = ref<HTMLDialogElement>()
const agreed = ref(false)
const declinedNotice = ref(false)

onMounted(() => {
  if (typeof dialog.value?.showModal === 'function') {
    dialog.value.showModal()
  } else {
    dialog.value?.setAttribute('open', '')
  }
})

function onCancel(e: Event) {
  if (props.required) {
    e.preventDefault()
    return
  }
  emit('close')
}

function onBackdropClick(e: MouseEvent) {
  if (props.required) return
  if (e.target === dialog.value) emit('close')
}

function handleDecline() {
  declinedNotice.value = true
  emit('decline')
}

function handleAccept() {
  if (props.required && !agreed.value) return
  emit('accept')
}
</script>

<template>
  <dialog
    ref="dialog"
    class="disclaimer-dialog"
    aria-labelledby="disclaimer-title"
    @cancel="onCancel"
    @click="onBackdropClick"
  >
    <div class="disclaimer-head between wrap">
      <div class="row">
        <Scale class="head-icon" />
        <div>
          <h2 id="disclaimer-title">{{ DISCLAIMER_TITLE }}</h2>
          <small>版本 {{ DISCLAIMER_VERSION }} · MIT 开源协议 · 作者 mytu（qi_yu@immytu.shop）</small>
        </div>
      </div>
      <button v-if="!required" type="button" class="quiet" @click="emit('close')">关闭</button>
    </div>

    <div class="free-alert" role="alert">
      <div class="row free-alert-title">
        <ShieldAlert />
        <strong>永久完全免费防骗声明 · 付费的都是骗子</strong>
      </div>
      <p>{{ FREE_WARNING_TEXT }}</p>
    </div>

    <div class="clause-scroll">
      <section v-for="item in DISCLAIMER_CLAUSES" :key="item.title" class="clause-item">
        <h3>{{ item.title }}</h3>
        <p>{{ item.body }}</p>
      </section>
    </div>

    <div class="disclaimer-foot stack">
      <label v-if="required" class="agree-row row">
        <input type="checkbox" v-model="agreed" />
        <span>
          我已完整阅读并同意以上《使用协议与免责声明》（含 MIT 开源许可及完全免费声明），承诺仅用于合法的个人数据备份与学习研究，自行承担全部使用风险。
        </span>
      </label>
      <p v-if="declinedNotice" class="decline-tip">
        您选择了不同意本协议，请关闭窗口并卸载停止使用本软件。
      </p>
      <div class="actions">
        <template v-if="required">
          <button type="button" class="danger" @click="handleDecline">
            <LogOut />不同意并退出
          </button>
          <button type="button" class="primary" :disabled="!agreed" @click="handleAccept">
            <CheckCircle2 />同意并进入栖语
          </button>
        </template>
        <button v-else type="button" class="primary" @click="emit('close')">我已知晓</button>
      </div>
    </div>
  </dialog>
</template>

<style scoped>
.disclaimer-dialog {
  width: min(680px, calc(100vw - 32px));
  max-height: min(86vh, 760px);
  padding: 22px 24px;
  border-radius: 20px;
  border: 1px solid var(--line);
  background: var(--bg);
  color: var(--text);
  display: flex;
  flex-direction: column;
  gap: 14px;
  box-shadow: 0 24px 64px rgba(15, 23, 42, 0.28);
}
.disclaimer-dialog::backdrop {
  background: rgba(15, 23, 42, 0.56);
  backdrop-filter: blur(6px);
}
.head-icon {
  color: var(--accent);
  width: 24px;
  height: 24px;
  flex-shrink: 0;
}
.disclaimer-head h2 {
  margin: 0;
  font-size: 18px;
}
.disclaimer-head small {
  color: var(--muted);
  font-size: 12px;
}
.free-alert {
  padding: 12px 14px;
  border-radius: 14px;
  background: color-mix(in srgb, #ef4444 12%, var(--card));
  border: 1px solid color-mix(in srgb, #ef4444 38%, transparent);
  display: grid;
  gap: 6px;
}
.free-alert-title {
  color: #dc2626;
  font-size: 14px;
}
[data-theme='dark'] .free-alert-title {
  color: #fca5a5;
}
.free-alert p {
  margin: 0;
  font-size: 13px;
  line-height: 1.6;
}
.clause-scroll {
  overflow-y: auto;
  min-height: 0;
  flex: 1;
  display: grid;
  gap: 10px;
  padding-right: 6px;
}
.clause-item {
  padding: 11px 14px;
  border-radius: 12px;
  background: var(--card);
  border: 1px solid var(--line);
}
.clause-item h3 {
  margin: 0 0 4px;
  font-size: 13.5px;
  font-weight: 600;
  color: var(--text);
}
.clause-item p {
  margin: 0;
  font-size: 12.8px;
  line-height: 1.65;
  color: var(--muted);
}
.disclaimer-foot {
  gap: 10px;
  padding-top: 8px;
  border-top: 1px solid var(--line);
}
.agree-row {
  align-items: flex-start;
  gap: 8px;
  font-size: 13px;
  line-height: 1.5;
  cursor: pointer;
}
.agree-row input {
  margin-top: 3px;
  flex-shrink: 0;
}
.decline-tip {
  margin: 0;
  font-size: 12.5px;
  color: var(--red);
}
.actions {
  display: flex;
  justify-content: flex-end;
  gap: 10px;
  flex-wrap: wrap;
}
</style>
