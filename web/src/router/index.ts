import { createRouter, createWebHistory } from 'vue-router'

const router = createRouter({
  history: createWebHistory(),
  routes: [
    { path: '/login', name: 'login', component: () => import('../pages/LoginPage.vue'), meta: { public: true } },
    { path: '/register', name: 'register', component: () => import('../pages/RegisterPage.vue'), meta: { public: true } },
    { path: '/', name: 'library', component: () => import('../pages/LibraryPage.vue') },
    { path: '/settings', name: 'settings', component: () => import('../pages/SettingsPage.vue') },
    { path: '/read/:novelId', name: 'reader', component: () => import('../pages/ReaderPage.vue'), props: true },
  ],
})

router.beforeEach(async (to, _from, next) => {
  const { useAuthStore } = await import('../stores/auth')
  const auth = useAuthStore()
  if (!auth.initialized) await auth.init()
  if (to.meta.public && auth.user) { next({ name: 'library' }); return }
  if (!to.meta.public && !auth.user) { next({ name: 'login', query: { redirect: to.fullPath } }); return }
  if (to.name === 'register' && !auth.registrationEnabled) { next({ name: 'login' }); return }
  next()
})

export default router
