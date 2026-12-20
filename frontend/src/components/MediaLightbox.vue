<script setup lang="ts">
import { ref, onMounted, onUnmounted } from 'vue'
import { archive, type ArchiveMessage } from '../api/bridge'
import { useApp } from '../stores/app'
import LocalMedia from './LocalMedia.vue'
const props = defineProps<{ item: ArchiveMessage }>()
const emit = defineEmits<{ close: []; locate: [item: ArchiveMessage] }>()
const app = useApp(),
  cell = ref(props.item),
  dialog = ref<HTMLDialogElement>(),
  zoom = ref(1),
  angle = ref(0),
  x = ref(0),
  y = ref(0),
  busy = ref(false)
function scale(step: number) {
  zoom.value = Math.min(6, Math.max(0.25, zoom.value + step))
}
async function turn(direction: string) {
  if (busy.value) return
  busy.value = true
  try {
    const m = cell.value
    const [next] = await archive.wall({
      convId: m.convId,
      cursorTs: m.ts,
      cursorId: m.msgId,
      direction,
      limit: 1,
    })
    if (!next) return app.toast('这个方向没有更多图片')
    cell.value = next
    zoom.value = 1
    angle.value = x.value = y.value = 0
  } catch (e) {
    app.toast(String(e))
  } finally {
    busy.value = false
  }
}
function key(e: KeyboardEvent) {
  if (['ArrowLeft', 'ArrowRight'].includes(e.key)) void turn(e.key === 'ArrowLeft' ? 'older' : 'newer')
}
onMounted(() => {
  dialog.value?.showModal()
  window.addEventListener('keydown', key)
})
onUnmounted(() => window.removeEventListener('keydown', key))
function drag(e: PointerEvent) {
  if ((e.target as Element).hasPointerCapture(e.pointerId)) {
    x.value += e.movementX
    y.value += e.movementY
  }
}
async function save() {
  try {
    if (await archive.save(cell.value.sha!)) app.toast('已另存图片')
  } catch (e) {
    app.toast(String(e))
  }
}
async function copy() {
  try {
    const b = await createImageBitmap(await archive.media(cell.value.sha!))
    const canvas = document.createElement('canvas')
    canvas.width = b.width
    canvas.height = b.height
    canvas.getContext('2d')!.drawImage(b, 0, 0)
    b.close()
    const png = await new Promise<Blob>((resolve, reject) =>
      canvas.toBlob((v) => (v ? resolve(v) : reject())),
    )
    await navigator.clipboard.write([new ClipboardItem({ 'image/png': png })])
    app.toast('已复制当前图片')
  } catch {
    app.toast('无法复制，请尝试另存为')
  }
}
</script>
<template>
  <dialog ref="dialog" @cancel.prevent="emit('close')">
    <div
      class="stage"
      @wheel.prevent="scale($event.deltaY < 0 ? 0.2 : -0.2)"
      @pointerdown="($event.currentTarget as Element).setPointerCapture($event.pointerId)"
      @pointermove="drag"
    >
      <LocalMedia
        :sha="cell.sha!"
        :label="cell.label || '照片'"
        :style="{
          transform: 'translate(' + x + 'px,' + y + 'px) scale(' + zoom + ') rotate(' + angle + 'deg)',
        }"
      />
    </div>
    <div class="row wrap">
      <button @click="turn('older')">← 上一张</button><button @click="turn('newer')">下一张 →</button>
      <button @click="scale(-0.25)">缩小</button><button @click="scale(0.25)">放大</button
      ><button @click="angle += 90">旋转</button> <button @click="copy">复制</button
      ><button @click="save">另存为</button> <button @click="emit('locate', cell)">定位原话</button
      ><button @click="emit('close')">关闭</button>
    </div>
  </dialog>
</template>
<style scoped>
dialog {
  width: min(94vw, 1100px);
  max-width: none;
  padding: 16px;
}
.stage {
  height: 70vh;
  display: grid;
  place-items: center;
  overflow: hidden;
  touch-action: none;
  cursor: grab;
  user-select: none;
  margin-bottom: 12px;
  background: #111827;
  border-radius: 14px;
}
.stage :deep(img) {
  max-height: 68vh;
  max-width: 90%;
  pointer-events: none;
}
</style>
