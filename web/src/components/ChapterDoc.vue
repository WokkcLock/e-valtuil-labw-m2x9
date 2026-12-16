<template>
  <div class="chapter-doc" :class="{ 'is-source': mode === 'source' }">
    <!-- 标题跟着显示模式走：看译文时用译后的章节名 -->
    <h2 v-if="heading" class="doc-title"><MicroText tag="span" :html="heading" /></h2>

    <template v-for="block in doc.blocks" :key="block.idx">
      <MicroText v-if="block.type === 'heading' && textOf(block)" :tag="headingTag(block)" class="doc-heading" :html="textOf(block)" />
      <MicroText v-else-if="block.type === 'paragraph' && textOf(block)" tag="p" class="doc-para" :class="{ quote: block.quote_group != null }" :html="textOf(block)" />
      <div v-else-if="block.type === 'scene_break'" class="doc-break" :class="block.style ?? 'blank'">{{ block.style === 'ornament' ? '❦' : '＊ ＊ ＊' }}</div>
      <figure v-else-if="block.type === 'illustration'" class="doc-figure" :class="`layout-${block.layout ?? 'block'}`">
        <img v-if="block.asset" :src="assetUrl(block.asset)" :alt="block.source_html ?? ''" :width="block.width ?? undefined" :height="block.height ?? undefined" loading="lazy" />
        <figcaption v-if="textOf(block)"><MicroText tag="span" :html="textOf(block)" /></figcaption>
      </figure>
    </template>

    <section v-if="notes.length" class="doc-notes">
      <h3>注释</h3>
      <ol>
        <li v-for="f in notes" :key="f.id" :id="`fn-${f.id}`"><sup>{{ f.id }}</sup> <MicroText tag="span" :html="f.translation_html && mode === 'translation' ? f.translation_html : f.source_html" /></li>
      </ol>
    </section>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import apiClient from '../api/client'
import MicroText from './MicroText.vue'
import type { RenderBlock, RenderDoc } from '../types'

const props = defineProps<{ doc: RenderDoc; mode: 'source' | 'translation'; novelId: string }>()

// 看译文时用译文（没译到的块退回原文），看原文时一律原文；n:m 并入的块只在看原文时单独出现
function textOf(block: RenderBlock): string | null {
  if (props.mode === 'source') return block.source_html
  if (block.absorbed) return null
  return block.translation_html ?? block.source_html
}

const heading = computed(() => props.mode === 'translation' ? (props.doc.translated_title ?? props.doc.title) : props.doc.title)
const notes = computed(() => props.doc.footnotes ?? [])

function headingTag(block: RenderBlock): string {
  // 原文 1 级标题已是章名，正文里的标题降一级，最深到 h6
  return `h${Math.min((block.level ?? 1) + 1, 6)}`
}

// 插画资源由后端按书下发（cookie 鉴权，同源直接可取）
function assetUrl(asset: string): string {
  return `${apiClient.defaults.baseURL}/novels/${props.novelId}/assets/${encodeURIComponent(asset)}`
}
</script>

<style scoped>
.chapter-doc { color: var(--ink); }
.doc-title { font-size: 20px; font-weight: 600; text-align: center; margin-bottom: 12px; }
.doc-heading { font-size: 17px; font-weight: 600; margin: 28px 0 12px; }
.doc-para { margin-bottom: 1em; }
.doc-para.quote { padding-left: 12px; border-left: 2px solid var(--border); color: var(--ink-soft); }
.doc-para :deep(sup[data-fn]) { font-size: 0.7em; color: var(--accent); }
.doc-para :deep(ruby rt) { font-size: 0.55em; letter-spacing: 0; }
.doc-break { text-align: center; color: var(--muted); letter-spacing: 6px; margin: 28px 0; font-size: 14px; }
.doc-figure { margin: 24px 0; text-align: center; }
.doc-figure img { max-width: 100%; height: auto; border-radius: 4px; }
.doc-figure.layout-full_page img { max-height: 96vh; width: auto; }
.doc-figure figcaption { font-size: 12px; color: var(--muted); margin-top: 6px; }
.doc-notes { margin-top: 40px; padding-top: 16px; border-top: 1px solid var(--border); font-size: 13px; color: var(--ink-soft); }
.doc-notes h3 { font-size: 13px; color: var(--muted); margin-bottom: 8px; font-weight: 600; }
.doc-notes ol { padding-left: 20px; }
.doc-notes li { margin-bottom: 4px; }
.doc-notes sup { margin-right: 4px; color: var(--accent); }
</style>