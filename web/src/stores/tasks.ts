import { defineStore } from 'pinia'
import { ref } from 'vue'
import { tasksApi } from '../api/tasks'
import type { StartTaskResult, TaskDetail, TaskListItem, TaskMode, TaskStatus } from '../types'

/** 一本书最新那条任务在界面上的状态（字段与任务详情一致）。 */
export type JobState = TaskDetail

const POLL_MS = 3000
const PAGE_SIZE = 100
// 一次最多翻这么多页来找出每本书的最新任务；再多说明历史任务积压得很厉害
const MAX_PAGES = 10

export function isActive(status: TaskStatus | undefined): boolean {
  return status === 'queued' || status === 'running'
}

// 动笔翻译的任务（普通翻译 / 重译）：只有它们的流水线才算「现有译文是谁产出的」，动作任务（预分析、提取术语）不算
function isTranslation(mode: string): boolean {
  return mode === 'translate' || mode === 'retranslate'
}

// 与服务端列表的排序一致：创建时间只精确到秒，相同时再比 id，保证「谁更新」是稳定的
function isNewer(
  a: Pick<TaskDetail, 'created_at' | 'job_id'>,
  b: Pick<TaskDetail, 'created_at' | 'job_id'>,
): boolean {
  return a.created_at > b.created_at || (a.created_at === b.created_at && a.job_id > b.job_id)
}

function nowSec(): number {
  return Math.floor(Date.now() / 1000)
}

export const useTasksStore = defineStore('tasks', () => {
  // novel_id -> 最新的那条任务（不分模式）
  const byNovel = ref<Map<string, JobState>>(new Map())
  // novel_id -> 最近一条动笔翻译的任务所用的流水线，即「现有译文是谁产出的」
  const translatedBy = ref<Map<string, string>>(new Map())
  // 正在提交「开始」请求的书，用来挡住连点
  const starting = ref<Set<string>>(new Set())
  const timers = new Map<string, ReturnType<typeof setTimeout>>()

  function jobOf(novelId: string): JobState | undefined {
    return byNovel.value.get(novelId)
  }
  function statusOf(novelId: string): TaskStatus | undefined {
    return jobOf(novelId)?.status
  }
  function pipelineOf(novelId: string): string | undefined {
    return translatedBy.value.get(novelId)
  }
  function isStarting(novelId: string): boolean {
    return starting.value.has(novelId)
  }

  // 采纳一条任务状态。同一条任务总是采纳最新数据；不同任务只采纳更新的那条，
  // 迟到的轮询结果不会盖掉用户刚发起的新任务。
  function apply(job: JobState) {
    const cur = byNovel.value.get(job.novel_id)
    if (cur && cur.job_id !== job.job_id && !isNewer(job, cur)) return
    byNovel.value.set(job.novel_id, { ...job })
    if (isTranslation(job.mode)) translatedBy.value.set(job.novel_id, job.pipeline_name)
  }

  async function start(
    novelId: string,
    opts: { pipeline?: string; mode: TaskMode },
  ): Promise<StartTaskResult | null> {
    if (starting.value.has(novelId)) return null
    starting.value.add(novelId)
    try {
      const res = await tasksApi.create({
        novel_id: novelId,
        ...(opts.pipeline ? { pipeline_name: opts.pipeline } : {}),
        mode: opts.mode,
      })
      const job = res.data
      apply({
        job_id: job.job_id,
        novel_id: novelId,
        status: job.status,
        pipeline_name: job.pipeline_name,
        mode: job.mode,
        stage: '',
        progress: { done: 0, total: 0, unit: 'block' },
        created_at: nowSec(),
        updated_at: nowSec(),
      })
      if (isActive(job.status)) schedulePoll(novelId, job.job_id)
      return job
    } finally {
      starting.value.delete(novelId)
    }
  }

  // 取消一条任务。服务端立刻把它标为 cancelled，正在跑的流水线在下一个检查点停下。
  // `jobId` 用于取消列表里的任意一条活跃任务；不传则取消这本书最新的一条。
  async function cancel(novelId: string, jobId?: string) {
    const job = byNovel.value.get(novelId)
    const target = jobId ?? job?.job_id
    if (!target) return
    await tasksApi.cancel(target)
    // 取消的正好是书卡上显示的那条任务时，同步它的状态
    if (job && job.job_id === target && isActive(job.status)) {
      clearTimer(novelId)
      apply({ ...job, status: 'cancelled', updated_at: nowSec() })
    }
  }

  async function pollOnce(novelId: string, jobId: string) {
    try {
      const res = await tasksApi.detail(jobId)
      apply(res.data)
      if (!isActive(res.data.status)) {
        clearTimer(novelId)
        return
      }
    } catch { /* 单次失败忽略，继续轮询 */ }
    schedulePoll(novelId, jobId)
  }

  function schedulePoll(novelId: string, jobId: string) {
    clearTimer(novelId)
    timers.set(novelId, setTimeout(() => pollOnce(novelId, jobId), POLL_MS))
  }
  function clearTimer(novelId: string) {
    const t = timers.get(novelId)
    if (t) { clearTimeout(t); timers.delete(novelId) }
  }

  // 清掉所有计时器（退出登录时用）。轮询跨页面存活：阅读器页也靠它刷新目录
  function stopAllPolling() {
    timers.forEach(t => clearTimeout(t))
    timers.clear()
  }

  function reset() {
    stopAllPolling()
    byNovel.value = new Map()
    translatedBy.value = new Map()
    starting.value = new Set()
  }

  // 进页面时：拉取已有任务，每本书取最新的一条为权威状态。
  //   - 活跃态(queued/running)：填状态 + 启动轮询
  //   - 终态(done/failed/cancelled)：只填状态，不轮询
  //   - 没有任务记录的书：jobOf 返回 undefined，书卡按「未翻译」处理
  async function bootstrap() {
    const latest = new Map<string, TaskListItem>()
    // 列表最新的在前：每本书第一条遇到的翻译任务就是现有译文的产出者
    const translators = new Map<string, string>()
    try {
      for (let page = 1; page <= MAX_PAGES; page++) {
        const res = await tasksApi.list(page, PAGE_SIZE)
        for (const item of res.data.items) {
          const cur = latest.get(item.novel_id)
          if (!cur || isNewer(item, cur)) latest.set(item.novel_id, item)
          if (isTranslation(item.mode) && !translators.has(item.novel_id)) {
            translators.set(item.novel_id, item.pipeline_name)
          }
        }
        if (res.data.items.length < PAGE_SIZE) break
      }
    } catch {
      return // 拉不到就保持现状
    }
    for (const [novelId, pipeline] of translators) translatedBy.value.set(novelId, pipeline)
    for (const item of latest.values()) {
      apply(item)
      if (isActive(item.status)) schedulePoll(item.novel_id, item.job_id)
    }
  }

  // starting / timers 只在 store 内部用，不对外暴露
  return {
    byNovel, translatedBy,
    jobOf, statusOf, pipelineOf, isStarting, apply,
    start, cancel, pollOnce, stopAllPolling, reset, bootstrap,
  }
})