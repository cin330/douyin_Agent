<script setup lang="ts">
import { ref, onMounted } from 'vue'
import { X } from '@lucide/vue'
defineProps<{ title: string; drawer?: boolean }>()
const emit = defineEmits<{ close: [] }>()
const el = ref<HTMLDialogElement>()
onMounted(() => {
  if (typeof el.value?.showModal === 'function') el.value.showModal()
})
</script>
<template>
  <dialog
    ref="el"
    :class="{ drawer }"
    :aria-label="title"
    @cancel.prevent="emit('close')"
    @click.self="emit('close')"
  >
    <div>
      <div class="between">
        <h2>{{ title }}</h2>
        <button class="icon" title="关闭" @click="emit('close')"><X /></button>
      </div>
      <slot />
    </div>
  </dialog>
</template>
