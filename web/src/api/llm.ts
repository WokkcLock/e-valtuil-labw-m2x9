import apiClient from './client'
import type { LlmApiType, LlmBinding, LlmBindingInput, LlmProvider, LlmProviderBody, LlmTestResult } from '../types'

// 用户自己的 LLM provider 与流水线装载；接口全部需要登录态
export const llmApi = {
  listApiTypes: () => apiClient.get<{ items: LlmApiType[] }>('/llm/api-types'),
  listProviders: () => apiClient.get<{ items: LlmProvider[] }>('/llm/providers'),
  createProvider: (body: LlmProviderBody) => apiClient.post<LlmProvider>('/llm/providers', body),
  updateProvider: (id: string, body: LlmProviderBody) =>
    apiClient.put<LlmProvider>(`/llm/providers/${id}`, body),
  deleteProvider: (id: string) => apiClient.delete<{ items: LlmProvider[] }>(`/llm/providers/${id}`),
  // 返回 { ok, latency_ms, error }：连通失败也是 200，靠 ok 字段区分
  testProvider: (id: string) => apiClient.post<LlmTestResult>(`/llm/providers/${id}/test`),
  listBindings: () => apiClient.get<{ items: LlmBinding[] }>('/llm/bindings'),
  // 整条流水线的装载一次性替换（没带的槽位等于清空）
  putBindings: (pipeline: string, items: LlmBindingInput[]) =>
    apiClient.put<{ items: LlmBinding[] }>(`/llm/bindings/${pipeline}`, { items }),
}
