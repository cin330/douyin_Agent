<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { demo } from '../api/bridge'

const DEFAULT_SHORTCUT = 'Ctrl+Alt+R'
const key = ref(DEFAULT_SHORTCUT),
  current = ref(''),
  error = ref(''),
  busy = ref(false)
async function bind(save = false) {
  busy.value = true
  error.value = ''
  try {
    const bound = await invoke<string | null>('quick_shortcut', save ? { key: key.value } : {})
    if (!bound) error.value = '快捷键已被占用或不可用，请更换组合。'
    else current.value = key.value = bound
  } catch (e) {
    error.value = String(e)
  } finally {
    busy.value = false
  }
}
function resetDefault() {
  key.value = DEFAULT_SHORTCUT
  void bind(true)
}
onMounted(() => {
  if (!demo) void bind()
})
</script>
<template>
  <section class="panel stack">
    <div class="between">
      <h2>随手帮回</h2>
      <strong>{{ demo ? '仅桌面端可用' : current || '未绑定' }}</strong>
    </div>
    <small
      >默认 {{ DEFAULT_SHORTCUT }}，可自定义组合（如
      Ctrl+Shift+R）。复制消息后按快捷键，仅在唤起时读取文本；按当前模型与脱敏设置生成回复，不会自动发送。</small
    >
    <div v-if="!demo" class="row wrap">
      <input
        aria-label="随手帮回快捷键"
        v-model.trim="key"
        placeholder="Ctrl+Alt+R"
        @keydown.enter.prevent="bind(true)"
      />
      <button type="button" :disabled="busy" @click="bind(true)">应用快捷键</button>
      <button type="button" class="quiet" :disabled="busy" @click="resetDefault">恢复默认</button>
    </div>
    <small class="error" role="alert" v-if="error">{{ error }}</small>
  </section>
</template>
