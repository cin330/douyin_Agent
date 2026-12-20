<script setup lang="ts">
import { computed } from 'vue'
import { fmt } from '../stores/app'

const props = defineProps<{ value: number }>()
// 每行五位，从最高位向右读；逗号只占两列。
const glyphs: Record<string, number[]> = {
  0: [14, 17, 17, 17, 17, 17, 14],
  1: [4, 12, 4, 4, 4, 4, 14],
  2: [14, 17, 1, 2, 4, 8, 31],
  3: [30, 1, 1, 14, 1, 1, 30],
  4: [2, 6, 10, 18, 31, 2, 2],
  5: [31, 16, 16, 30, 1, 1, 30],
  6: [14, 16, 16, 30, 17, 17, 14],
  7: [31, 1, 2, 4, 8, 8, 8],
  8: [14, 17, 17, 14, 17, 17, 14],
  9: [14, 17, 17, 15, 1, 1, 14],
  ',': [0, 0, 0, 0, 0, 1, 2],
}
const label = computed(() => fmt(props.value))
const layout = computed(() => {
  let x = 0
  const digits = Array.from(label.value, (char, i) => {
    const cols = char === ',' ? 2 : 5
    // 从个位起算，跨千位时复用未变的数位和圆点。
    const digit = { index: label.value.length - i, rows: glyphs[char], cols, x }
    x += cols + 1
    return digit
  })
  return { digits, width: x - 1 }
})
</script>

<template>
  <span class="dot-number">
    <span class="sr-only">{{ label }}</span>
    <svg aria-hidden="true" :viewBox="`0 0 ${layout.width} 7`" preserveAspectRatio="xMinYMid meet">
      <g v-for="digit in layout.digits" :key="digit.index" :transform="`translate(${digit.x} 0)`">
        <template v-for="(bits, row) in digit.rows" :key="row">
          <circle
            v-for="column in digit.cols"
            :key="column"
            :cx="column - 0.5"
            :cy="row + 0.5"
            :class="{ lit: bits & (1 << (digit.cols - column)) }"
            :style="{ transitionDelay: (column + row) * 8 + 'ms' }"
          />
        </template>
      </g>
    </svg>
  </span>
</template>

<style scoped>
.dot-number,
svg {
  display: block;
  height: 1em;
  max-width: 100%;
}
circle {
  r: var(--dot-size);
  fill: currentColor;
  opacity: var(--dots-off);
  transition: opacity 0.18s;
}
.lit {
  opacity: 1;
}
</style>
