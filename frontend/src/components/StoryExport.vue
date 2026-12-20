<script setup lang="ts">
import { ref, computed, onMounted } from 'vue'
import { FolderOpen, Images, Grid2X2, Film, ScrollText } from '@lucide/vue'
import { storyFiles } from '../api/bridge'
import { failure } from '../stores/app'
import Overlay from './Overlay.vue'
import { sections } from '../story'
const props = defineProps<{
  count: number
  indices?: number[]
  single?: string
  html?: boolean
  masked?: boolean
  busy: boolean
  error?: string
}>()
const isMasked = computed(() => props.masked !== false)
const emit = defineEmits<{
  close: []
  directoryChanged: []
  confirm: [mode: 'full' | 'batch' | 'grid' | 'reel', side: 2 | 3, portrait: boolean, chosen?: number[]]
}>()
const modes = [
  ['full', '长图', ScrollText],
  ['batch', '逐张', Images],
  ['grid', '拼图', Grid2X2],
  ['reel', '短片', Film],
] as const
const mode = ref<(typeof modes)[number][0]>('full'),
  side = ref<2 | 3>(3),
  portrait = ref(false)
const dir = ref(''),
  loading = ref(true),
  error = ref('')
const gridPicks = ref([...(props.indices ?? [])])
const amount = computed(() => (props.indices ? gridPicks.value.length : props.count))
const overflow = computed(
  () => mode.value === 'grid' && (amount.value > side.value ** 2 || !amount.value),
)
function submit() {
  if (props.indices && mode.value === 'grid')
    emit(
      'confirm',
      mode.value,
      side.value,
      portrait.value,
      [...gridPicks.value].sort((a, b) => a - b),
    )
  else emit('confirm', mode.value, side.value, portrait.value)
}
const hint = computed(() => {
  if (props.html) return 'HTML 报告包含真实昵称和聊天信息，请妥善保管。'
  const tag = isMasked.value ? '脱敏' : '未脱敏原版'
  if (props.single) return `${props.single} · ${tag} PNG`
  if (mode.value === 'batch') return `将按章节顺序保存 ${props.count} 张${tag} PNG。`
  if (mode.value === 'grid')
    return !amount.value
      ? '请选择至少一章。'
      : overflow.value
        ? '四宫格最多 4 张。请减少勾选或改用九宫格。'
        : isMasked.value
          ? '空位会用封面和年度统计补齐。'
          : '空位会用封面和年度统计补齐（未脱敏原版将保留真实昵称）。'
  if (mode.value === 'reel')
    return `用选中的 ${props.count} 章制作${tag}短片，下一步可预览并选择配乐。`
  return `将选中的 ${props.count} 章拼成一张${tag}长图。`
})
async function folder(action: 'read' | 'choose' | 'reset') {
  loading.value = true
  error.value = ''
  try {
    const path = await (action === 'read'
      ? storyFiles.directory()
      : storyFiles.choose(action === 'reset'))
    if (path) {
      dir.value = path
      if (action !== 'read') emit('directoryChanged')
    }
  } catch (e) {
    error.value = failure(e)
  } finally {
    loading.value = false
  }
}
onMounted(() => folder('read'))
function close() {
  if (!props.busy) emit('close')
}
</script>
<template>
  <Overlay :title="html ? '导出全员报告' : single ? '导出单张卡片' : '导出拾光'" @close="close">
    <div class="options" v-if="!single && !html">
      <button
        v-for="[key, label, icon] in modes"
        :key="key"
        :aria-pressed="mode === key"
        @click="mode = key"
        :disabled="busy"
      >
        <component :is="icon" />{{ label }}
      </button>
    </div>
    <div class="row" v-if="mode === 'grid'">
      <select v-model="side" aria-label="拼图格数" :disabled="busy">
        <option :value="2">2 × 2 四宫格</option>
        <option :value="3">3 × 3 九宫格</option>
      </select>
      <select v-model="portrait" aria-label="拼图画幅" :disabled="busy">
        <option :value="false">1:1 方形</option>
        <option :value="true">3:4 竖版</option>
      </select>
    </div>
    <div v-if="indices && mode === 'grid'" class="chapters">
      <label v-for="(title, i) in sections" :key="title" class="row"
        ><input v-model="gridPicks" type="checkbox" :value="i" :disabled="busy" />{{ title }}</label
      >
    </div>
    <small :class="{ warn: overflow || html }">{{ hint }}</small>
    <p v-if="!isMasked && !html" class="private-tip">
      当前为未脱敏原版，包含真实昵称、高频词与原话，建议仅作本机留念；公开发布前请先开启「脱敏预览」。
    </p>
    <div class="folder">
      <div class="between">
        <strong>保存位置</strong
        ><button
          class="quiet"
          v-if="storyFiles.canChoose"
          :disabled="busy || loading"
          @click="folder('reset')"
        >
          恢复默认
        </button>
      </div>
      <div class="row">
        <span :title="dir">{{ dir || (loading ? '读取中…' : '请选择文件夹') }}</span><button
          v-if="storyFiles.canChoose"
          :disabled="busy || loading"
          @click="folder('choose')"
        >
          <FolderOpen />选择文件夹
        </button>
      </div>
    </div>
    <p v-if="error || props.error" class="warn" role="alert">{{ error || props.error }}</p>
    <div class="actions">
      <button :disabled="busy" @click="close">取消</button>
      <button class="primary" :disabled="overflow || loading || busy || !dir" @click="submit">
        {{ busy ? '正在导出…' : mode === 'reel' ? '制作短片' : '确认导出' }}
      </button>
    </div>
  </Overlay>
</template>
<style scoped>
.chapters {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 8px;
  font-size: 13px;
}
.chapters label {
  cursor: pointer;
}
.options {
  display: grid;
  grid-template-columns: repeat(4, 1fr);
  gap: 8px;
}
.options button {
  flex-direction: column;
  padding: 13px 4px;
}
.options [aria-pressed='true'] {
  background: var(--selected);
  color: var(--accent);
  border-color: currentColor;
}
.folder {
  min-width: 0;
  display: grid;
  gap: 6px;
  padding-top: 8px;
  border-top: 1px solid var(--line);
}
.folder span {
  flex: 1;
  min-width: 0;
  overflow-wrap: anywhere;
  font-size: 13px;
  color: var(--muted);
}
.warn {
  color: var(--red);
}
.private-tip {
  margin: 0;
  padding: 8px 10px;
  border-radius: 10px;
  font-size: 12.5px;
  line-height: 1.5;
  background: color-mix(in srgb, #f59e0b 14%, transparent);
  color: var(--ink);
  border: 1px solid color-mix(in srgb, #f59e0b 35%, transparent);
}
</style>
