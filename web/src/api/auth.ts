import apiClient from './client'

export interface UserInfo {
  id: string
  email: string
}

export const authApi = {
  login(email: string, password: string) {
    return apiClient.post<{ user: UserInfo }>('/auth/login', { email, password })
  },

  register(email: string, password: string, verificationCode: string) {
    return apiClient.post('/auth/register', {
      email,
      password,
      verification_code: verificationCode,
    })
  },

  sendCode(email: string) {
    return apiClient.post('/auth/register/send-code', { email })
  },

  logout() {
    return apiClient.post('/auth/logout')
  },

  getSession() {
    return apiClient.get<{ user: UserInfo }>('/auth/session')
  },

  getPublicConfig() {
    return apiClient.get<{ registration_enabled: boolean }>('/auth/public-config')
  },
}
