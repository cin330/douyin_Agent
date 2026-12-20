<script setup lang="ts">
import { onMounted, onBeforeUnmount, ref, watch, nextTick } from 'vue'
import { drawFrame, sizes, themes, type Theme, type Ratio } from '../reel/frame'
import { soundtrack, type Sound } from '../reel/audio'
import { storyFiles } from '../api/bridge'
import { useApp, failure } from '../stores/app'
import type { StoryCard } from '../story'
import { preloadDouyinEmojis } from '../utils/douyinEmoji'
import Overlay from './Overlay.vue'

const props = defineProps<{ cards: StoryCard[]; pair: boolean; masked: boolean }>()
const emit = defineEmits<{ close: []; working: [boolean] }>()
const app = useApp(),
  stage = ref<HTMLCanvasElement>(),
  theme = ref<Theme>('aurora'),
  ratio = ref<Ratio>('9:16'),
  duration = ref(18)
const sound = ref<Sound>('synth'),
  file = ref<File>(),
  status = ref(''),
  mode = ref<'idle' | 'playing' | 'encoding' | 'saving'>('idle'),
  pct = ref(0)
let controller: AbortController | undefined,
  animation = 0,
  player: AudioContext | undefined
function stop() {
  controller?.abort()
  controller = undefined
  cancelAnimationFrame(animation)
  if (player) {
    void player.close()
    player = undefined
  }
  mode.value = 'idle'
  emit('working', false)
  status.value = ''
}
function cardEmojiTexts(cards: StoryCard[]) {
  const out: string[] = []
  for (const c of cards) {
    out.push(c.title, c.value, c.note, c.kicker, ...(c.pills ?? []), ...(c.details ?? []))
    for (const q of c.quotes ?? []) out.push(q.text)
  }
  return out
}
function still() {
  const el = stage.value
  if (!el || !props.cards.length) return
  const [w, h] = sizes[ratio.value]
  el.width = w
  el.height = h
  drawFrame(
    el.getContext('2d')!,
    props.cards,
    props.cards.map((_, i) => i).concat(props.cards.length),
    0.75,
    theme.value,
    w,
    h,
  )
}
watch(
  [theme, ratio, () => props.cards],
  () => {
    stop()
    void preloadDouyinEmojis(cardEmojiTexts(props.cards)).then(() => nextTick(still))
  },
  { immediate: true },
)
onMounted(still)
onBeforeUnmount(stop)
watch(sound, () => {
  file.value = undefined
  status.value = ''
})
function stopPreview() {
  stop()
  still()
}
function close() {
  if (mode.value === 'saving') return
  stop()
  emit('close')
}
function choose(e: Event) {
  file.value = (e.target as HTMLInputElement).files?.[0]
}
async function start(exporting: boolean) {
  if (!props.cards.length || mode.value !== 'idle') return
  const cards = [...props.cards],
    pair = props.pair,
    masked = props.masked
  controller = new AbortController()
  const { signal } = controller
  mode.value = exporting ? 'encoding' : 'playing'
  emit('working', true)
  pct.value = 0
  status.value = '准备画面、表情和配乐…'
  try {
    await preloadDouyinEmojis(cardEmojiTexts(cards))
    if (!exporting && sound.value !== 'silent') {
      player = new AudioContext()
      await player.resume()
    }
    signal.throwIfAborted()
    const music = await soundtrack(duration.value, cards.length, sound.value, file.value, signal)
    signal.throwIfAborted()
    if (exporting) {
      const { encode } = await import('../reel/encode')
      const { blob, format } = await encode(
        { ...music, cards, theme: theme.value, ratio: ratio.value },
        signal,
        (value, ext) => {
          pct.value = value
          status.value = ext.toUpperCase() + ' · ' + value + '%'
        },
      )
      signal.throwIfAborted()
      mode.value = 'saving'
      status.value = '正在保存…'
      const saved = await storyFiles.save(
        'story-' +
          cards[0].year +
          '-' +
          (pair ? 'pair' : 'all') +
          (masked ? '' : '-private') +
          '-reel.' +
          format,
        blob,
      )
      stop()
      emit('close')
      app.toast('短片已保存 · ' + saved)
      return
    }
    still()
    const [w, h] = sizes[ratio.value]
    const c = stage.value!.getContext('2d')!
    const start = performance.now(),
      origin = player?.currentTime ?? 0
    if (player && music.buffer) {
      const source = player.createBufferSource()
      source.buffer = music.buffer
      source.connect(player.destination)
      source.start(origin)
    }
    const tick = () => {
      if (signal.aborted) return
      const t = player ? player.currentTime - origin : (performance.now() - start) / 1000
      if (t >= duration.value) {
        stop()
        still()
        return
      }
      drawFrame(c, cards, music.times, t, theme.value, w, h)
      status.value =
        t.toFixed(1) + ' / ' + duration.value + ' 秒' + (music.bpm ? ' · ' + music.bpm + ' BPM' : '')
      animation = requestAnimationFrame(tick)
    }
    tick()
  } catch (e) {
    if (!signal.aborted) {
      stop()
      status.value = failure(e)
    }
  }
}
</script>
<template>
  <Overlay :title="masked ? '拾光短片' : '拾光短片（未脱敏原版）'" @close="close">
    <div class="screen"><canvas ref="stage" aria-label="拾光短片预览" /></div>
    <small v-if="!masked" class="private-reel-note">
      当前为未脱敏原版短片，含真实昵称与原话，建议仅作本机收藏。
    </small>
    <fieldset :disabled="mode !== 'idle'" class="options">
      <label class="row"
        >画幅<select aria-label="画幅" v-model="ratio">
          <option v-for="(_, k) in sizes" :key="k">{{ k }}</option>
        </select></label
      >
      <label class="row"
        >风格<select aria-label="风格" v-model="theme">
          <option v-for="(label, k) in themes" :key="k" :value="k">{{ label }}</option>
        </select></label
      >
      <label class="row"
        >时长<select aria-label="时长" v-model="duration">
          <option v-for="sec in [15, 18, 24, 30]" :value="sec" :key="sec">{{ sec }} 秒</option>
        </select></label
      >
      <label class="row"
        >配乐<select aria-label="配乐" v-model="sound">
          <option value="synth">柔和 Lo-Fi</option>
          <option value="local">本地音乐</option>
          <option value="silent">静音</option>
        </select></label
      >
      <input v-if="sound === 'local'" type="file" accept=".wav,.mp3" @change="choose" />
    </fieldset>
    <small
      >{{ cards.length }} 章 · {{ sizes[ratio].join(' × ') }} · 30 fps · 已脱敏 · 优先 MP4，不支持时使用
      WebM</small
    >
    <p role="status">{{ status }}</p>
    <progress v-if="mode === 'encoding'" :value="pct" max="100" />
    <div class="actions">
      <template v-if="mode === 'idle'"
        ><button @click="start(false)">播放预览</button
        ><button class="primary" @click="start(true)">导出视频</button></template
      >
      <button v-else-if="mode === 'saving'" disabled>保存中…</button>
      <button v-else @click="stopPreview">
        {{ mode === 'playing' ? '停止预览' : '取消导出' }}
      </button>
    </div>
  </Overlay>
</template>
<style scoped>
.screen {
  display: flex;
  justify-content: center;
  background: var(--hover);
  border-radius: 18px;
  padding: 8px;
}
canvas {
  display: block;
  max-height: clamp(180px, calc(90vh - 395px), 460px);
  width: auto;
  height: auto;
  max-width: 100%;
  border-radius: 12px;
  object-fit: contain;
}
.options {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 8px;
  border: 0;
  padding: 0;
  margin: 0;
}
label {
  display: flex;
  align-items: center;
  min-width: 0;
  gap: 8px;
}
select {
  flex: 1;
  width: auto;
  padding: 8px 5px;
}
input {
  grid-column: 1/-1;
}
progress {
  width: 100%;
  accent-color: var(--accent);
}
</style>
