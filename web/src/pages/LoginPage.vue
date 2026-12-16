<template>
  <div class="auth-wrap">
    <form class="auth-card" @submit.prevent="onSubmit">
      <h1>登录</h1>
      <input v-model="email" type="email" placeholder="邮箱" required />
      <input v-model="password" type="password" placeholder="密码" required />
      <p v-if="error" class="error">{{ error }}</p>
      <button class="btn-primary" type="submit" :disabled="loading">{{ loading ? '登录中…' : '登录' }}</button>
      <p class="hint">没有账号？<router-link to="/register">注册</router-link></p>
    </form>
  </div>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { useRouter, useRoute } from 'vue-router'
import { authApi } from '../api/auth'
import { useAuthStore } from '../stores/auth'

const email = ref(''), password = ref(''), loading = ref(false), error = ref('')
const router = useRouter(), route = useRoute(), auth = useAuthStore()

async function onSubmit() {
  loading.value = true
  error.value = ''
  try {
    const res = await authApi.login({ email: email.value, password: password.value })
    auth.setUser(res.data.user)
    router.push((route.query.redirect as string) || '/')
  } catch (e) {
    // 请求层对 401 一律不弹提示（别的页面上它只意味着该重新登录了），登录页得自己说
    const err = e as { status?: number; message?: string }
    error.value = err.status === 401 ? '邮箱或密码不正确' : err.message || '登录失败，请稍后再试'
  } finally { loading.value = false }
}
</script>

<style scoped>
.auth-wrap { min-height: 100vh; display: flex; align-items: center; justify-content: center; }
.auth-card { width: 320px; background: var(--paper-card); border: 1px solid var(--border);
  border-radius: 12px; padding: 32px; display: flex; flex-direction: column; gap: 14px; }
@media (max-width: 768px) {
  .auth-wrap { padding: 16px; }
  .auth-card { width: 100%; max-width: 360px; padding: 24px; }
}
.auth-card h1 { font-size: 22px; color: var(--ink); text-align: center; }
.hint { font-size: 13px; color: var(--ink-soft); text-align: center; }
.error { font-size: 13px; color: var(--danger); text-align: center; }
</style>
