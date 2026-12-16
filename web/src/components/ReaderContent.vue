<template>
  <div class="reader-text">
    <template v-if="chapter?.doc">
      <div class="ch-bar">
        <span class="ch-meta">{{ sourceLine }}</span>
        <!-- 原文与译文都在同一次响应里，切换只是换显示，不重新请求 -->
        <button v-if="chapter.doc.translated" class="btn-toggle" @click="mode = mode === 'translation' ? 'source' : 'translation'">
          {{ mode === 'translation' ? '看原文' : '看译文' }}
        </button>
      </div>
      <p v-if="notice" class="ch-notice">{{ notice }}</p>
      <ChapterDoc :doc="chapter.doc" :mode="mode" :novel-id="reader.novelId" />
      <div v-if="!readable" class="empty">
        <button v-if="nextReadable !== null" class="btn-primary" @click="goNext">看下一章已译</button>
        <router-link to="/" class="btn-ghost">返回书架</router-link>
      </div>
    </template>
    <!-- 旧后端没有 doc：仍按整章纯文本显示 -->
    <template v-else>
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
    </template>
  </div>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { pipelineLabel } from '../composables/useTaskDisplay'
import { isSkipped } from '../composables/useTranslationStatus'
import { useReaderStore } from '../stores/reader'
import ChapterDoc from './ChapterDoc.vue'
import type { ChapterTranslation } from '../types'

const props = defineProps<{ chapter: ChapterTranslation | null }>()
const reader = useReaderStore()

// 默认看译文；换章回到默认
const mode = ref<'source' | 'translation'>('translation')
watch(() => props.chapter?.id, () => { mode.value = 'translation' })

const hasTranslation = computed(() => !!props.chapter && props.chapter.translation_text.trim().length > 0)
const paragraphs = computed(() => {
  const text = props.chapter?.translation_text || ''
  return text.split(/\n+/).map(s => s.trim()).filter(Boolean)
})

// 译文来源与质量提示：换过流水线重译时，一眼能看出这一章是谁译的（没译文时不说「来自」）
const sourceLine = computed(() => {
  const parts: string[] = []
  const translated = props.chapter?.doc ? props.chapter.doc.translated : hasTranslation.value
  if (props.chapter?.pipeline_name && translated) parts.push(`译文来自 ${pipelineLabel(props.chapter.pipeline_name)}`)
  if (props.chapter?.translation_status === 'qa_failed') parts.push('本章未通过质量检查，译文可能有误')
  return parts.join(' · ')
})

// 有 doc 时的说明行：未译的正文章提示正在显示原文；插画这类本来就不译的章不用提示
const notice = computed(() => {
  const chapter = props.chapter
  if (!chapter?.doc || chapter.doc.translated) return ''
  if (isSkipped(chapter)) return ''
  return ['translating', 'premium_translate_running'].includes(chapter.translation_status)
    ? '本章正在翻译，先显示原文，译好后会自动切换。'
    : '本章尚未翻译，先显示原文。'
})

// 未译的正文章节仍给「看下一章已译」的入口；插画章本身就是可读的
const readable = computed(() => !!props.chapter?.doc?.translated || isSkipped(props.chapter!))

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
.ch-bar { display: flex; justify-content: center; align-items: center; gap: 12px; margin-bottom: 8px; }
.ch-meta { text-align: center; font-size: 12px; color: var(--muted); text-indent: 0 !important; }
.btn-toggle { font-size: 12px; padding: 3px 10px; border: 1px solid var(--border); border-radius: 999px; background: transparent; color: var(--ink-soft); cursor: pointer; }
.btn-toggle:hover { border-color: var(--accent); color: var(--accent); }
.ch-notice { text-align: center; font-size: 12px; color: var(--warn); margin-bottom: 16px; text-indent: 0 !important; }
.empty { text-align: center; padding: 40px 0 60px; color: var(--ink-soft); }
.empty p { margin-bottom: 16px; font-size: 15px; }
.empty .btn-primary, .empty .btn-ghost { display: inline-block; padding: 8px 18px; margin: 0 4px; }
</style>