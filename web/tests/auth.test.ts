import { describe, it, expect, beforeEach, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'

describe('auth store', () => {
  beforeEach(() => { setActivePinia(createPinia()); new MockAdapter(apiClient).reset() })

  it('init 拉取 session + public-config', async () => {
    vi.resetModules()
    const mock = new MockAdapter(apiClient)
    mock.onGet('/auth/session').reply(200, { code: 0, message: 'ok', data: { user: { id: 'u1', email: 'a@b.c' } } })
    mock.onGet('/auth/public-config').reply(200, { code: 0, message: 'ok', data: { registration_enabled: true } })
    const { useAuthStore } = await import('../src/stores/auth')
    const auth = useAuthStore()
    await auth.init()
    expect(auth.user?.email).toBe('a@b.c')
    expect(auth.registrationEnabled).toBe(true)
    expect(auth.initialized).toBe(true)
  })

  it('logout 清空 user', async () => {
    vi.resetModules()
    const mock = new MockAdapter(apiClient)
    mock.onGet('/auth/session').reply(200, { code: 0, message: 'ok', data: { user: { id: 'u1', email: 'a@b.c' } } })
    mock.onGet('/auth/public-config').reply(200, { code: 0, message: 'ok', data: { registration_enabled: true } })
    mock.onPost('/auth/logout').reply(200, { code: 0, message: 'ok', data: null })
    const { useAuthStore } = await import('../src/stores/auth')
    const auth = useAuthStore()
    await auth.init()
    await auth.logout()
    expect(auth.user).toBeNull()
  })
})
