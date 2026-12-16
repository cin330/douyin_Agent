<script setup lang="ts">
import type { Original } from '../api/bridge'
defineProps<{ items: Original[] }>()
</script>
<template>
  <div v-for="(o, i) in items" :key="i" class="original" :class="{ mine: o.mine, hit: o.hit }">
    <small>{{ o.sender }} · {{ o.time }}</small>
    <div>{{ o.text }}</div>
  </div>
  <p v-if="!items.length" class="muted">这个范围没有聊天记录。</p>
</template>
