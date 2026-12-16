<template>
  <nav class="ch-nav">
    <button class="btn-ghost" :disabled="reader.currentIdx <= 0" @click="emit('prev')">‹ 上一章</button>
    <span class="pos">{{ reader.currentIdx + 1 }} / {{ reader.toc.length }}</span>
    <button class="btn-ghost" :disabled="reader.currentIdx >= reader.toc.length - 1" @click="emit('next')">下一章 ›</button>
  </nav>
</template>

<script setup lang="ts">
import { useReaderStore } from '../stores/reader'
const reader = useReaderStore()
const emit = defineEmits<{ prev: []; next: [] }>()
</script>

<style scoped>
.ch-nav { display: flex; justify-content: space-between; align-items: center; max-width: var(--reader-max-width); margin: 40px auto 0; padding-top: 20px; border-top: 1px solid var(--border); }
.pos { font-size: 13px; color: var(--ink-soft); }

/* 手机：钉在底部的章节导航，拇指够得着 */
@media (max-width: 768px) {
  .ch-nav { position: fixed; left: 0; right: 0; bottom: 0; z-index: 10; max-width: none; margin: 0; gap: 8px;
    padding: 8px 12px calc(8px + env(safe-area-inset-bottom)); background: var(--paper-card); border-top: 1px solid var(--border); }
  .ch-nav .btn-ghost { flex: 1; padding: 10px 12px; }
  .pos { white-space: nowrap; }
}
</style>