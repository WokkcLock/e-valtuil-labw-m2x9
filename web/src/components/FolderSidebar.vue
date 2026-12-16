<template>
  <!-- 手机：抽屉外面点一下关掉 -->
  <div v-if="open" class="drawer-mask" @click="emit('close')"></div>
  <aside class="folder-side" :class="{ open }" :inert="isMobile && !open">
    <div class="side-head">
      <div class="title">系列</div>
      <button class="drawer-x" aria-label="关闭系列列表" @click="emit('close')">×</button>
    </div>
    <div class="item" :class="{ sel: library.currentFolder === null }" @click="pick(null)">
      全部 <span class="count">{{ library.total }}</span>
    </div>
    <div v-for="f in library.folders" :key="f.id"
         class="item" :class="{ sel: library.currentFolder === f.id }"
         @click="pick(f.id)">
      {{ f.name }}
    </div>
    <div class="new-folder">
      <input v-if="creating" v-model="name" placeholder="系列名" @keyup.enter="confirm" />
      <button v-else class="btn-ghost add" @click="creating = true">＋ 新建系列</button>
    </div>
  </aside>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { useLibraryStore } from '../stores/library'
import { useIsMobile } from '../composables/useIsMobile'

// 桌面常驻左侧；手机上是抽屉，由父组件用 open 控制开关，选了系列就收起
defineProps<{ open?: boolean }>()
const library = useLibraryStore()
const isMobile = useIsMobile()
const emit = defineEmits<{ select: []; close: [] }>()
const creating = ref(false), name = ref('')

function pick(id: string | null) {
  library.selectFolder(id)
  emit('close')
  emit('select')
}
async function confirm() {
  if (!name.value.trim()) return
  await library.createFolder(name.value.trim())
  name.value = ''; creating.value = false
}
</script>

<style scoped>
.folder-side { width: 200px; background: var(--paper-deep); padding: 16px 12px; border-right: 1px solid var(--border); }
.side-head { display: flex; justify-content: space-between; align-items: center; margin-bottom: 10px; }
.title { font-size: 13px; font-weight: 600; color: var(--ink); }
.drawer-x { display: none; width: 28px; height: 28px; padding: 0; border: none; background: transparent; color: var(--ink-soft); font-size: 18px; line-height: 1; cursor: pointer; }
.item { padding: 8px 10px; border-radius: 6px; font-size: 14px; color: var(--ink-soft); cursor: pointer; margin-bottom: 4px; display: flex; justify-content: space-between; }
.item:hover { background: var(--paper-card); }
.item.sel { background: var(--accent); color: var(--paper); }
.count { opacity: .7; font-size: 12px; }
.new-folder { margin-top: 12px; }
.new-folder input { width: 100%; font-size: 13px; }
.add { width: 100%; font-size: 13px; }

/* 手机：系列列表变成从左滑出的抽屉，关着时不占位、不可聚焦 */
@media (max-width: 768px) {
  .folder-side { position: fixed; top: 0; bottom: 0; left: 0; width: min(280px, 82vw); z-index: 1001; overflow-y: auto;
    transform: translateX(-100%); transition: transform .2s ease-out; }
  .folder-side.open { transform: none; box-shadow: 0 0 40px rgba(40, 30, 15, .35); }
  .drawer-mask { position: fixed; inset: 0; background: rgba(40, 30, 15, .45); z-index: 1000; }
  .drawer-x { display: block; }
  .item { padding: 10px; }
}
@media (min-width: 769px) { .drawer-mask { display: none; } }
</style>
