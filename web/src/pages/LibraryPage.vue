<template>
  <div class="lib-layout">
    <FolderSidebar @select="onFolderSelect" />
    <main class="lib-main">
      <header class="lib-top">
        <h1>{{ currentName }}</h1>
        <div class="top-actions">
          <button class="btn-ghost" @click="tasksOpen = true">任务</button>
          <button class="btn-ghost" @click="router.push({ name: 'settings' })">设置</button>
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
          @open="onOpen"
          @remove="onRemove"
          @glossary="openGlossary"
        />
      </div>
    </main>
    <TasksPanel :open="tasksOpen" @close="tasksOpen = false" @open="onOpen" @glossary="onGlossaryFromTasks" />
    <GlossaryModal
      :open="!!glossaryTarget"
      :novel-id="glossaryTarget?.id ?? ''"
      :title="glossaryTarget?.title"
      :pipeline="glossaryTarget?.pipeline"
      @close="glossaryTarget = null"
    />
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { useLibraryStore } from '../stores/library'
import { useTasksStore, isActive } from '../stores/tasks'
import { usePipelinesStore } from '../stores/pipelines'
import { useAuthStore } from '../stores/auth'
import FolderSidebar from '../components/FolderSidebar.vue'
import FileUploader from '../components/FileUploader.vue'
import BookCard from '../components/BookCard.vue'
import TasksPanel from '../components/TasksPanel.vue'
import GlossaryModal from '../components/GlossaryModal.vue'

const library = useLibraryStore()
const tasks = useTasksStore()
const pipelines = usePipelinesStore()
const auth = useAuthStore()
const router = useRouter()

const tasksOpen = ref(false)
// 正在看哪本书的术语表；`pipeline` 是书卡上选中的 / 那条任务所用的流水线，不传时弹窗自己按书卡的选择来
const glossaryTarget = ref<{ id: string; title: string; pipeline?: string } | null>(null)

const currentName = computed(() =>
  library.currentFolder ? library.folders.find(f => f.id === library.currentFolder)?.name || '文件夹' : '全部',
)

async function onFolderSelect() { await library.loadNovels() }
function onOpen(id: string) { router.push({ name: 'reader', params: { novelId: id } }) }

// 删除会连译文和任务记录一起清掉，是不可恢复的操作：先确认
async function onRemove(id: string) {
  const novel = library.novels.find(n => n.id === id)
  const running = isActive(tasks.statusOf(id))
  const ok = window.confirm(`删除《${novel?.title ?? '这本书'}》？${running ? '它还有任务在跑，' : ''}原文、译文和任务记录会一并删除，无法恢复。`)
  if (!ok) return
  await library.removeNovel(id)
}

function openGlossary(id: string, pipeline?: string) {
  glossaryTarget.value = {
    id,
    title: library.novels.find(n => n.id === id)?.title ?? '',
    pipeline,
  }
}

// 任务面板里点「术语表」：关掉面板，看那条任务所用流水线提取到的术语（书不在当前书架上时没有标题）
function onGlossaryFromTasks(novelId: string, pipeline: string) {
  tasksOpen.value = false
  openGlossary(novelId, pipeline)
}

async function onLogout() {
  await auth.logout()
  // 任务轮询与状态由 App.vue 在路由变成 /login 时统一 reset，这里不用重复
  router.push('/login')
}

onMounted(async () => {
  await Promise.all([library.init(), pipelines.load()])
  await tasks.bootstrap() // 拉取已存在任务并启动轮询；轮询跨页面存活，去阅读器也能看到进度
})

// 任务状态一变（结束、失败、被取消）就静默刷新书架：每本书译了几章只在列表接口里
const jobKey = computed(() => library.novels.map(n => `${n.id}:${tasks.statusOf(n.id) ?? ''}`).join('|'))
watch(jobKey, () => { void library.loadNovels(true) })
</script>

<style scoped>
.lib-layout { display: flex; min-height: 100vh; }
.lib-main { flex: 1; padding: 24px 32px; }
.lib-top { display: flex; justify-content: space-between; align-items: center; margin-bottom: 20px; }
.lib-top h1 { font-size: 22px; color: var(--ink); }
.top-actions { display: flex; gap: 10px; align-items: center; }
.empty { text-align: center; color: var(--ink-soft); padding: 60px 0; font-size: 14px; }
.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(230px, 1fr)); gap: 18px; }
</style>
