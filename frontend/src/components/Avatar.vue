<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { archive, demo } from '../api/bridge'
import { useApp } from '../stores/app'

const avatarCache = new Map<string, string>()
const avatarPending = new Map<string, Promise<string | null>>()

function loadAvatar(sha: string): Promise<string | null> {
  const cached = avatarCache.get(sha)
  if (cached) return Promise.resolve(cached)
  const inflight = avatarPending.get(sha)
  if (inflight) return inflight
  const p = archive
    .media(sha)
    .then((blob) => {
      const url = URL.createObjectURL(blob)
      avatarCache.set(sha, url)
      avatarPending.delete(sha)
      return url
    })
    .catch(() => {
      avatarPending.delete(sha)
      return null
    })
  avatarPending.set(sha, p)
  return p
}

const props = defineProps<{
  id: string
  name: string
  sha?: string | null
}>()

const app = useApp()
const imgSrc = ref<string | null>(null)
const broken = ref(false)

watch(
  () => [props.sha, app.stealth] as const,
  async ([sha, stealth]) => {
    broken.value = false
    if (!sha || stealth || demo) {
      imgSrc.value = null
      return
    }
    const cached = avatarCache.get(sha)
    if (cached) {
      imgSrc.value = cached
      return
    }
    const url = await loadAvatar(sha)
    if (props.sha === sha && !app.stealth) {
      imgSrc.value = url
    }
  },
  { immediate: true },
)

const initial = computed(() => {
  const label = app.displayName(props.name, props.id)
  return label.slice(0, 1) || '?'
})
</script>
<template>
  <span class="avatar" aria-hidden="true">
    <img
      v-if="imgSrc && !broken && !app.stealth"
      class="avatar-photo"
      :src="imgSrc"
      :alt="name"
      loading="lazy"
      @error="broken = true"
    />
    <svg v-else-if="demo && !app.stealth && Number(id) < 6" viewBox="0 0 40 40">
      <g v-if="id === '0'">
        <rect width="40" height="40" fill="#ffcf90" />
        <path fill="#fcfcf8" d="M5 29Q3 24 8 6L17 13H24L32 6Q36 20 35 29T5 29" />
        <path fill="#da8642" d="M6 20L8 6 17 13 21 13Q17 20 6 20M24 13L32 6 34 18Q26 18 24 13" />
        <circle cx="13" cy="23" r="1.7" />
        <circle cx="27" cy="23" r="1.7" />
        <path d="M18 26h4l-2 2z" />
      </g>
      <g v-else-if="id === '1'">
        <rect width="40" height="40" fill="#90cafa" />
        <path fill="#fff" d="M0 22L14 8 19 17 28 10 40 24V40H0" />
        <path fill="#426397" d="M0 24L14 8 11 18 14 16 20 22 28 10 35 28 40 18V40H0" />
        <path fill="#22445f" d="M0 20L40 34V40H0" />
      </g>
      <g v-else-if="id === '2'">
        <rect width="40" height="40" fill="#ffe8b3" />
        <circle fill="#ff941c" cx="20" cy="23" r="13" />
        <path fill="#648552" d="M20 14Q21 4 33 6Q29 14 20 14" />
        <path stroke="#fff7c9" stroke-width="2" fill="none" d="M11 22Q11 18 15 17" />
      </g>
      <g v-else-if="id === '3'">
        <rect width="40" height="40" fill="#ffd7d6" />
        <path fill="#67413e" d="M4 40L6 19Q6 5 20 5T34 20L37 40Z" />
        <circle cx="20" cy="22" r="11" fill="#ffe6cc" />
        <path fill="#67413e" d="M7 21L13 9H28L33 20Q23 18 19 12Q18 17 7 21" />
        <circle cx="16" cy="23" r="1.2" />
        <circle cx="24" cy="23" r="1.2" />
        <path d="M9 40Q20 25 31 40" fill="#ff9788" />
      </g>
      <g v-else-if="id === '4'">
        <rect width="40" height="40" fill="#91d9da" />
        <circle cx="14" cy="13" r="6" fill="#fff5cc" />
        <path fill="#578c68" d="M0 31L12 19 17 24 27 12 40 28V40H0" />
        <path fill="#b6ce7f" d="M0 40L40 22V40" />
      </g>
      <g v-else>
        <rect width="40" height="40" fill="#e2d9ff" />
        <path d="M15 16L11 6M11 10L7 9M25 16L29 6M29 10L33 9" stroke="#935c3d" stroke-width="2.5" stroke-linecap="round" />
        <path fill="#d99158" d="M10 20Q3 19 3 13Q8 12 12 15Q20 9 28 15Q32 12 37 13Q37 19 30 20L33 40H7Z" />
        <path fill="#fff2d8" d="M17 21Q20 14 23 21L30 40H10Z" />
        <circle cx="14" cy="23" r="1.5" /><circle cx="26" cy="23" r="1.5" />
        <path fill="#713923" d="M17 27H23Q20 33 17 27" />
      </g>
    </svg>
    <template v-else>{{ initial }}</template>
  </span>
</template>
<style scoped>
.avatar-photo {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
  border-radius: inherit;
}
</style>
