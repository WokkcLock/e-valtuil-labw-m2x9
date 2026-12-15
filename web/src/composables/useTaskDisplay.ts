import type { PipelineInfo, TaskDetail, TaskProgress, TaskStatus } from '../types'

// 内置流水线在界面上的简称；没收录的流水线直接显示注册名
const PIPELINE_LABELS: Record<string, string> = {
  bootstrap_qa: '精翻（预分析 + QA）',
  jsonl_window: '窗口直译（术语提取）',
}

// 空间紧张的地方（按钮上）用的更短叫法；没有短名就用注册名
const PIPELINE_SHORT: Record<string, string> = {
  bootstrap_qa: '精翻',
  jsonl_window: '直译',
}

export function pipelineLabel(name: string | null | undefined): string {
  if (!name) return '未知来源'
  return PIPELINE_LABELS[name] ?? name
}

export function pipelineShort(name: string | null | undefined): string {
  return (name && (PIPELINE_SHORT[name] ?? name)) || '该流水线'
}

// 任务状态对应的角标样式类（全局样式 .badge.b-*）
export function statusClass(status: string): string {
  if (status === 'done') return 'b-done'
  if (status === 'failed') return 'b-fail'
  if (status === 'cancelled') return 'b-part'
  return 'b-run'
}

const MODE_LABELS: Record<string, string> = {
  translate: '翻译',
  retranslate: '重译',
}

// 任务的 mode：内置的两个有固定叫法，动作（预分析、提取术语……）用流水线自己声明的 label，
// 流水线列表没拉到（或没有这个动作）时直接显示 key
export function modeLabel(mode: string, pipeline?: Pick<PipelineInfo, 'actions'> | null): string {
  return pipeline?.actions?.find(a => a.key === mode)?.label ?? MODE_LABELS[mode] ?? mode
}

const STATUS_LABELS: Record<TaskStatus, string> = {
  queued: '排队中',
  running: '运行中',
  done: '已完成',
  failed: '失败',
  cancelled: '已取消',
}

export function statusLabel(status: string): string {
  return STATUS_LABELS[status as TaskStatus] ?? status
}

// running 任务按 stage 细分的叫法；不认识的阶段仍叫「运行中」
export const STAGE_LABELS: Record<string, string> = {
  bootstrap: '预分析中',
  glossary: '提取术语中',
  translating: '翻译中',
}

// 一条任务现在显示成什么：进行中看阶段，其余看状态
export function stageLabel(job: Pick<TaskDetail, 'status' | 'stage'>): string {
  return job.status === 'running' ? (STAGE_LABELS[job.stage] ?? STATUS_LABELS.running) : statusLabel(job.status)
}

const UNIT_WORDS: Record<string, string> = {
  block: '块',
  round: '轮',
  section: '段',
  paragraph: '段',
  chapter: '章',
}

// 进度文案：块进度写成「12 / 40 块」，轮次写成「第 2 / 4 轮」；不认识的单位只给数字
export function progressText(progress: TaskProgress): string {
  if (progress.unit === 'round') return `第 ${progress.done} / ${progress.total} 轮`
  const word = UNIT_WORDS[progress.unit]
  return word ? `${progress.done} / ${progress.total} ${word}` : `${progress.done} / ${progress.total}`
}

export function progressPct(progress: TaskProgress): number {
  if (progress.total <= 0) return 0
  return Math.min(100, Math.round((progress.done / progress.total) * 100))
}

// 一条任务当前阶段的进度文案；没有可显示的进度时返回空串，调用方据此省掉这一段。
// 预分析阶段（stage = bootstrap）流水线可能已经先报出后面翻译阶段的块数，那不是这个阶段的进度，
// 只有按轮上报的才算数；总数为 0（还没上报，或流水线不上报）也不写成「0 / 0」。
export function stageProgressText(job: Pick<TaskDetail, 'status' | 'stage' | 'progress'>): string {
  if (job.stage === 'bootstrap' && job.progress.unit !== 'round') return ''
  if (job.progress.total <= 0) return ''
  return progressText(job.progress)
}

// 已用时长：从 `fromSec` 到 `toSec`（不传则到当前时间），时间都是 Unix 秒
export function formatElapsed(fromSec: number, toSec?: number): string {
  const secs = Math.max(0, (toSec ?? Math.floor(Date.now() / 1000)) - fromSec)
  if (secs < 60) return `${secs} 秒`
  const minutes = Math.floor(secs / 60)
  if (minutes < 60) return `${minutes} 分 ${String(secs % 60).padStart(2, '0')} 秒`
  return `${Math.floor(minutes / 60)} 小时 ${String(minutes % 60).padStart(2, '0')} 分`
}

export function formatTime(sec: number): string {
  const d = new Date(sec * 1000)
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`
}