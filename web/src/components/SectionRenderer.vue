<template>
  <div
    class="section-block"
    :data-section-idx="section.chapterIndex"
    :data-section-id="section.id"
  >
    <div v-if="enabled && section.status === 'ready' && section.translatedText" class="section-translated">
      {{ section.translatedText }}
    </div>
    <div v-else-if="enabled && section.status === 'translating'" class="section-loading">
      <span class="section-source-faded">{{ section.sourceText }}</span>
      <span class="section-indicator">翻译中...</span>
    </div>
    <div v-else class="section-source">
      {{ section.sourceText }}
    </div>
    <button
      v-if="enabled"
      class="section-retranslate-btn"
      title="重新翻译此小节"
      @click.stop="$emit('retranslate', section.id)"
    >⟳</button>
  </div>
</template>

<script setup lang="ts">
import type { SectionData } from '../stores/translation'

defineProps<{
  section: SectionData
  enabled: boolean
}>()

defineEmits<{
  retranslate: [sectionId: string]
}>()
</script>

<style scoped>
.section-block {
  position: relative;
  margin-bottom: 0.5em;
}

.section-block:hover .section-retranslate-btn {
  opacity: 1;
}

.section-translated {
  white-space: pre-wrap;
  word-break: break-word;
  animation: fadeIn 0.3s ease-in;
}

.section-source {
  white-space: pre-wrap;
  word-break: break-word;
}

.section-loading {
  position: relative;
}

.section-source-faded {
  opacity: 0.4;
  white-space: pre-wrap;
  word-break: break-word;
}

.section-indicator {
  position: absolute;
  bottom: 0;
  left: 0;
  right: 0;
  text-align: center;
  font-size: 13px;
  color: var(--color-text-secondary);
  background: linear-gradient(transparent, var(--color-bg));
  padding: 16px 0 4px;
}

.section-retranslate-btn {
  position: absolute;
  top: 0;
  right: -28px;
  opacity: 0;
  background: none;
  border: 1px solid var(--color-border);
  border-radius: 4px;
  padding: 2px 6px;
  cursor: pointer;
  font-size: 12px;
  color: var(--color-text-secondary);
  transition: opacity 0.2s;
}

.section-retranslate-btn:hover {
  color: var(--color-text);
  border-color: var(--color-text-secondary);
}

@keyframes fadeIn {
  from { opacity: 0; }
  to { opacity: 1; }
}
</style>
