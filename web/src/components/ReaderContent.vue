<template>
  <div class="reader-text">
    <h2 class="ch-title">{{ chapter?.title || `第 ${(chapter?.chapter_idx ?? 0) + 1} 章` }}</h2>
    <template v-if="hasTranslation">
      <p v-for="(para, i) in paragraphs" :key="i">{{ para }}</p>
    </template>
    <div v-else class="empty">
      <p>本章尚未翻译</p>
      <router-link to="/" class="btn-ghost">返回书架翻译</router-link>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { ChapterTranslation } from '../types'
const props = defineProps<{ chapter: ChapterTranslation | null }>()
const hasTranslation = computed(() => !!props.chapter && props.chapter.translation_text.trim().length > 0)
const paragraphs = computed(() => {
  const text = props.chapter?.translation_text || ''
  return text.split(/\n+/).map(s => s.trim()).filter(Boolean)
})
</script>

<style scoped>
.ch-title { font-size: 20px; color: var(--ink); margin-bottom: 24px; text-align: center; font-weight: 600; }
.empty { text-align: center; padding: 80px 0; color: var(--ink-soft); }
.empty p { margin-bottom: 16px; font-size: 15px; }
.empty .btn-ghost { display: inline-block; padding: 8px 18px; }
</style>
