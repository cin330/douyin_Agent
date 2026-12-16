<script setup lang="ts">
import { ref, nextTick, watch } from 'vue'
import { bridge, type ChunkHit, type Original } from '../api/bridge'
import { failure } from '../stores/app'
import OriginalList from './OriginalList.vue'
import Overlay from './Overlay.vue'
const props = defineProps<{ source: ChunkHit }>()
defineEmits<{ close: [] }>()
const list = ref<Original[]>(),
  error = ref(''),
  before = ref(0),
  after = ref(0),
  busy = ref(false)
const container = ref<HTMLDivElement>()
let serial = 0
async function load(b = 0, a = 0) {
  const token = ++serial
  busy.value = true
  error.value = ''
  try {
    const rows = await bridge.getChunkContext(props.source.chunkId, b, a)
    if (token !== serial) return
    list.value = rows
    before.value = b
    after.value = a
    await nextTick()
    if (b) container.value?.querySelector('.hit')?.scrollIntoView({ block: 'center' })
  } catch (e) {
    if (token === serial) error.value = failure(e)
  } finally {
    if (token === serial) busy.value = false
  }
}
watch(
  () => props.source.chunkId,
  () => {
    list.value = undefined
    before.value = 0
    after.value = 0
    void load(0, 0)
  },
  { immediate: true },
)
</script>
<template>
  <Overlay drawer title="原文出处" @close="$emit('close')">
    <h3>{{ source.sender }} · {{ source.time }}</h3>
    <button v-if="!before" :disabled="busy" @click="load(20, after)">展开前 20 条</button>
    <div class="stack" ref="container"><OriginalList v-if="list" :items="list" /></div>
    <p v-if="busy || error">{{ error || '正在读取原文…' }}</p>
    <button v-if="!after" :disabled="busy" @click="load(before, 20)">展开后 20 条</button>
  </Overlay>
</template>
