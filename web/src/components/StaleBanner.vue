<template>
  <div v-if="translationStore.showStaleBanner" class="stale-banner">
    <span class="stale-text">
      术语表已更新，{{ translationStore.staleCount }} 个小节的翻译可能过时
    </span>
    <div class="stale-actions">
      <button class="stale-btn stale-btn-primary" @click="handleRetranslateAll">
        全部重翻译
      </button>
      <button class="stale-btn" @click="translationStore.dismissBanner()">✕</button>
    </div>
  </div>
</template>

<script setup lang="ts">
import { useTranslationStore } from '../stores/translation'

const translationStore = useTranslationStore()
const props = defineProps<{ novelId: string }>()

async function handleRetranslateAll() {
  await translationStore.retranslateAllStale(props.novelId)
  translationStore.dismissBanner()
}
</script>

<style scoped>
.stale-banner {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 10px 16px;
  margin-bottom: 12px;
  background-color: var(--color-bg-secondary);
  border: 1px solid var(--color-border);
  border-radius: 8px;
  font-size: 13px;
}

.stale-text {
  color: var(--color-text-secondary);
}

.stale-actions {
  display: flex;
  align-items: center;
  gap: 8px;
}

.stale-btn {
  background: none;
  border: none;
  cursor: pointer;
  font-size: 13px;
  color: var(--color-text-secondary);
  padding: 4px 8px;
}

.stale-btn-primary {
  color: var(--color-text);
  text-decoration: underline;
}

.stale-btn-primary:hover {
  color: var(--color-primary);
}
</style>
