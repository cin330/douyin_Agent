<script setup lang="ts">
import { ref, watch, computed, onMounted } from 'vue'
import AnnualStory from './AnnualStory.vue'
import { Download, FolderOpen, RotateCcw } from '@lucide/vue'
import { bridge, demo, type StoryExportDir } from '../api/bridge'
import { failure, useApp } from '../stores/app'
const app = useApp()
const legacy = ref(false)
const year = computed(() => app.year ?? app.overview?.years[0])
const html = ref(''),
  error = ref(''),
  busy = ref(false),
  exportDir = ref<StoryExportDir>()

const displayExportDir = computed(() =>
  demo
    ? '浏览器默认下载目录'
    : (exportDir.value?.customDir ?? exportDir.value?.effectiveDir ?? '本机默认报告目录'),
)

async function refreshExportDir() {
  try {
    exportDir.value = await bridge.getStoryExportDir()
  } catch {
    // 兼容未提供命令的测试桩
  }
}

onMounted(() => {
  void refreshExportDir()
})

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
    void refreshExportDir()
    try {
      const result = await bridge.getReport(y)
      if (!stale) html.value = result
    } catch (e) {
      if (!stale) error.value = failure(e)
    }
  },
  { immediate: true },
)

async function pickExportDir() {
  if (demo) return
  try {
    const picked = await bridge.chooseDirectory('选择拾光导出位置')
    if (!picked) return
    exportDir.value = await bridge.setStoryExportDir(picked)
    app.toast('拾光导出位置已设置为：' + exportDir.value.effectiveDir)
  } catch (e) {
    app.toast(failure(e))
  }
}

async function resetExportDir() {
  if (demo) return
  try {
    exportDir.value = await bridge.setStoryExportDir(null)
    app.toast('已恢复默认拾光导出位置')
  } catch (e) {
    app.toast(failure(e))
  }
}

async function save() {
  if (year.value == null || busy.value) return
  const selected = year.value
  busy.value = true
  try {
    const saved = await bridge.exportReport(selected, exportDir.value?.customDir ?? undefined)
    app.toast(
      demo
        ? '已开始下载拾光演示报告'
        : saved
          ? '拾光 · ' + selected + ' 已导出至：' + saved
          : '拾光 · ' + selected + ' 已导出到本机报告目录。',
    )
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
  <section v-if="legacy || year == null" class="panel stack">
    <div class="between wrap">
      <h2>{{ year != null ? '拾光 · ' + year : '拾光' }}</h2>
      <div class="row wrap">
        <button v-if="!demo" type="button" class="quiet" @click="pickExportDir">
          <FolderOpen />自定义导出位置
        </button>
        <button
          v-if="!demo && exportDir?.customDir"
          type="button"
          class="quiet"
          @click="resetExportDir"
        >
          <RotateCcw />恢复默认
        </button>
        <button class="primary" :disabled="year == null || !html || busy" @click="save">
          <Download />导出离线 HTML
        </button>
      </div>
    </div>
    <small v-if="!demo">当前导出位置：{{ displayExportDir }}</small>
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
