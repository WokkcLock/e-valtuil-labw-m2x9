<template>
  <nav class="navbar">
    <div class="navbar-inner">
      <router-link to="/" class="navbar-brand">Elab Reader</router-link>
      <div class="navbar-actions">
        <button
          class="btn-icon"
          @click="settings.setTheme(settings.theme === 'dark' ? 'light' : 'dark')"
          :title="settings.theme === 'dark' ? 'Light mode' : 'Dark mode'"
        >
          {{ settings.theme === 'dark' ? '☀' : '☾' }}
        </button>
        <router-link to="/settings" class="btn-icon" title="Settings">⚙</router-link>
        <span class="user-email">{{ auth.user?.email }}</span>
        <button class="btn-secondary btn-sm" @click="handleLogout">Logout</button>
      </div>
    </div>
  </nav>
</template>

<script setup lang="ts">
import { useAuthStore } from '../stores/auth'
import { useSettingsStore } from '../stores/settings'
import { useRouter } from 'vue-router'

const auth = useAuthStore()
const settings = useSettingsStore()
const router = useRouter()

async function handleLogout() {
  await auth.logout()
  router.push('/login')
}
</script>

<style scoped>
.navbar {
  position: fixed;
  top: 0;
  left: 0;
  right: 0;
  height: var(--header-height);
  background-color: var(--color-bg-secondary);
  border-bottom: 1px solid var(--color-border);
  z-index: 100;
}

.navbar-inner {
  max-width: 1200px;
  margin: 0 auto;
  padding: 0 16px;
  height: 100%;
  display: flex;
  align-items: center;
  justify-content: space-between;
}

.navbar-brand {
  font-size: 18px;
  font-weight: 700;
  color: var(--color-text);
}

.navbar-actions {
  display: flex;
  align-items: center;
  gap: 12px;
}

.btn-icon {
  background: none;
  font-size: 20px;
  padding: 4px 8px;
  color: var(--color-text);
}

.user-email {
  font-size: 13px;
  color: var(--color-text-secondary);
}

.btn-sm {
  padding: 4px 12px;
  font-size: 13px;
}

@media (max-width: 768px) {
  .user-email { display: none; }
}
</style>
