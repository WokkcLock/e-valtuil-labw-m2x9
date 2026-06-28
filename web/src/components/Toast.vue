<template>
  <Transition name="toast">
    <div v-if="toast.message" class="toast" @click="toast.clear">{{ toast.message }}</div>
  </Transition>
</template>

<script setup lang="ts">
import { onMounted } from 'vue'
import { useToastStore } from '../stores/toast'
import { setToastSink } from '../api/client'
const toast = useToastStore()
onMounted(() => setToastSink(toast.show))
</script>

<style scoped>
.toast {
  position: fixed; left: 50%; bottom: 32px; transform: translateX(-50%);
  background: var(--ink); color: var(--paper); padding: 10px 18px;
  border-radius: 8px; font-size: 14px; z-index: 9999; cursor: pointer;
  box-shadow: 0 4px 16px rgba(0,0,0,.25);
}
.toast-enter-active, .toast-leave-active { transition: opacity .2s, transform .2s; }
.toast-enter-from, .toast-leave-to { opacity: 0; transform: translate(-50%, 10px); }
</style>
