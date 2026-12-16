import apiClient from './client'
import type { AdminUserItem, AdminUserListResponse } from '../types'

// 账户管理：只有管理员能调（非管理员 403 admin_only）
export const adminApi = {
  listUsers: () => apiClient.get<AdminUserListResponse>('/admin/users'),
  createUser: (body: { email: string; password: string }) => apiClient.post<AdminUserItem>('/admin/users', body),
  // 重置后该账户的全部会话失效
  resetPassword: (id: string, password: string) =>
    apiClient.post<null>(`/admin/users/${id}/password`, { password }),
}
