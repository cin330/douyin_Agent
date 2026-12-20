<script setup lang="ts">
import { ref, watch } from 'vue'
import { archive } from '../api/bridge'
const props = defineProps<{ sha: string; label: string }>()
const src = ref(''),
  failed = ref(false)
watch(
  () => props.sha,
  async (sha, _, cleanup) => {
    let active = true,
      url = ''
    cleanup(() => {
      active = false
      if (url) URL.revokeObjectURL(url)
    })
    src.value = ''
    failed.value = false
    try {
      const blob = await archive.media(sha)
      if (active) src.value = url = URL.createObjectURL(blob)
    } catch {
      if (active) failed.value = true
    }
  },
  { immediate: true },
)
</script>
<template>
  <img
    v-if="src && !failed"
    :src="src"
    :alt="label"
    :title="label"
    draggable="false"
    @error="failed = true"
  /><small v-else>{{ failed ? '图片未缓存' : '读取中…' }}</small>
</template>
