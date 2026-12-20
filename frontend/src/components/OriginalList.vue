<script setup lang="ts">
import { useArchiveNavigation } from '../stores/nav'
const goArchive=useArchiveNavigation()
import type { Original } from '../api/bridge'
defineProps<{ items: Original[] }>()
function platformLabel(p?: string) {
  if (!p) return ''
  switch (p.toLowerCase()) {
    case 'douyin':
      return '抖音'
    case 'wechat':
      return '微信'
    case 'qq':
      return 'QQ'
    case 'telegram':
      return 'Telegram'
    default:
      return p
  }
}
</script>
<template>
  <div v-for="(o, i) in items" :key="i" class="original" :class="{ mine: o.mine, hit: o.hit }">
    <small>
      {{ o.sender }} · {{ o.time }}
      <span v-if="o.platform" class="platform-tag"> · {{ platformLabel(o.platform) }}</span>
    </small>
    <div>{{ o.text }}</div>
    <button v-if="o.convId && o.msgId" class="quiet" @click="goArchive(o.convId,o.msgId)">在档案中查看</button>
  </div>
  <p v-if="!items.length" class="muted">这个范围没有聊天记录。</p>
</template>
