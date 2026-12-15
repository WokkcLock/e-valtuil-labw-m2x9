import type { JobState } from '../src/stores/tasks'
import type { StartTaskResult } from '../src/types'

export const envelope = (data: unknown) => [200, { code: 0, message: 'ok', data }] as const

export function job(over: Partial<JobState> = {}): JobState {
  return {
    job_id: 'j1', novel_id: 'n1', status: 'running', stage: 'translating', pipeline_name: 'jsonl_window', mode: 'translate',
    created_at: 0, updated_at: 0, progress: { unit: 'block', done: 5, total: 10 }, ...over,
  }
}

export const started = (over: Partial<StartTaskResult> = {}): StartTaskResult => ({
  job_id: 'j1', status: 'queued', pipeline_name: 'bootstrap_qa', mode: 'translate', reused: false, ...over,
})