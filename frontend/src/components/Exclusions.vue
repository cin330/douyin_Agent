<script setup lang="ts">
import { ref, onMounted } from 'vue'
import { archive, type ArchiveContact } from '../api/bridge'
import { useApp } from '../stores/app'
const app = useApp(),
  list = ref<ArchiveContact[]>([])
async function load() {
  try {
    list.value = (await archive.excluded()) ?? []
  } catch (e) {
    app.toast(String(e))
  }
}
onMounted(load)
async function restore(id: string) {
  try {
    await archive.exclude(id, false)
    await load()
    await app.refresh()
    app.toast('已恢复全员统计')
  } catch (e) {
    app.toast(String(e))
  }
}
</script>
<template>
  <details>
    <summary>管理排除名单（{{ list.length }}）</summary>
    <p class="muted">在聊天档案或联系人排行里排除会话。单独选择或加入圈子时仍可查看。</p>
    <div class="between" v-for="c in list" :key="c.id">
      {{ c.name }} {{ c.reason }}<button class="quiet" @click="restore(c.id)">恢复</button>
    </div>
  </details>
</template>
