import { defineStore } from 'pinia'
import { ref } from 'vue'
import { authApi, type UserInfo } from '../api/auth'

export const useAuthStore = defineStore('auth', () => {
  const user = ref<UserInfo | null>(null)
  const loading = ref(false)
  const initialized = ref(false)
  let initPromise: Promise<void> | null = null

  async function init() {
    if (initialized.value) {
      return
    }
    if (initPromise) {
      return initPromise
    }

    initPromise = (async () => {
      try {
        const res = await authApi.getSession()
        user.value = res.data.user
      } catch {
        user.value = null
      } finally {
        initialized.value = true
        initPromise = null
      }
    })()

    return initPromise
  }

  async function login(email: string, password: string) {
    loading.value = true
    try {
      const res = await authApi.login(email, password)
      user.value = res.data.user
      initialized.value = true
    } finally {
      loading.value = false
    }
  }

  async function logout() {
    await authApi.logout()
    user.value = null
    initialized.value = true
  }

  const isLoggedIn = () => !!user.value

  return { user, loading, initialized, init, login, logout, isLoggedIn }
})
