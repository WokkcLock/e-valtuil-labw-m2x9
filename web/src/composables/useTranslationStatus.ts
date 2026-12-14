import type { JobState } from '../stores/tasks'
import { isActive } from '../stores/tasks'
import { progressPct, progressText } from './useTaskDisplay'

// none 未翻译 / queued 排队中 / analyzing 训练或预分析中 / translating 翻译中
// done 全部译完 / trained 训练过但还没译 / partial 译了一部分、现在没有任务在跑
// failed 任务失败且没译完 / cancelled 任务被取消且没译完
export type BookState =
  | 'none' | 'queued' | 'analyzing' | 'translating'
  | 'done' | 'trained' | 'partial' | 'failed' | 'cancelled'

// 一本书正文（story）章节的翻译概况，来自书架列表
export interface ChapterProgress {
  chapter_total: number
  chapter_translated: number
  chapter_pending: number
}

interface BadgeStyle { text: string; cls: string }

// 这些状态的章节已经有整章译文可以阅读；qa_failed 的译文可能有问题，但仍然可读
export function isReadableStatus(status: string | undefined): boolean {
  return status === 'translated' || status === 'qa_failed'
}

export function translatedChapters(summary?: ChapterProgress): number {
  return summary?.chapter_translated ?? 0
}

// 至少有一章可以读
export function hasTranslation(summary?: ChapterProgress): boolean {
  return translatedChapters(summary) > 0
}

// 正文全部译完（跳过的章节不算待译）。没有正文的书不算「译完」。
export function isFullyTranslated(summary?: ChapterProgress): boolean {
  return !!summary && summary.chapter_total > 0 && summary.chapter_pending === 0
}

// 任务处于预分析阶段：训练任务不管跑到哪个状态，或翻译任务进入了 bootstrap 阶段
export function isAnalysisPhase(job: Pick<JobState, 'mode' | 'status'>): boolean {
  return job.mode === 'analyze' || job.status === 'bootstrap'
}

// 由最新任务 + 章节概况推导书卡展示态：进行中的任务优先，它正在动笔；其余看这本书实际译到哪了
export function deriveBookState(job: JobState | undefined, summary?: ChapterProgress): BookState {
  if (job && isActive(job.status)) {
    if (job.status === 'queued') return 'queued'
    if (isAnalysisPhase(job)) return 'analyzing'
    return 'translating'
  }
  if (isFullyTranslated(summary)) return 'done'
  if (job?.status === 'failed') return 'failed'
  if (job?.status === 'cancelled') return 'cancelled'
  if (hasTranslation(summary)) return 'partial'
  if (job?.mode === 'analyze' && job.status === 'done') return 'trained'
  return 'none'
}

export function badgeFor(state: BookState, job?: JobState, summary?: ChapterProgress): BadgeStyle {
  const chapters = `${translatedChapters(summary)} / ${summary?.chapter_total ?? 0} 章`
  switch (state) {
    case 'queued': return { text: '排队中', cls: 'b-run' }
    case 'analyzing':
      // 训练任务在按轮上报后带上轮次；翻译任务里的预分析阶段没有轮次，只说在预分析
      if (job?.mode === 'analyze') {
        const rounds = job.progress.unit === 'round' && job.progress.total > 0 ? ` · ${progressText(job.progress)}` : ''
        return { text: `训练中${rounds}`, cls: 'b-run' }
      }
      return { text: '预分析中', cls: 'b-run' }
    case 'translating':
      return { text: job?.progress.total ? `翻译中 ${progressPct(job.progress)}%` : '翻译中', cls: 'b-run' }
    case 'done': return { text: '已译完', cls: 'b-done' }
    case 'trained': return { text: '已训练 · 未翻译', cls: 'b-info' }
    case 'partial': return { text: `已译 ${chapters}`, cls: 'b-part' }
    case 'failed':
      return job?.mode === 'analyze'
        ? { text: '训练失败', cls: 'b-fail' }
        : { text: `翻译中断 · ${chapters}`, cls: 'b-fail' }
    case 'cancelled': return { text: `已取消 · ${chapters}`, cls: 'b-part' }
    default: return { text: '未翻译', cls: 'b-none' }
  }
}

// 进度条百分比：进行中的任务看它自己上报的进度，其余看章节完成比例。
// 训练按轮上报（最多跑几轮），所以进度条到不了 100% 就结束是正常的。
export function progressPercentOf(state: BookState, job: JobState | undefined, summary?: ChapterProgress): number {
  if ((state === 'translating' || state === 'analyzing') && job) return progressPct(job.progress)
  const total = summary?.chapter_total ?? 0
  return total > 0 ? Math.round((translatedChapters(summary) / total) * 100) : 0
}
