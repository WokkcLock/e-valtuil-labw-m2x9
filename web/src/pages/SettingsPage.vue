<template>
  <div class="settings-page">
    <h1>Settings</h1>

    <section class="settings-section">
      <h2>Reading</h2>
      <div class="setting-row">
        <label>Font Size: {{ settings.fontSize }}px</label>
        <input type="range" min="12" max="24" step="1" v-model.number="fontSize" @change="settings.setFontSize(fontSize)" />
      </div>
      <div class="setting-row">
        <label>Line Height: {{ settings.lineHeight }}</label>
        <input type="range" min="1.2" max="2.5" step="0.1" v-model.number="lineHeight" @change="settings.setLineHeight(lineHeight)" />
      </div>
      <div class="setting-row">
        <label>Max Width: {{ settings.maxLineWidth }}px</label>
        <input type="range" min="480" max="1200" step="20" v-model.number="maxWidth" @change="settings.setMaxLineWidth(maxWidth)" />
      </div>
    </section>

    <section class="settings-section">
      <h2>Translation</h2>
      <div class="setting-row">
        <label>API Mode</label>
        <select v-model="apiMode" @change="settings.setTranslationApiMode(apiMode)">
          <option value="chat">ChatCompletions</option>
          <option value="responses">Responses</option>
        </select>
      </div>
      <div class="setting-row">
        <label>Model</label>
        <input v-model="model" @change="settings.setTranslationModel(model)" placeholder="gpt-4.1-mini" />
      </div>
    </section>
  </div>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { useSettingsStore } from '../stores/settings'

const settings = useSettingsStore()
const fontSize = ref(settings.fontSize)
const lineHeight = ref(settings.lineHeight)
const maxWidth = ref(settings.maxLineWidth)
const apiMode = ref(settings.translationApiMode)
const model = ref(settings.translationModel)
</script>

<style scoped>
.settings-page {
  max-width: 600px;
  margin: 0 auto;
  padding: 24px 16px;
}

h1 { margin-bottom: 24px; }

.settings-section {
  margin-bottom: 32px;
  padding: 16px;
  background-color: var(--color-bg-secondary);
  border-radius: 8px;
  border: 1px solid var(--color-border);
}

h2 { font-size: 16px; margin-bottom: 16px; }

.setting-row {
  display: flex;
  flex-direction: column;
  gap: 4px;
  margin-bottom: 16px;
}

.setting-row:last-child { margin-bottom: 0; }

label { font-size: 14px; color: var(--color-text-secondary); }

input[type="range"] {
  width: 100%;
  padding: 0;
  border: none;
  background: none;
}

input[type="range"]:focus { outline: none; }

select { width: 100%; }
</style>
