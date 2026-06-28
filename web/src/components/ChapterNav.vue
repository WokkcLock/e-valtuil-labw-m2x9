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
</style>
