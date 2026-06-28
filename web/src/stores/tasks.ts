import { defineStore } from 'pinia'
import { ref } from 'vue'
import { tasksApi } from '../api/tasks'
import type { TaskStatus } from '../types'

interface JobState {
  job_id: string
  novel_id: string
  status: TaskStatus
  progress: { translated: number; total: number }
}

const POLL_MS = 3000
const TERMINAL: TaskStatus[] = ['done', 'failed', 'cancelled']
const ACTIVE: TaskStatus[] = ['queued', 'running', 'bootstrap', 'translating']

export const useTasksStore = defineStore('tasks', () => {
  // novel_id -> JobState
  const byNovel = ref<Map<string, JobState>>(new Map())
  const timers = ref<Map<string, ReturnType<typeof setTimeout>>>(new Map())

  function statusOf(novelId: string): TaskStatus | undefined {
    return byNovel.value.get(novelId)?.status
  }
  function progressOf(novelId: string) {
    return byNovel.value.get(novelId)?.progress
  }

  async function startTranslation(novelId: string) {
    const res = await tasksApi.create(novelId)
    const job_id = res.data.job_id
    // 用户视角：入队成功即视为「正在翻译」，避免 queued→translating 之间的瞬时空白态。
    byNovel.value.set(novelId, { job_id, novel_id: novelId, status: 'translating', progress: { translated: 0, total: 0 } })
    schedulePoll(novelId, job_id)
  }

  async function pollOnce(novelId: string, jobId: string) {
    try {
      const res = await tasksApi.detail(jobId)
      const d = res.data
      const cur = byNovel.value.get(novelId)
      if (!cur) return
      cur.status = d.status
      cur.progress = { translated: d.progress.sections.translated, total: d.progress.sections.total }
      if (TERMINAL.includes(d.status)) {
        clearTimer(novelId)
        return
      }
    } catch { /* 单次失败忽略，继续轮询 */ }
    schedulePoll(novelId, jobId)
  }

  function schedulePoll(novelId: string, jobId: string) {
    clearTimer(novelId)
    const t = setTimeout(() => pollOnce(novelId, jobId), POLL_MS)
    timers.value.set(novelId, t)
  }
  function clearTimer(novelId: string) {
    const t = timers.value.get(novelId)
    if (t) { clearTimeout(t); timers.value.delete(novelId) }
  }
  function stopAllPolling() {
    timers.value.forEach(t => clearTimeout(t))
    timers.value.clear()
  }

  // 书架页 mount 时：拉取已有任务列表，对活跃任务恢复轮询
  async function bootstrap() {
    try {
      const res = await tasksApi.list(1, 100)
      for (const item of res.data.items) {
        if (ACTIVE.includes(item.status)) {
          byNovel.value.set(item.novel_id, { job_id: item.job_id, novel_id: item.novel_id, status: item.status, progress: { translated: 0, total: 0 } })
          schedulePoll(item.novel_id, item.job_id)
        }
      }
    } catch {}
  }

  return { statusOf, progressOf, startTranslation, pollOnce, stopAllPolling, bootstrap }
})
