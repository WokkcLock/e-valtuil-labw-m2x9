<template>
  <div class="lib-layout">
    <FolderSidebar @select="onFolderSelect" />
    <main class="lib-main">
      <header class="lib-top">
        <h1>{{ currentName }}</h1>
        <div class="top-actions">
          <button class="btn-ghost" @click="onLogout">登出</button>
          <FileUploader />
        </div>
      </header>
      <div v-if="library.loading" class="empty">加载中…</div>
      <div v-else-if="library.novels.length === 0" class="empty">还没有书，上传一本开始吧</div>
      <div v-else class="grid">
        <BookCard
          v-for="n in library.novels" :key="n.id"
          :novel="n"
          :task-status="tasks.statusOf(n.id)"
          :progress="tasks.progressOf(n.id)"
          @translate="tasks.startTranslation"
          @remove="onRemove"
          @open="onOpen"
        />
      </div>
    </main>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted } from 'vue'
import { useRouter } from 'vue-router'
import { useLibraryStore } from '../stores/library'
import { useTasksStore } from '../stores/tasks'
import { useAuthStore } from '../stores/auth'
import FolderSidebar from '../components/FolderSidebar.vue'
import FileUploader from '../components/FileUploader.vue'
import BookCard from '../components/BookCard.vue'

const library = useLibraryStore()
const tasks = useTasksStore()
const auth = useAuthStore()
const router = useRouter()

const currentName = computed(() =>
  library.currentFolder ? library.folders.find(f => f.id === library.currentFolder)?.name || '文件夹' : '全部',
)

async function onFolderSelect() { await library.loadNovels() }
async function onRemove(id: string) { await library.removeNovel(id) }
function onOpen(id: string) { router.push({ name: 'reader', params: { novelId: id } }) }
async function onLogout() { await auth.logout(); router.push('/login') }

onMounted(async () => {
  await library.init()
  await tasks.bootstrap() // 拉取已存在任务并启动轮询
})
onUnmounted(() => tasks.stopAllPolling())
</script>

<style scoped>
.lib-layout { display: flex; min-height: 100vh; }
.lib-main { flex: 1; padding: 24px 32px; }
.lib-top { display: flex; justify-content: space-between; align-items: center; margin-bottom: 20px; }
.lib-top h1 { font-size: 22px; color: var(--ink); }
.top-actions { display: flex; gap: 10px; align-items: center; }
.empty { text-align: center; color: var(--ink-soft); padding: 60px 0; font-size: 14px; }
.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(180px, 1fr)); gap: 18px; }
</style>
