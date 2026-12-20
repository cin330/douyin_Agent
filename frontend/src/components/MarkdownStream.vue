<script setup lang="ts">
import { computed } from 'vue'
import { marked } from 'marked'
import DOMPurify from 'dompurify'
import type { ChunkHit } from '../api/bridge'
import { resolveDouyinEmoji } from '../utils/douyinEmoji'
const props = defineProps<{ text: string; sources?: ChunkHit[] }>()
const emit = defineEmits<{ cite: [source: ChunkHit] }>()
const html = computed(() => {
  // 聊天文本及画像都不可信，只保留排版元素，禁止外部图片和链接请求。
  const safe = DOMPurify.sanitize(marked.parse(props.text, { async: false, breaks: true }), {
    ALLOWED_TAGS: [
      'h1',
      'h2',
      'h3',
      'h4',
      'p',
      'strong',
      'em',
      'ul',
      'ol',
      'li',
      'blockquote',
      'pre',
      'code',
      'br',
      'del',
      'hr',
      'table',
      'thead',
      'tbody',
      'tr',
      'th',
      'td',
    ],
    ALLOWED_ATTR: [],
    ALLOW_DATA_ATTR: false,
  })
  const template = document.createElement('template')
  template.innerHTML = safe
  const walker = document.createTreeWalker(template.content, NodeFilter.SHOW_TEXT)
  const nodes: Text[] = []
  let current = walker.nextNode()
  while (current) {
    const parent = current.parentElement
    if (!parent?.closest('code, pre')) nodes.push(current as Text)
    current = walker.nextNode()
  }
  for (const node of nodes) {
    const value = node.nodeValue ?? ''
    if (!value.includes('[')) continue
    const frag = document.createDocumentFragment()
    let last = 0
    let replaced = false
    for (const match of value.matchAll(/\[([^\[\]\r\n]{1,18})\]/g)) {
      const start = match.index ?? 0
      const raw = match[0]
      const inner = match[1]!
      if (/^\d+$/.test(inner) && props.sources?.length) {
        const hit = props.sources[Number(inner) - 1]
        if (hit) {
          if (start > last) frag.append(value.slice(last, start))
          const button = document.createElement('button')
          button.className = 'citation'
          button.title = hit.sender + ' · ' + hit.time
          button.dataset.index = inner
          button.textContent = raw
          frag.append(button)
          last = start + raw.length
          replaced = true
          continue
        }
      }
      const emojiSrc = resolveDouyinEmoji(raw)
      if (emojiSrc) {
        if (start > last) frag.append(value.slice(last, start))
        const img = document.createElement('img')
        img.className = 'dy-emoji'
        img.src = emojiSrc
        img.alt = raw
        img.title = raw
        img.loading = 'lazy'
        frag.append(img)
        last = start + raw.length
        replaced = true
      }
    }
    if (replaced) {
      if (last < value.length) frag.append(value.slice(last))
      node.replaceWith(frag)
    }
  }
  return template.innerHTML
})
function cite(e: MouseEvent) {
  const hit = props.sources?.[Number((e.target as HTMLElement).dataset.index) - 1]
  if (hit) emit('cite', hit)
}
</script>
<template><div class="markdown" v-html="html" @click="cite"></div></template>
<style scoped>
.markdown :deep(.dy-emoji) {
  width: 1.32em;
  height: 1.32em;
  display: inline-block;
  vertical-align: -0.24em;
  margin: 0 1px;
  object-fit: contain;
}
</style>
