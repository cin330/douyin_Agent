<script setup lang="ts">
import { ref, watch, computed } from 'vue'
import AnnualStory from './AnnualStory.vue'
import { Download } from '@lucide/vue'
import { bridge, demo } from '../api/bridge'
import { failure, useApp } from '../stores/app'
const app = useApp()
const legacy = ref(false)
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
  busy.value = true
  try {
    await bridge.exportReport(selected)
    app.toast(demo ? '已开始下载拾光演示报告' : '拾光 · ' + selected + ' 已导出到本机报告目录。')
  } catch (e) {
    app.toast(failure(e))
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
  <section v-if="legacy || year == null" class="panel">
    <div class="between">
      <h2>{{ year != null ? '拾光 · ' + year : '拾光' }}</h2>
      <button class="primary" :disabled="year == null || !html || busy" @click="save">
        <Download />导出离线 HTML
      </button>
    </div>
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
