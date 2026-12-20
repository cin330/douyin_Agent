<script setup lang="ts">
import { computed, ref } from 'vue'
import { tokenizeDouyinEmoji } from '../utils/douyinEmoji'

const props = defineProps<{
  text: string
  size?: string
}>()

const broken = ref<Record<string, boolean>>({})
const tokens = computed(() => tokenizeDouyinEmoji(props.text))

function markBroken(src: string) {
  broken.value = { ...broken.value, [src]: true }
}
</script>

<template>
  <span class="rich-emoji-text">
    <template v-for="(tok, idx) in tokens" :key="idx">
      <img
        v-if="tok.type === 'emoji' && tok.src && !broken[tok.src]"
        class="dy-emoji"
        :src="tok.src"
        :alt="tok.value"
        :title="tok.value"
        :style="size ? { width: size, height: size } : undefined"
        loading="lazy"
        decoding="async"
        @error="markBroken(tok.src)"
      />
      <template v-else>{{ tok.value }}</template>
    </template>
  </span>
</template>

<style scoped>
.rich-emoji-text {
  white-space: inherit;
  word-break: inherit;
}
.dy-emoji {
  width: 1.32em;
  height: 1.32em;
  display: inline-block;
  vertical-align: -0.24em;
  margin: 0 1px;
  object-fit: contain;
  user-select: all;
}
</style>
