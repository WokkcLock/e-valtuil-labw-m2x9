import { createRouter, createWebHistory } from 'vue-router'

const router = createRouter({
  history: createWebHistory(),
  routes: [
    {
      path: '/login',
      name: 'login',
      component: () => import('../pages/LoginPage.vue'),
      meta: { requiresAuth: false },
    },
    {
      path: '/register',
      name: 'register',
      component: () => import('../pages/RegisterPage.vue'),
      meta: { requiresAuth: false },
    },
    {
      path: '/',
      name: 'library',
      component: () => import('../pages/LibraryPage.vue'),
      meta: { requiresAuth: true },
    },
    {
      path: '/read/:novelId',
      name: 'reader',
      component: () => import('../pages/ReaderPage.vue'),
      meta: { requiresAuth: true },
      props: true,
    },
    {
      path: '/settings',
      name: 'settings',
      component: () => import('../pages/SettingsPage.vue'),
      meta: { requiresAuth: true },
    },
  ],
})

router.beforeEach(async (to, _from, next) => {
  const { useAuthStore } = await import('../stores/auth')
  const auth = useAuthStore()

  if (!auth.initialized) {
    await auth.init()
  }

  if (to.meta.requiresAuth && !auth.user) {
    next({ name: 'login', query: { redirect: to.fullPath } })
  } else if (!to.meta.requiresAuth && auth.user && (to.name === 'login' || to.name === 'register')) {
    next({ name: 'library' })
  } else if (to.name === 'register' && !auth.registrationEnabled) {
    next({ name: 'login' })
  } else {
    next()
  }
})

export default router
