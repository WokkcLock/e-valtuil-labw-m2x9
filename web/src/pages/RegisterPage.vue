<template>
  <div class="auth-wrap">
    <form class="auth-card" @submit.prevent="onRegister">
      <h1>注册</h1>
      <input v-model="email" type="email" placeholder="邮箱" required />
      <div class="code-row">
        <input v-model="code" placeholder="验证码" required />
        <button type="button" class="btn-ghost" :disabled="cooldown > 0" @click="onSendCode">
          {{ cooldown > 0 ? `${cooldown}s` : '获取' }}
        </button>
      </div>
      <input v-model="password" type="password" placeholder="密码" required />
      <button class="btn-primary" type="submit" :disabled="loading">注册</button>
      <p class="hint">已有账号？<router-link to="/login">登录</router-link></p>
    </form>
  </div>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { useRouter } from 'vue-router'
import { authApi } from '../api/auth'

const email = ref(''), code = ref(''), password = ref(''), loading = ref(false)
const cooldown = ref(0)
const router = useRouter()

async function onSendCode() {
  if (!email.value) return
  await authApi.sendCode(email.value)
  cooldown.value = 60
  const t = setInterval(() => { cooldown.value--; if (cooldown.value <= 0) clearInterval(t) }, 1000)
}

async function onRegister() {
  loading.value = true
  try {
    await authApi.register({ email: email.value, password: password.value, verification_code: code.value })
    router.push('/login')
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
.code-row { display: flex; gap: 8px; }
.code-row input { flex: 1; }
.hint { font-size: 13px; color: var(--ink-soft); text-align: center; }
</style>
