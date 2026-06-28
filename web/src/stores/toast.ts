import { defineStore } from 'pinia'
import { ref } from 'vue'

export const useToastStore = defineStore('toast', () => {
  const message = ref('')
  const _timer = ref<number | null>(null)

  function show(msg: string, duration = 3000) {
    message.value = msg
    if (_timer.value) clearTimeout(_timer.value)
    _timer.value = window.setTimeout(() => { message.value = '' }, duration)
  }
  function clear() { message.value = '' }

  return { message, show, clear }
})
