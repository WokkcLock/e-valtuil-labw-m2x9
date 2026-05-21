<template>
  <div class="translation-panel" v-if="translationStore.enabled">
    <div class="panel-header">
      <h4>Translation</h4>
      <button class="btn-secondary btn-sm" @click="handleTranslate" :disabled="translationStore.translating">
        {{ translationStore.translating ? 'Translating...' : 'Translate' }}
      </button>
    </div>
    <div v-if="translationStore.currentTranslation" class="translated-text">
      {{ translationStore.currentTranslation.translated_text }}
    </div>
    <div v-else-if="translationStore.translating" class="placeholder">
      Translating...
    </div>
  </div>
</template>

<script setup lang="ts">
import { useTranslationStore } from '../stores/translation'
import { useReaderStore } from '../stores/reader'
import { useSettingsStore } from '../stores/settings'

const translationStore = useTranslationStore()
const readerStore = useReaderStore()
const settings = useSettingsStore()

async function handleTranslate() {
  if (!readerStore.currentSegment) return
  await translationStore.translate(
    readerStore.novelId,
    readerStore.currentSegment.id,
    readerStore.currentSegment.source_text,
    settings.translationModel
  )
}
</script>

<style scoped>
.translation-panel {
  margin-top: 16px;
  padding: 16px;
  background-color: var(--color-bg-secondary);
  border-radius: 8px;
  border: 1px solid var(--color-border);
}

.panel-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 12px;
}

.panel-header h4 { font-size: 14px; }

.translated-text {
  font-size: 15px;
  line-height: 1.7;
  white-space: pre-wrap;
}

.placeholder {
  color: var(--color-text-secondary);
  font-size: 14px;
}
</style>
