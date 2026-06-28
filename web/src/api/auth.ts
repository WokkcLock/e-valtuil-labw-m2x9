import apiClient from './client'
import type { UserInfo } from '../types'

export const authApi = {
  sendCode(email: string) {
    return apiClient.post('/auth/register/send-code', { email })
  },
  register(body: { email: string; password: string; verification_code: string }) {
    return apiClient.post('/auth/register', body)
  },
  login(body: { email: string; password: string }) {
    return apiClient.post<{ user: UserInfo }>('/auth/login', body)
  },
  logout() {
    return apiClient.post('/auth/logout')
  },
  session() {
    return apiClient.get<{ user: UserInfo | null }>('/auth/session')
  },
  publicConfig() {
    return apiClient.get<{ registration_enabled: boolean }>('/auth/public-config')
  },
}
