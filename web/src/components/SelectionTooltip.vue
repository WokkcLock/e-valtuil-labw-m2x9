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

const emit = defineEmits<{
  retranslateSections: [sectionIds: string[]]
}>()

const visible = ref(false)
const tooltipTop = ref(0)
const tooltipLeft = ref(0)
const selectedSectionIds = ref<string[]>([])

function hideTooltip() {
  visible.value = false
  selectedSectionIds.value = []
}

function handleMouseUp() {
  const sel = window.getSelection()
  if (!sel || sel.isCollapsed || !sel.rangeCount) {
    hideTooltip()
    return
  }

  const text = sel.toString().trim()
  if (text.length === 0) {
    hideTooltip()
    return
  }

  const range = sel.getRangeAt(0)
  const container = range.commonAncestorContainer instanceof HTMLElement
    ? range.commonAncestorContainer
    : range.commonAncestorContainer.parentElement

  if (!container) {
    hideTooltip()
    return
  }

  const sectionsContainer = container.closest('.sections-container') as HTMLElement | null
  if (!sectionsContainer) {
    hideTooltip()
    return
  }

  const sectionIds = getSelectedSectionIds(sectionsContainer, range)
  if (sectionIds.length === 0) {
    hideTooltip()
    return
  }
  selectedSectionIds.value = sectionIds

  const rect = range.getBoundingClientRect()
  tooltipTop.value = rect.top + window.scrollY - 40
  tooltipLeft.value = rect.left + rect.width / 2 - 60
  visible.value = true
}

function getSelectedSectionIds(root: HTMLElement, range: Range): string[] {
  const blocks = Array.from(
    root.querySelectorAll<HTMLElement>('.section-block[data-section-id]'),
  )
  const ids: string[] = []
  for (const block of blocks) {
    if (!range.intersectsNode(block)) continue
    const id = block.dataset.sectionId
    if (id) ids.push(id)
  }
  return ids
}

function handleRetranslate() {
  if (selectedSectionIds.value.length > 0) {
    emit('retranslateSections', selectedSectionIds.value)
  }
  hideTooltip()
  window.getSelection()?.removeAllRanges()
}

function handleMouseDown(e: MouseEvent) {
  const target = e.target as HTMLElement
  if (!target.closest('.selection-tooltip')) {
    hideTooltip()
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
