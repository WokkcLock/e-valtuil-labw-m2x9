<template>
  <div class="reader-text">
    <h2 class="ch-title">{{ chapter?.title || `第 ${(chapter?.chapter_idx ?? 0) + 1} 章` }}</h2>
    <template v-if="hasTranslation">
      <p v-if="sourceLine" class="ch-meta">{{ sourceLine }}</p>
      <p v-for="(para, i) in paragraphs" :key="i">{{ para }}</p>
    </template>
    <div v-else class="empty">
      <p>{{ placeholder }}</p>
      <button v-if="nextReadable !== null" class="btn-primary" @click="goNext">看下一章已译</button>
      <router-link to="/" class="btn-ghost">返回书架</router-link>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { pipelineLabel } from '../composables/useTaskDisplay'
import { isSkipped } from '../composables/useTranslationStatus'
import { useReaderStore } from '../stores/reader'
import type { ChapterTranslation } from '../types'

const props = defineProps<{ chapter: ChapterTranslation | null }>()
const reader = useReaderStore()

const hasTranslation = computed(() => !!props.chapter && props.chapter.translation_text.trim().length > 0)
const paragraphs = computed(() => {
  const text = props.chapter?.translation_text || ''
  return text.split(/\n+/).map(s => s.trim()).filter(Boolean)
})

// 译文来源与质量提示：换过流水线重译时，一眼能看出这一章是谁译的
const sourceLine = computed(() => {
  const parts: string[] = []
  if (props.chapter?.pipeline_name) parts.push(`译文来自 ${pipelineLabel(props.chapter.pipeline_name)}`)
  if (props.chapter?.translation_status === 'qa_failed') parts.push('本章未通过质量检查，译文可能有误')
  return parts.join(' · ')
})

const placeholder = computed(() => {
  const chapter = props.chapter
  const status = chapter?.translation_status ?? ''
  if (chapter && isSkipped(chapter)) return '本章不需要翻译（插画、版权页这类没有正文的页面）。'
  return ['translating', 'premium_translate_running'].includes(status)
    ? '本章正在翻译，译好后会自动显示。'
    : '本章尚未翻译'
})

// 后面还有能读的章节时给个入口，不用一章章翻
const nextReadable = computed(() => reader.nextReadableIdx(reader.currentIdx + 1))

async function goNext() {
  if (nextReadable.value === null) return
  await reader.loadChapter(nextReadable.value)
  window.scrollTo(0, 0)
  await reader.saveProgress({ force: true })
}
</script>

<style scoped>
.ch-title { font-size: 20px; color: var(--ink); margin-bottom: 12px; text-align: center; font-weight: 600; }
.ch-meta { text-align: center; font-size: 12px; color: var(--muted); margin-bottom: 24px; text-indent: 0 !important; }
.empty { text-align: center; padding: 80px 0; color: var(--ink-soft); }
.empty p { margin-bottom: 16px; font-size: 15px; }
.empty .btn-primary, .empty .btn-ghost { display: inline-block; padding: 8px 18px; margin: 0 4px; }
</style>
