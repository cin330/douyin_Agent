<script setup lang="ts">
import { ref, watch } from 'vue'
import { Flame, MoonStar, Sun, CalendarHeart } from '@lucide/vue'
import { bridge, type DouyinRituals } from '../api/bridge'
import { useApp, fmt } from '../stores/app'
import { useArchiveNavigation } from '../stores/nav'
import RichEmojiText from './RichEmojiText.vue'

const app = useApp()
const goArchive = useArchiveNavigation()
const data = ref<DouyinRituals>()
const loading = ref(false)
let seq = 0

async function fetchRituals() {
  const token = ++seq
  loading.value = true
  try {
    const res = await bridge.getDouyinRituals(app.year, app.statsFilterOpts)
    if (token === seq) data.value = res
  } catch {
    if (token === seq) data.value = undefined
  } finally {
    if (token === seq) loading.value = false
  }
}

watch(
  () => [app.year, app.scopeKey, app.stats?.totals.messages],
  () => {
    void fetchRituals()
  },
  { immediate: true },
)
</script>

<template>
  <section
    v-if="data && (data.longestStreakDays > 0 || data.morningCount + data.nightCount + data.sparkCount > 0)"
    class="panel rituals-card stack"
  >
    <div class="between wrap">
      <div class="row">
        <CalendarHeart class="ritual-icon" />
        <h2>不断联纪录与早晚安 · 续火花</h2>
      </div>
      <small v-if="loading">同步统计中…</small>
      <small v-else>基于本地聊天时间戳与问候语自动计算</small>
    </div>

    <div class="ritual-grid">
      <div class="ritual-tile streak">
        <small class="row"><CalendarHeart />最长不断联</small>
        <strong>{{ fmt(data.longestStreakDays) }} 天</strong>
        <small v-if="data.streakStart && data.streakEnd">
          {{ data.streakStart }} ~ {{ data.streakEnd }}
        </small>
        <small v-if="data.streakContact">
          与 {{ app.displayName(data.streakContact, data.streakConvId) }}
        </small>
      </div>

      <button
        type="button"
        class="ritual-tile morning"
        title="前往聊天档案查看早安记录"
        @click="goArchive(undefined, undefined, undefined, undefined, '早')"
      >
        <small class="row"><Sun /><RichEmojiText text="[早上好-太阳]" /> 早安问候</small>
        <strong>{{ fmt(data.morningCount) }} 次</strong>
        <small v-if="data.earliestMorning">
          最早 {{ data.earliestMorning.time }} · {{ data.earliestMorning.date }}
        </small>
        <small v-else>04:00–11:59 晨间问候与早安表情</small>
      </button>

      <button
        type="button"
        class="ritual-tile night"
        title="前往聊天档案查看晚安记录"
        @click="goArchive(undefined, undefined, undefined, undefined, '晚')"
      >
        <small class="row"><MoonStar /><RichEmojiText text="[晚上好-早点睡]" /> 晚安陪伴</small>
        <strong>{{ fmt(data.nightCount) }} 次</strong>
        <small v-if="data.latestNight">
          最晚 {{ data.latestNight.time }} · {{ data.latestNight.date }}
        </small>
        <small v-else>20:00–04:59 晚安与早点睡问候</small>
      </button>

      <button
        type="button"
        class="ritual-tile spark"
        title="前往聊天档案查看续火花记录"
        @click="goArchive(undefined, undefined, undefined, undefined, '火花')"
      >
        <small class="row"><Flame /><RichEmojiText text="[续火花]" /> 续火花互动</small>
        <strong>{{ fmt(data.sparkCount) }} 次</strong>
        <small>包含 [续火花] / [点火] 与火花文字</small>
      </button>
    </div>

    <div v-if="data.earliestMorning || data.latestNight" class="ritual-moments">
      <button
        v-if="data.earliestMorning"
        type="button"
        class="moment-chip"
        @click="goArchive(data.earliestMorning.convId, data.earliestMorning.msgId)"
      >
        <small>
          最早早安 · {{ data.earliestMorning.date }} {{ data.earliestMorning.time }} ·
          {{ app.displayName(data.earliestMorning.contact, data.earliestMorning.convId) }}
        </small>
        <span :class="{ 'stealth-blur': app.stealth }">
          <RichEmojiText :text="data.earliestMorning.preview || '[早上好-太阳]'" />
        </span>
      </button>
      <button
        v-if="data.latestNight"
        type="button"
        class="moment-chip"
        @click="goArchive(data.latestNight.convId, data.latestNight.msgId)"
      >
        <small>
          最晚晚安 · {{ data.latestNight.date }} {{ data.latestNight.time }} ·
          {{ app.displayName(data.latestNight.contact, data.latestNight.convId) }}
        </small>
        <span :class="{ 'stealth-blur': app.stealth }">
          <RichEmojiText :text="data.latestNight.preview || '[晚上好-早点睡]'" />
        </span>
      </button>
    </div>
  </section>
</template>

<style scoped>
.rituals-card {
  gap: 14px;
}
.ritual-icon {
  color: var(--accent);
}
.ritual-grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 10px;
}
.ritual-tile {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 4px;
  padding: 14px 16px;
  border-radius: 14px;
  background: var(--card);
  border: 1px solid var(--line);
  text-align: left;
  transition: transform 0.16s ease, border-color 0.16s ease;
}
button.ritual-tile:hover {
  transform: translateY(-1px);
  border-color: var(--accent);
}
.ritual-tile strong {
  font-size: 24px;
  line-height: 1.25;
  font-weight: 700;
}
.ritual-tile small {
  color: var(--muted);
  font-size: 12px;
}
.ritual-tile.streak {
  background: color-mix(in srgb, var(--accent) 9%, var(--card));
}
.ritual-tile.morning {
  background: color-mix(in srgb, #f59e0b 10%, var(--card));
}
.ritual-tile.night {
  background: color-mix(in srgb, #6366f1 10%, var(--card));
}
.ritual-tile.spark {
  background: color-mix(in srgb, #ef4444 9%, var(--card));
}
.ritual-moments {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
  gap: 10px;
}
.moment-chip {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 4px;
  padding: 10px 14px;
  border-radius: 12px;
  background: var(--card);
  border: 1px dashed var(--line);
  text-align: left;
}
.moment-chip:hover {
  border-color: var(--accent);
}
.moment-chip small {
  color: var(--muted);
  font-size: 12px;
}
@media (max-width: 900px) {
  .ritual-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}
</style>
