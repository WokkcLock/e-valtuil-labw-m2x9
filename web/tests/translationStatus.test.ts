import { describe, it, expect } from 'vitest'
import {
  badgeFor, deriveBookState, hasTranslation, isFullyTranslated, isReadableStatus, progressPercentOf,
  type ChapterProgress,
} from '../src/composables/useTranslationStatus'
import { formatElapsed, modeLabel, pipelineLabel, pipelineShort, progressPct, progressText, stageProgressText, statusLabel } from '../src/composables/useTaskDisplay'
import type { JobState } from '../src/stores/tasks'

const job = (over: Partial<JobState> = {}): JobState => ({
  job_id: 'j1', novel_id: 'n1', status: 'translating', pipeline_name: 'jsonl_window', mode: 'translate',
  created_at: 0, updated_at: 0, progress: { unit: 'block', done: 5, total: 10 }, ...over,
})

const summary = (over: Partial<ChapterProgress> = {}): ChapterProgress => ({
  chapter_total: 10, chapter_translated: 0, chapter_pending: 10, ...over,
})

describe('deriveBookState：进行中的任务优先，其次看实际译到哪了', () => {
  it('没有任务也没有译文 → none', () => {
    expect(deriveBookState(undefined, undefined)).toBe('none')
    expect(deriveBookState(undefined, summary())).toBe('none')
  })

  it('进行中的任务', () => {
    expect(deriveBookState(job({ status: 'queued' }), summary())).toBe('queued')
    expect(deriveBookState(job({ status: 'running' }), summary())).toBe('translating')
    // 训练任务不管状态是 running 还是 bootstrap 都算「分析中」
    expect(deriveBookState(job({ status: 'running', mode: 'analyze' }), summary())).toBe('analyzing')
    // 翻译任务里的预分析阶段同样算
    expect(deriveBookState(job({ status: 'bootstrap' }), summary())).toBe('analyzing')
    expect(deriveBookState(job({ status: 'bootstrap', mode: 'retranslate' }), summary())).toBe('analyzing')
    // 已经全部译完但又在重译：以任务为准
    expect(deriveBookState(job({ mode: 'retranslate' }), summary({ chapter_pending: 0, chapter_translated: 10 }))).toBe('translating')
  })

  it('任务结束后看章节', () => {
    const done = summary({ chapter_translated: 10, chapter_pending: 0 })
    expect(deriveBookState(job({ status: 'done' }), done)).toBe('done')
    // 译完了的任务即使后来被取消/失败，书还是译完的
    expect(deriveBookState(job({ status: 'cancelled' }), done)).toBe('done')

    expect(deriveBookState(job({ status: 'failed' }), summary())).toBe('failed')
    expect(deriveBookState(job({ status: 'failed' }), summary({ chapter_translated: 4 }))).toBe('failed')
    expect(deriveBookState(job({ status: 'cancelled' }), summary({ chapter_translated: 4 }))).toBe('cancelled')

    // 译了一部分、没有任务记录（比如任务被删了）
    expect(deriveBookState(undefined, summary({ chapter_translated: 4 }))).toBe('partial')
    // 训练完成但一章都没译
    expect(deriveBookState(job({ status: 'done', mode: 'analyze' }), summary())).toBe('trained')
    // 训练完成、之前又译过一部分
    expect(deriveBookState(job({ status: 'done', mode: 'analyze' }), summary({ chapter_translated: 2 }))).toBe('partial')
  })

  it('isFullyTranslated：跳过的章节不算待译；没有正文的书不算译完', () => {
    expect(isFullyTranslated(undefined)).toBe(false)
    expect(isFullyTranslated(summary({ chapter_total: 0, chapter_pending: 0 }))).toBe(false)
    expect(isFullyTranslated(summary({ chapter_translated: 8, chapter_pending: 0 }))).toBe(true, '另 2 章是跳过的')
    expect(isFullyTranslated(summary({ chapter_translated: 9, chapter_pending: 1 }))).toBe(false)
    expect(hasTranslation(summary({ chapter_translated: 1 }))).toBe(true)
    expect(hasTranslation(summary())).toBe(false)
  })

  it('isReadableStatus', () => {
    expect(isReadableStatus('translated')).toBe(true)
    expect(isReadableStatus('qa_failed')).toBe(true)
    expect(isReadableStatus('no_translate')).toBe(false)
    expect(isReadableStatus('translating')).toBe(false)
    expect(isReadableStatus(undefined)).toBe(false)
  })
})

describe('badgeFor 与进度条', () => {
  it('角标文案', () => {
    expect(badgeFor('none')).toEqual({ text: '未翻译', cls: 'b-none' })
    expect(badgeFor('queued')).toEqual({ text: '排队中', cls: 'b-run' })
    expect(badgeFor('analyzing', job({ mode: 'analyze', status: 'bootstrap', progress: { unit: 'round', done: 2, total: 4 } })))
      .toEqual({ text: '训练中 · 第 2 / 4 轮', cls: 'b-run' })
    expect(badgeFor('analyzing', job({ status: 'bootstrap', progress: { unit: 'block', done: 0, total: 40 } })))
      .toEqual({ text: '预分析中', cls: 'b-run' })
    expect(badgeFor('translating', job())).toEqual({ text: '翻译中 50%', cls: 'b-run' })
    expect(badgeFor('translating', job({ progress: { unit: 'block', done: 0, total: 0 } }))).toEqual({ text: '翻译中', cls: 'b-run' })
    expect(badgeFor('done')).toEqual({ text: '已译完', cls: 'b-done' })
    expect(badgeFor('trained')).toEqual({ text: '已训练 · 未翻译', cls: 'b-info' })
    expect(badgeFor('partial', undefined, summary({ chapter_translated: 3 }))).toEqual({ text: '已译 3 / 10 章', cls: 'b-part' })
    expect(badgeFor('failed', job({ status: 'failed' }), summary({ chapter_translated: 3 }))).toEqual({ text: '翻译中断 · 3 / 10 章', cls: 'b-fail' })
    expect(badgeFor('failed', job({ status: 'failed', mode: 'analyze' }))).toEqual({ text: '训练失败', cls: 'b-fail' })
    expect(badgeFor('cancelled', job({ status: 'cancelled' }), summary({ chapter_translated: 3 }))).toEqual({ text: '已取消 · 3 / 10 章', cls: 'b-part' })
  })

  it('进度条：进行中的任务用它上报的进度，其余看章节比例', () => {
    expect(progressPercentOf('translating', job(), summary())).toBe(50)
    expect(progressPercentOf('analyzing', job({ progress: { unit: 'round', done: 1, total: 4 } }), summary())).toBe(25)
    expect(progressPercentOf('partial', undefined, summary({ chapter_translated: 3 }))).toBe(30)
    expect(progressPercentOf('none', undefined, summary())).toBe(0)
    expect(progressPercentOf('none', undefined, undefined)).toBe(0)
  })
})

describe('展示文案', () => {
  it('进度', () => {
    expect(progressText({ unit: 'block', done: 12, total: 40 })).toBe('12 / 40 块')
    expect(progressText({ unit: 'round', done: 2, total: 4 })).toBe('第 2 / 4 轮')
    expect(progressText({ unit: 'section', done: 1, total: 3 })).toBe('1 / 3 段')
    expect(progressText({ unit: 'widget', done: 1, total: 3 })).toBe('1 / 3')
    expect(progressPct({ unit: 'block', done: 0, total: 0 })).toBe(0)
    expect(progressPct({ unit: 'block', done: 15, total: 10 })).toBe(100)
    expect(progressPct({ unit: 'block', done: 1, total: 3 })).toBe(33)
  })

  it('阶段进度：预分析阶段只认轮次，总数为 0 不显示', () => {
    expect(stageProgressText(job())).toBe('5 / 10 块')
    expect(stageProgressText(job({ mode: 'analyze', status: 'bootstrap', progress: { unit: 'round', done: 1, total: 4 } })))
      .toBe('第 1 / 4 轮')
    // 流水线一上来先报的是后面翻译阶段的块数，不是预分析的进度
    expect(stageProgressText(job({ mode: 'analyze', status: 'bootstrap', progress: { unit: 'block', done: 0, total: 172 } }))).toBe('')
    // 还没上报、或流水线自己不上报：不写成「0 / 0」
    expect(stageProgressText(job({ progress: { unit: 'block', done: 0, total: 0 } }))).toBe('')
  })

  it('标签', () => {
    expect(pipelineLabel('jsonl_window')).toBe('窗口直译（术语提取）')
    expect(pipelineLabel('bootstrap_qa')).toBe('精翻（预分析 + QA）')
    expect(pipelineLabel('custom_pipe')).toBe('custom_pipe')
    expect(pipelineLabel(null)).toBe('未知来源')
    expect(pipelineShort('jsonl_window')).toBe('直译')
    expect(pipelineShort('custom_pipe')).toBe('custom_pipe')
    expect(pipelineShort(undefined)).toBe('该流水线')
    expect(modeLabel('analyze')).toBe('训练')
    expect(modeLabel('retranslate')).toBe('重译')
    expect(modeLabel('translate')).toBe('翻译')
    expect(statusLabel('bootstrap')).toBe('预分析中')
    expect(statusLabel('whatever')).toBe('whatever')
  })

  it('用时', () => {
    expect(formatElapsed(100, 100)).toBe('0 秒')
    expect(formatElapsed(100, 159)).toBe('59 秒')
    expect(formatElapsed(100, 160)).toBe('1 分 00 秒')
    expect(formatElapsed(100, 100 + 3725)).toBe('1 小时 02 分')
    // 不传结束时间就到「现在」
    const now = Math.floor(Date.now() / 1000)
    expect(formatElapsed(now - 5)).toBe('5 秒')
    expect(formatElapsed(now + 100)).toBe('0 秒')
  })
})
