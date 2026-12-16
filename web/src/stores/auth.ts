import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { authApi } from '../api/auth'
import type { UserInfo } from '../types'

export const useAuthStore = defineStore('auth', () => {
  const user = ref<UserInfo | null>(null)
  const initialized = ref(false)
  const registrationEnabled = ref(false)
  const isAdmin = computed(() => user.value?.is_admin === true)

  async function init() {
    try {
      const [sess, cfg] = await Promise.all([authApi.session(), authApi.publicConfig()])
      user.value = sess.data.user
      registrationEnabled.value = cfg.data.registration_enabled
    } catch {
      user.value = null
    } finally {
      initialized.value = true
    }
  }

  function setUser(u: UserInfo) { user.value = u }

  async function logout() {
    try { await authApi.logout() } catch {}
    user.value = null
  }

  return { user, initialized, registrationEnabled, isAdmin, init, setUser, logout }
})
