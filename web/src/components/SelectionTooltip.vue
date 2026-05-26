<template>
  <Teleport to="body">
    <div
      v-if="visible"
      class="selection-tooltip"
      :style="{ top: tooltipTop + 'px', left: tooltipLeft + 'px' }"
    >
      <button class="tooltip-btn" @click="handleRetranslate">
        ⟳ 重新翻译
      </button>
    </div>
  </Teleport>
</template>

<script setup lang="ts">
import { ref, onMounted, onUnmounted } from 'vue'

const props = defineProps<{
  novelId: string
  chapterId: string
  chapterSourceText: string
}>()

const emit = defineEmits<{
  retranslateSelection: [start: number, end: number]
}>()

const visible = ref(false)
const tooltipTop = ref(0)
const tooltipLeft = ref(0)
const selectionStart = ref(0)
const selectionEnd = ref(0)

function handleMouseUp() {
  const sel = window.getSelection()
  if (!sel || sel.isCollapsed || !sel.rangeCount) {
    visible.value = false
    return
  }

  const text = sel.toString().trim()
  if (text.length < 20) {
    visible.value = false
    return
  }

  const range = sel.getRangeAt(0)
  const container = range.commonAncestorContainer instanceof HTMLElement
    ? range.commonAncestorContainer
    : range.commonAncestorContainer.parentElement

  if (!container) {
    visible.value = false
    return
  }

  const sectionsContainer = container.closest('.sections-container') as HTMLElement | null
  if (!sectionsContainer) {
    visible.value = false
    return
  }

  const charStart = getCharOffset(sectionsContainer, range.startContainer, range.startOffset)
  const charEnd = getCharOffset(sectionsContainer, range.endContainer, range.endOffset)

  if (charStart < 0 || charEnd < 0) {
    visible.value = false
    return
  }

  const textBeforeStart = props.chapterSourceText.slice(0, charStart)
  const textBeforeEnd = props.chapterSourceText.slice(0, charEnd)
  selectionStart.value = new TextEncoder().encode(textBeforeStart).length
  selectionEnd.value = new TextEncoder().encode(textBeforeEnd).length

  const rect = range.getBoundingClientRect()
  tooltipTop.value = rect.top + window.scrollY - 40
  tooltipLeft.value = rect.left + rect.width / 2 - 60
  visible.value = true
}

function getCharOffset(root: HTMLElement, node: Node, offset: number): number {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT)
  let charCount = 0
  let current: Node | null

  while ((current = walker.nextNode())) {
    if (current === node) {
      return charCount + offset
    }
    charCount += (current.textContent?.length ?? 0)
  }
  return -1
}

function handleRetranslate() {
  emit('retranslateSelection', selectionStart.value, selectionEnd.value)
  visible.value = false
  window.getSelection()?.removeAllRanges()
}

function handleMouseDown(e: MouseEvent) {
  const target = e.target as HTMLElement
  if (!target.closest('.selection-tooltip')) {
    visible.value = false
  }
}

onMounted(() => {
  document.addEventListener('mouseup', handleMouseUp)
  document.addEventListener('mousedown', handleMouseDown)
})

onUnmounted(() => {
  document.removeEventListener('mouseup', handleMouseUp)
  document.removeEventListener('mousedown', handleMouseDown)
})
</script>

<style scoped>
.selection-tooltip {
  position: absolute;
  z-index: 100;
  animation: tooltipIn 0.15s ease-out;
}

.tooltip-btn {
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 6px 14px;
  background: var(--color-bg-secondary);
  border: 1px solid var(--color-border);
  border-radius: 20px;
  font-size: 13px;
  color: var(--color-text);
  cursor: pointer;
  box-shadow: 0 2px 8px rgba(0, 0, 0, 0.15);
  white-space: nowrap;
  transition: background-color 0.15s;
}

.tooltip-btn:hover {
  background: var(--color-border);
}

@keyframes tooltipIn {
  from { opacity: 0; transform: translateY(4px); }
  to { opacity: 1; transform: translateY(0); }
}
</style>
