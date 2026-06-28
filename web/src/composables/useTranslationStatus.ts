import type { TaskStatus } from '../types'

export type BookState = 'none' | 'translating' | 'done' | 'failed'

export interface BadgeStyle { text: string; cls: string }

// 由 tasks store 的状态 + 进度推导书卡展示态
export function deriveBookState(taskStatus: TaskStatus | undefined, progress?: { translated: number; total: number }): BookState {
  void progress
  if (taskStatus === 'done') return 'done'
  if (taskStatus === 'failed') return 'failed'
  if (taskStatus && ['queued', 'running', 'bootstrap', 'translating'].includes(taskStatus)) return 'translating'
  return 'none'
}

export function badgeFor(state: BookState, progress?: { translated: number; total: number }): BadgeStyle {
  switch (state) {
    case 'done': return { text: '已译完', cls: 'b-done' }
    case 'failed': return { text: '翻译失败', cls: 'b-fail' }
    case 'translating': {
      const pct = progress && progress.total > 0 ? Math.round((progress.translated / progress.total) * 100) : 0
      return { text: `翻译中 ${pct}%`, cls: 'b-run' }
    }
    default: return { text: '未翻译', cls: 'b-none' }
  }
}
