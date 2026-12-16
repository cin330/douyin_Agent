<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { Sparkles, Save } from '@lucide/vue'
import { bridge } from '../api/bridge'
import { failure, useApp } from '../stores/app'
import MarkdownStream from './MarkdownStream.vue'
import Overlay from './Overlay.vue'
const app = useApp()
const estimate = ref(''),
  error = ref(''),
  saved = ref(''),
  confirm = ref(false),
  loading = ref(true)
const text = computed({
  get: () => app.profileDraft ?? saved.value,
  set: (value: string) => {
    app.profileDraft = value === saved.value ? undefined : value
  },
})
const blocked = computed(() => loading.value || app.savingProfile || app.busy || !!error.value)
async function load() {
  const version = app.profileVersion
  loading.value = true
  error.value = ''
  try {
    const result = await bridge.getProfile()
    if (version !== app.profileVersion) return
    saved.value = result.text
    estimate.value = result.estimate
  } catch (e) {
    if (version === app.profileVersion) error.value = failure(e)
  } finally {
    if (version === app.profileVersion) loading.value = false
  }
}
watch(() => app.profileVersion, load, { immediate: true })
async function save() {
  if (blocked.value) return
  app.savingProfile = true
  try {
    await bridge.saveProfile(text.value)
    saved.value = text.value
    app.profileDraft = undefined
    app.profileVersion++
    app.toast('个人画像已保存')
  } catch (e) {
    app.toast(failure(e))
  } finally {
    app.savingProfile = false
  }
}
function generate() {
  confirm.value = false
  void app.start({ kind: 'profile' })
}
</script>
<template>
  <section class="panel stack">
    <div class="between">
      <h2>个人画像</h2>
      <div class="row">
        <button :disabled="blocked" @click="confirm = true"><Sparkles />生成画像</button>
        <button class="primary" :disabled="blocked || text === saved" @click="save"><Save />保存</button>
      </div>
    </div>
    <p v-if="error" class="error">{{ error }} <button @click="load">重新读取</button></p>
    <p v-else-if="loading" role="status">正在读取个人画像…</p>
    <div v-else class="two">
      <label
        >编辑 Markdown<textarea
          v-model="text"
          :disabled="blocked"
          rows="15"
          placeholder="在这里补充个人信息，或点击「生成画像」。"
        ></textarea>
      </label>
      <div>实时预览<MarkdownStream class="profile-preview" :text="text || '等待添加内容…'" /></div>
    </div>
    <div v-if="!loading && !error && text !== saved" class="between wrap">
      <small>有未保存的修改。关闭应用或刷新页面后将丢失。</small>
      <button class="quiet" :disabled="blocked" @click="app.profileDraft = undefined">
        恢复已保存版本
      </button>
    </div>
    <small>生成预估 · {{ estimate || '暂无估算' }}。重新生成将保留已保存的「手动补充」章节。</small>
  </section>
  <Overlay v-if="confirm" title="生成个人画像" @close="confirm = false">
    <p>
      将使用当前模型总结聊天片段，覆盖现有画像及未保存的编辑。使用云端模型时，片段将按隐私设置发送给服务商。
    </p>
    <small>{{ estimate }}</small>
    <div class="actions">
      <button @click="confirm = false">取消</button
      ><button class="primary" @click="generate">开始生成</button>
    </div>
  </Overlay>
</template>
