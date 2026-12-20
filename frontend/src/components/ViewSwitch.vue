<script setup lang="ts">
defineProps<{ viewKey: string | number }>()

function retire(el: Element) {
  // 淡出期间旧页面仍在 DOM 中，阻止点击和键盘聚焦。
  el.setAttribute('inert', '')
}
</script>

<template>
  <div class="view-stage">
    <Transition name="view" @before-leave="retire">
      <!-- 等按需加载的标签就绪后再交接，避免先淡出成空白页。 -->
      <Suspense>
        <div :key="viewKey" class="view-body"><slot /></div>
      </Suspense>
    </Transition>
  </div>
</template>

<style scoped>
.view-stage {
  position: relative;
}
.view-enter-active {
  transition:
    opacity var(--motion-in) var(--ease-out),
    transform var(--motion-in) var(--ease-out);
}
.view-enter-from {
  opacity: 0;
  transform: translateY(var(--view-offset, 5px));
}
.view-leave-active {
  position: absolute;
  inset: 0 0 auto;
  max-height: 100dvh;
  overflow: clip;
  transition: opacity var(--motion-out) ease-out;
}
.view-leave-to {
  opacity: 0;
}
@media (prefers-reduced-motion: reduce) {
  .view-enter-from {
    opacity: 1;
    transform: none;
  }
  .view-leave-active {
    display: none;
  }
}
</style>
