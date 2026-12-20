<script setup lang="ts">
import { computed, onMounted, ref, watchEffect } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { Download, FolderOpen, RotateCcw, ShieldCheck } from '@lucide/vue'
import { bridge, demo, type StoryExportDir } from '../api/bridge'
import { failure, useApp } from '../stores/app'
import { aiShareFilename, drawAiShareCard } from '../aiShare'
import Overlay from './Overlay.vue'

const props = defineProps<{
  question: string
  answer: string
  sourceCount: number
  contactNames: string[]
}>()

const emit = defineEmits<{ close: [] }>()
const app = useApp()

const hideQuestion = ref(false)
const maskContacts = ref(true)
const maskSensitive = ref(true)
const busy = ref(false)
const replacements = ref(0)
const canvasRef = ref<HTMLCanvasElement>()
const exportDir = ref<StoryExportDir>()

const displayDir = computed(() =>
  demo
    ? '浏览器默认下载目录'
    : (exportDir.value?.customDir ?? exportDir.value?.effectiveDir ?? '本机默认报告目录'),
)

onMounted(async () => {
  try {
    exportDir.value = await bridge.getStoryExportDir()
  } catch {
    // 读取失败时回退默认报告目录展示
  }
})

watchEffect(
  () => {
    const el = canvasRef.value
    if (!el) return
    const res = drawAiShareCard(el, {
      question: props.question,
      answer: props.answer,
      contactNames: props.contactNames,
      sourceCount: props.sourceCount,
      hideQuestion: hideQuestion.value,
      maskContacts: maskContacts.value,
      maskSensitive: maskSensitive.value,
      dark: app.dark,
    })
    replacements.value = res.replacements
  },
  { flush: 'post' },
)

async function pickExportDir() {
  if (demo) return
  try {
    const picked = await bridge.chooseDirectory('选择分享图与拾光导出位置')
    if (!picked) return
    exportDir.value = await bridge.setStoryExportDir(picked)
    app.toast('已更新导出位置：' + exportDir.value.effectiveDir)
  } catch (e) {
    app.toast(failure(e))
  }
}

async function resetExportDir() {
  if (demo) return
  try {
    exportDir.value = await bridge.setStoryExportDir(null)
    app.toast('已恢复默认导出位置')
  } catch (e) {
    app.toast(failure(e))
  }
}

async function exportPng() {
  const el = canvasRef.value
  if (!el || busy.value) return
  busy.value = true
  try {
    const name = aiShareFilename()
    const png = await new Promise<Blob>((resolve, reject) =>
      el.toBlob((b) => (b ? resolve(b) : reject(Error('无法生成分享图片'))), 'image/png'),
    )
    if (demo) {
      const a = document.createElement('a')
      a.href = URL.createObjectURL(png)
      a.download = name
      a.click()
      setTimeout(() => URL.revokeObjectURL(a.href), 30000)
      app.toast('已开始下载 AI 脱敏分享图')
    } else {
      const headers: Record<string, string> = { 'x-story-file': name }
      if (exportDir.value?.customDir) {
        headers['x-story-dir'] = encodeURIComponent(exportDir.value.customDir)
      }
      const savedPath = await invoke<string>(
        'export_story',
        new Uint8Array(await png.arrayBuffer()),
        { headers },
      )
      app.toast('分享图已保存至：' + savedPath)
    }
  } catch (e) {
    app.toast(failure(e))
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <Overlay title="生成 AI 脱敏分享卡片" @close="emit('close')">
    <div class="share-controls stack">
      <div class="row wrap share-toggles">
        <label class="row">
          <input type="checkbox" role="switch" v-model="hideQuestion" />
          隐藏提问
        </label>
        <label class="row">
          <input type="checkbox" role="switch" v-model="maskContacts" />
          隐藏联系人真实昵称
        </label>
        <label class="row">
          <input type="checkbox" role="switch" v-model="maskSensitive" />
          脱敏手机/链接/邮箱/微信号
        </label>
      </div>
      <small class="row privacy-hint">
        <ShieldCheck />
        {{
          replacements > 0
            ? `已自动脱敏 ${replacements} 处隐私信息或昵称，纯本机渲染不上传图片。`
            : '卡片纯本机渲染生成，未检测到敏感词，可放心导出分享。'
        }}
      </small>
      <div v-if="!demo" class="between wrap dir-bar">
        <small class="dir-text" :title="displayDir">保存位置：{{ displayDir }}</small>
        <div class="row">
          <button type="button" class="quiet" @click="pickExportDir">
            <FolderOpen />选择位置
          </button>
          <button
            v-if="exportDir?.customDir"
            type="button"
            class="quiet"
            @click="resetExportDir"
          >
            <RotateCcw />恢复默认
          </button>
        </div>
      </div>
    </div>

    <div class="preview-wrap">
      <canvas ref="canvasRef" role="img" aria-label="AI 回答脱敏分享卡片预览"></canvas>
    </div>

    <div class="between wrap">
      <small>高清 2x PNG · 文件名严格匿名</small>
      <button class="primary" :disabled="busy" @click="exportPng">
        <Download />{{ busy ? '正在导出…' : '导出高清 PNG' }}
      </button>
    </div>
  </Overlay>
</template>

<style scoped>
.share-controls {
  gap: 8px;
}
.share-toggles {
  gap: 14px;
  font-size: 13.5px;
}
.privacy-hint {
  color: var(--accent);
}
.dir-bar {
  padding: 6px 10px;
  border-radius: 10px;
  background: color-mix(in srgb, var(--selected) 25%, transparent);
  gap: 8px;
}
.dir-text {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  max-width: 300px;
}
.preview-wrap {
  max-height: 460px;
  overflow-y: auto;
  border-radius: 16px;
  padding: 6px;
  background: color-mix(in srgb, var(--selected) 15%, transparent);
}
canvas {
  display: block;
  width: 100%;
  border-radius: 14px;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.08);
}
</style>
