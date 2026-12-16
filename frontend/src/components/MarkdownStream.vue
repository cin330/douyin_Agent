<script setup lang="ts">
import { computed } from 'vue'
import { marked } from 'marked'
import DOMPurify from 'dompurify'
import type { ChunkHit } from '../api/bridge'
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
  if (props.sources?.length) {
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
      if (!/\[\d+\]/.test(value)) continue
      const frag = document.createDocumentFragment()
      let last = 0
      for (const match of value.matchAll(/\[(\d+)\]/g)) {
        const start = match.index ?? 0
        const raw = match[0]
        const index = match[1]!
        const hit = props.sources?.[Number(index) - 1]
        if (start > last) frag.append(value.slice(last, start))
        if (hit) {
          const button = document.createElement('button')
          button.className = 'citation'
          button.title = hit.sender + ' · ' + hit.time
          button.dataset.index = index
          button.textContent = raw
          frag.append(button)
        } else {
          frag.append(raw)
        }
        last = start + raw.length
      }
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
