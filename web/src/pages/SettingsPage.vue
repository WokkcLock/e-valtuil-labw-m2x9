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
        <label>Target Language</label>
        <div class="combobox" ref="comboboxRef">
          <input
            type="text"
            v-model="langSearch"
            class="text-input combobox-input"
            placeholder="Search language..."
            @focus="langOpen = true"
            @keydown.down.prevent="langDown"
            @keydown.up.prevent="langUp"
            @keydown.enter.prevent="langEnter"
            @keydown.escape="langOpen = false"
          />
          <ul v-if="langOpen && filteredLangs.length" class="combobox-list">
            <li
              v-for="(lang, i) in filteredLangs"
              :key="lang"
              :class="{ active: langIdx === i }"
              @mousedown.prevent="selectLang(lang)"
            >{{ lang }}</li>
          </ul>
        </div>
      </div>
      <div class="setting-row">
        <label>Extra API Parameters (JSON)</label>
        <textarea
          v-model="extraParams"
          placeholder='e.g. {"thinking": {"type": "disabled"}}'
          class="json-input"
          rows="4"
          @blur="tryFormatJson"
        />
        <span v-if="jsonError" class="error-text">{{ jsonError }}</span>
      </div>
      <div class="setting-row">
        <button class="save-btn" @click="handleSave" :disabled="saving || !!jsonError">
          {{ saving ? 'Saving...' : 'Save' }}
        </button>
        <span v-if="saveMessage" class="save-message">{{ saveMessage }}</span>
      </div>
    </section>
  </div>
</template>

<script setup lang="ts">
import { ref, computed, onMounted, onBeforeUnmount, watch } from 'vue'
import { useSettingsStore } from '../stores/settings'

const LANGUAGES = [
  'Arabic',
  'Bengali',
  'Chinese Simplified',
  'Chinese Traditional',
  'Czech',
  'Danish',
  'Dutch',
  'English',
  'Finnish',
  'French',
  'German',
  'Greek',
  'Hindi',
  'Hungarian',
  'Indonesian',
  'Italian',
  'Japanese',
  'Korean',
  'Malay',
  'Norwegian',
  'Polish',
  'Portuguese',
  'Romanian',
  'Russian',
  'Spanish',
  'Swedish',
  'Thai',
  'Turkish',
  'Ukrainian',
  'Vietnamese',
]

const settings = useSettingsStore()
const fontSize = ref(settings.fontSize)
const lineHeight = ref(settings.lineHeight)
const maxWidth = ref(settings.maxLineWidth)

const targetLang = ref(settings.translationTargetLanguage)
const extraParams = ref(settings.translationExtraParams)
const saving = ref(false)
const saveMessage = ref('')

// Combobox state
const comboboxRef = ref<HTMLElement | null>(null)
const langSearch = ref(targetLang.value)
const langOpen = ref(false)
const langIdx = ref(-1)

const filteredLangs = computed(() => {
  const q = langSearch.value.toLowerCase().trim()
  if (!q) return LANGUAGES
  return LANGUAGES.filter(l => l.toLowerCase().includes(q))
})

watch(filteredLangs, () => { langIdx.value = -1 })

function selectLang(lang: string) {
  langSearch.value = lang
  targetLang.value = lang
  langOpen.value = false
}

function langDown() {
  if (langIdx.value < filteredLangs.value.length - 1) langIdx.value++
}
function langUp() {
  if (langIdx.value > 0) langIdx.value--
}
function langEnter() {
  if (langIdx.value >= 0 && langIdx.value < filteredLangs.value.length) {
    selectLang(filteredLangs.value[langIdx.value])
  } else if (filteredLangs.value.length === 1) {
    selectLang(filteredLangs.value[0])
  }
}

// Keep targetLang in sync when user types freely
watch(langSearch, (v) => { targetLang.value = v })

// Close dropdown on outside click
function onClickOutside(e: MouseEvent) {
  if (comboboxRef.value && !comboboxRef.value.contains(e.target as Node)) {
    langOpen.value = false
  }
}
onMounted(() => {
  document.addEventListener('click', onClickOutside)
  settings.loadTranslationSettings().then(() => {
    targetLang.value = settings.translationTargetLanguage
    langSearch.value = settings.translationTargetLanguage
    extraParams.value = settings.translationExtraParams
  })
})
onBeforeUnmount(() => document.removeEventListener('click', onClickOutside))

// JSON validation
const jsonError = computed(() => {
  try {
    JSON.parse(extraParams.value)
    return ''
  } catch {
    return 'Invalid JSON'
  }
})

function tryFormatJson() {
  try {
    const parsed = JSON.parse(extraParams.value)
    extraParams.value = JSON.stringify(parsed, null, 2)
  } catch { /* keep as-is */ }
}

async function handleSave() {
  if (jsonError.value) return
  saving.value = true
  saveMessage.value = ''
  try {
    settings.translationTargetLanguage = targetLang.value
    settings.translationExtraParams = extraParams.value
    await settings.saveTranslationSettings()
    saveMessage.value = 'Saved!'
    setTimeout(() => { saveMessage.value = '' }, 2000)
  } catch {
    saveMessage.value = 'Failed to save'
  } finally {
    saving.value = false
  }
}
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

/* Combobox */
.combobox {
  position: relative;
}

.combobox-input {
  width: 100%;
  box-sizing: border-box;
}

.combobox-list {
  position: absolute;
  top: 100%;
  left: 0;
  right: 0;
  max-height: 200px;
  overflow-y: auto;
  margin: 4px 0 0;
  padding: 0;
  list-style: none;
  background: #ffffff;
  border: 1px solid var(--color-border);
  border-radius: 6px;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.2);
  z-index: 100;
}

[data-theme="dark"] .combobox-list {
  background: #1e1e2e;
  border-color: #3a3a5a;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.5);
}

.combobox-list li {
  padding: 8px 12px;
  font-size: 14px;
  cursor: pointer;
  color: var(--color-text);
}

[data-theme="dark"] .combobox-list li {
  color: #e0e0e0;
}

.combobox-list li:hover,
.combobox-list li.active {
  background: var(--color-primary);
  color: #ffffff;
}

/* Shared inputs */
.text-input {
  padding: 8px 12px;
  border: 1px solid var(--color-border);
  border-radius: 6px;
  font-size: 14px;
  background: var(--color-bg);
  color: var(--color-text);
}

.text-input:focus { outline: none; border-color: var(--color-primary); }

.json-input {
  padding: 8px 12px;
  border: 1px solid var(--color-border);
  border-radius: 6px;
  font-size: 13px;
  font-family: monospace;
  resize: vertical;
  background: var(--color-bg);
  color: var(--color-text);
}

.json-input:focus { outline: none; border-color: var(--color-primary); }

.error-text { font-size: 12px; color: #e53e3e; }

.save-btn {
  padding: 8px 24px;
  border: none;
  border-radius: 6px;
  background: var(--color-primary);
  color: white;
  font-size: 14px;
  cursor: pointer;
  align-self: flex-start;
}

.save-btn:disabled { opacity: 0.6; cursor: not-allowed; }
.save-btn:hover:not(:disabled) { opacity: 0.9; }

.save-message { font-size: 13px; color: var(--color-text-secondary); }
</style>
