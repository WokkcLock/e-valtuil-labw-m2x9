<template>
  <div class="progress-bar-container">
    <div class="progress-bar">
      <div class="progress-fill" :style="{ width: percent + '%' }"></div>
    </div>
    <span class="progress-text">{{ percent }}%</span>
  </div>
</template>

<script setup lang="ts">
defineProps<{ percent: number }>()
</script>

<style scoped>
.progress-bar-container {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 0;
}

.progress-bar {
  flex: 1;
  height: 4px;
  background-color: var(--color-border);
  border-radius: 2px;
  overflow: hidden;
}

.progress-fill {
  height: 100%;
  background-color: var(--color-primary);
  border-radius: 2px;
  transition: width 0.3s;
}

.progress-text {
  font-size: 12px;
  color: var(--color-text-secondary);
  min-width: 36px;
  text-align: right;
}
</style>
