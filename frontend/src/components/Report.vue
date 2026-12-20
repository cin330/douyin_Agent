<script setup lang="ts">
import { ref, watch, computed } from 'vue'
import AnnualStory from './AnnualStory.vue'
import { Download } from '@lucide/vue'
import StoryExport from './StoryExport.vue'
import { bridge, demo, storyFiles } from '../api/bridge'
import { failure, useApp } from '../stores/app'
const app = useApp()
const legacy = ref(false),
  confirming = ref(false),
  exportError = ref('')
watch(confirming, () => {
  exportError.value = ''
})
const year = computed(() => app.year ?? app.overview?.years[0])
const html = ref(''),
  error = ref(''),
  busy = ref(false)
watch(
  [year, legacy],
  async ([y, visible], _, onCleanup) => {
    let stale = false
    onCleanup(() => {
      stale = true
    })
    html.value = error.value = ''
    if (y == null) {
      error.value = '没有可用年份，请先导入有时间记录的消息。'
      return
    }
    if (!visible) return
    try {
      const result = await bridge.getReport(y)
      if (!stale) html.value = result
    } catch (e) {
      if (!stale) error.value = failure(e)
    }
  },
  { immediate: true },
)
async function save() {
  if (year.value == null || busy.value) return
  const selected = year.value
  exportError.value = ''
  busy.value = true
  try {
    const saved = demo
      ? await storyFiles.save(
          '拾光-' + selected + '-演示.html',
          new Blob([html.value], { type: 'text/html' }),
        )
      : await bridge.exportReport(selected)
    confirming.value = false
    app.toast('已导出到 ' + saved)
  } catch (e) {
    exportError.value = failure(e)
  } finally {
    busy.value = false
  }
}
</script>
<template>
  <AnnualStory v-if="year != null && !legacy" :year="year" />
  <button v-if="year != null" class="quiet" @click="legacy = !legacy">
    {{ legacy ? '返回年度故事' : '查看全员 HTML 报告（含原始信息）' }}
  </button>
  <section v-if="legacy || year == null" class="panel stack">
    <div class="between wrap">
      <h2>{{ year != null ? '拾光 · ' + year : '拾光' }}</h2>
      <button class="primary" :disabled="year == null || !html || busy" @click="confirming = true">
        <Download />导出离线 HTML
      </button>
    </div>
    <StoryExport
      v-if="confirming"
      html
      :count="1"
      :busy="busy"
      :error="exportError"
      @close="confirming = false"
      @directory-changed="exportError = ''"
      @confirm="save"
    />
    <iframe
      v-if="html"
      sandbox=""
      title="拾光预览"
      :srcdoc="
        `<meta http-equiv=&quot;Content-Security-Policy&quot; content=&quot;default-src 'none'; style-src 'unsafe-inline'; img-src data:&quot;>` +
        html
      "
    ></iframe>
    <p v-else>{{ error || '正在准备拾光…' }}</p>
  </section>
</template>
