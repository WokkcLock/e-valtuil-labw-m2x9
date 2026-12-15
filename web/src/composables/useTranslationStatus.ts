import type { JobState } from '../stores/tasks'
import { isActive } from '../stores/tasks'
import { progressPct, stageLabel } from './useTaskDisplay'
import type { PipelineChapterSummary } from '../types'

// none 未翻译 / queued 排队中 / running 任务进行中（预分析、提取术语、翻译都算，角标再按阶段细分）
// done 全部译完 / partial 译了一部分、现在没有任务在跑
// failed 任务失败且没译完 / cancelled 任务被取消且没译完
export type BookState =
  | 'none' | 'queued' | 'running' | 'done' | 'partial' | 'failed' | 'cancelled'

// 一本书在某条流水线下的翻译概况，来自书架列表 novel.translations 里的一项
export type ChapterProgress = PipelineChapterSummary

interface BadgeStyle { text: string; cls: string }

// 这些状态的章节已经有整章译文可以阅读；qa_failed 的译文可能有问题，但仍然可读
export function isReadableStatus(status: string | undefined): boolean {
  return status === 'translated' || status === 'qa_failed'
}

// 插画、版权页这类没有正文的章节不翻译（它们没有 chapter_translations 行，类型随接口下发）；
// 兼容旧的 skipped 状态写法
export function isSkipped(item: { translation_status: string; chapter_kind?: string }): boolean {
  return item.translation_status === 'skipped' || (!!item.chapter_kind && item.chapter_kind !== 'story')
}

export function translatedChapters(summary?: ChapterProgress): number {
  return summary?.chapter_translated ?? 0
}

// 至少有一章可以读
export function hasTranslation(summary?: ChapterProgress): boolean {
  return translatedChapters(summary) > 0
}

// 正文全部译完（插画章不算待译）。没有正文的书不算「译完」。
export function isFullyTranslated(summary?: ChapterProgress): boolean {
  return !!summary && summary.chapter_total > 0 && summary.chapter_pending === 0
}

// 由最新任务 + 章节概况推导书卡展示态：进行中的任务优先，它正在动笔；其余看这本书实际译到哪了
export function deriveBookState(job: JobState | undefined, summary?: ChapterProgress): BookState {
  if (job && isActive(job.status)) return job.status === 'queued' ? 'queued' : 'running'
  if (isFullyTranslated(summary)) return 'done'
  if (job?.status === 'failed') return 'failed'
  if (job?.status === 'cancelled') return 'cancelled'
  if (hasTranslation(summary)) return 'partial'
  return 'none'
}

export function badgeFor(state: BookState, job?: JobState, summary?: ChapterProgress): BadgeStyle {
  const chapters = `${translatedChapters(summary)} / ${summary?.chapter_total ?? 0} 章`
  switch (state) {
    case 'queued': return { text: '排队中', cls: 'b-run' }
    case 'running': {
      // 预分析中 / 提取术语中 / 翻译中，看任务上报的阶段；有可计数的进度时带上百分比
      const pct = job?.progress.total ? ` ${progressPct(job.progress)}%` : ''
      return { text: `${stageLabel(job ?? { status: 'running', stage: '' })}${pct}`, cls: 'b-run' }
    }
    case 'done': return { text: '已译完', cls: 'b-done' }
    case 'partial': return { text: `已译 ${chapters}`, cls: 'b-part' }
    case 'failed': return { text: `翻译中断 · ${chapters}`, cls: 'b-fail' }
    case 'cancelled': return { text: `已取消 · ${chapters}`, cls: 'b-part' }
    default: return { text: '未翻译', cls: 'b-none' }
  }
}

// 进度条百分比：进行中的任务看它自己上报的进度，其余看章节完成比例。
export function progressPercentOf(state: BookState, job: JobState | undefined, summary?: ChapterProgress): number {
  if (state === 'running' && job) return progressPct(job.progress)
  const total = summary?.chapter_total ?? 0
  return total > 0 ? Math.round((translatedChapters(summary) / total) * 100) : 0
}