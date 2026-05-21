<template>
  <div class="auth-page">
    <div class="auth-card">
      <h1>Register</h1>
      <div v-if="step === 1">
        <div class="form-group">
          <label>Email</label>
          <input v-model="email" type="email" required placeholder="your@email.com" />
        </div>
        <p v-if="error" class="error">{{ error }}</p>
        <button class="btn-primary" @click="handleSendCode" :disabled="sending">
          {{ sending ? 'Sending...' : 'Send Verification Code' }}
        </button>
      </div>
      <div v-else>
        <div class="form-group">
          <label>Email</label>
          <input :value="email" disabled />
        </div>
        <div class="form-group">
          <label>Verification Code</label>
          <input v-model="code" type="text" required placeholder="123456" maxlength="6" />
        </div>
        <div class="form-group">
          <label>Password (min 8 chars)</label>
          <input v-model="password" type="password" required placeholder="Password" />
        </div>
        <p v-if="error" class="error">{{ error }}</p>
        <button class="btn-primary" @click="handleRegister" :disabled="loading">
          {{ loading ? 'Registering...' : 'Register' }}
        </button>
      </div>
      <p class="hint">
        Already have an account? <router-link to="/login">Login</router-link>
      </p>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { useRouter } from 'vue-router'
import { authApi } from '../api/auth'

const router = useRouter()
const step = ref(1)
const email = ref('')
const code = ref('')
const password = ref('')
const error = ref('')
const sending = ref(false)
const loading = ref(false)

async function handleSendCode() {
  error.value = ''
  sending.value = true
  try {
    await authApi.sendCode(email.value)
    step.value = 2
  } catch (e: any) {
    error.value = e.response?.data?.message || 'Failed to send code'
  } finally {
    sending.value = false
  }
}

async function handleRegister() {
  error.value = ''
  loading.value = true
  try {
    await authApi.register(email.value, password.value, code.value)
    router.push('/login')
  } catch (e: any) {
    error.value = e.response?.data?.message || 'Registration failed'
  } finally {
    loading.value = false
  }
}
</script>

<style scoped>
.auth-page {
  min-height: 100vh;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 16px;
}

.auth-card {
  width: 100%;
  max-width: 400px;
  padding: 32px;
  background-color: var(--color-bg-secondary);
  border-radius: 12px;
  border: 1px solid var(--color-border);
}

h1 { margin-bottom: 24px; font-size: 24px; }
.form-group { margin-bottom: 16px; }
label { display: block; margin-bottom: 4px; font-size: 14px; color: var(--color-text-secondary); }
input { width: 100%; }
button { width: 100%; margin-top: 8px; padding: 10px; }
.error { color: var(--color-danger); font-size: 13px; margin-top: 8px; }
.hint { margin-top: 16px; font-size: 13px; color: var(--color-text-secondary); text-align: center; }
</style>
