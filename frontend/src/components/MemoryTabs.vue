<script setup lang="ts">
import { onMounted, onUnmounted, ref, watch } from 'vue'

defineProps<{ tabs: readonly (readonly [string, string])[] }>()
const active = defineModel<number>({ required: true })
const strip = ref<HTMLElement>()
const indicator = ref('')
let observer: ResizeObserver | undefined

function align() {
  const bar = strip.value
  const button = bar?.querySelector<HTMLElement>('[aria-pressed="true"]')
  if (!bar || !button) return
  const x = button.offsetLeft
  const width = button.offsetWidth
  indicator.value = `translateX(${x}px) scaleX(${width})`
  // 只滚动标签栏，避免把页面一起拉动。
  const right = x + width - bar.clientWidth
  if (x < bar.scrollLeft || right > bar.scrollLeft) {
    bar.scrollTo({ left: Math.max(right, Math.min(x, bar.scrollLeft)) })
  }
}

watch(active, align, { flush: 'post' })
onMounted(() => {
  align()
  observer = new ResizeObserver(align)
  observer.observe(strip.value!)
})
onUnmounted(() => observer?.disconnect())
</script>

<template>
  <div ref="strip" class="tabs row">
    <button
      v-for="([label, hint], i) in tabs"
      :key="label"
      :title="hint"
      :aria-pressed="active === i"
      @click="active = i"
    >{{ label }}</button>
    <i v-if="indicator" aria-hidden="true" :style="{ transform: indicator }"></i>
  </div>
</template>
