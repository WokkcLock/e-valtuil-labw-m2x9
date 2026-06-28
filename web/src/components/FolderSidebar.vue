<template>
  <aside class="folder-side">
    <div class="title">书架</div>
    <div class="item" :class="{ sel: library.currentFolder === null }" @click="library.selectFolder(null); emit('select')">
      全部 <span class="count">{{ library.total }}</span>
    </div>
    <div v-for="f in library.folders" :key="f.id"
         class="item" :class="{ sel: library.currentFolder === f.id }"
         @click="library.selectFolder(f.id); emit('select')">
      {{ f.name }}
    </div>
    <div class="new-folder">
      <input v-if="creating" v-model="name" placeholder="文件夹名" @keyup.enter="confirm" />
      <button v-else class="btn-ghost add" @click="creating = true">＋ 新建</button>
    </div>
  </aside>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { useLibraryStore } from '../stores/library'
const library = useLibraryStore()
const emit = defineEmits<{ select: [] }>()
const creating = ref(false), name = ref('')
async function confirm() {
  if (!name.value.trim()) return
  await library.createFolder(name.value.trim())
  name.value = ''; creating.value = false
}
</script>

<style scoped>
.folder-side { width: 200px; background: var(--paper-deep); padding: 16px 12px; border-right: 1px solid var(--border); }
.title { font-size: 13px; font-weight: 600; color: var(--ink); margin-bottom: 10px; }
.item { padding: 8px 10px; border-radius: 6px; font-size: 14px; color: var(--ink-soft); cursor: pointer; margin-bottom: 4px; display: flex; justify-content: space-between; }
.item:hover { background: var(--paper-card); }
.item.sel { background: var(--accent); color: var(--paper); }
.count { opacity: .7; font-size: 12px; }
.new-folder { margin-top: 12px; }
.new-folder input { width: 100%; font-size: 13px; }
.add { width: 100%; font-size: 13px; }
</style>
