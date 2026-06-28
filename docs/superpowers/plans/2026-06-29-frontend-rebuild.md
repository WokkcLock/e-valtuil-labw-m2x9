# elab-rs 前端整站重构 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.
>
> **Git 策略：** 本仓库 owner 不希望 agent 主动 `git commit/branch`。每个 Task 末尾的 Commit 步骤**仅在前端工程师（或用户明确授权）时执行**；agent 执行时跳过 commit，由用户统一提交。

**Goal:** 整站重写 `web/` 前端，对齐后端 v2 契约（精翻驱动的纯译文阅读器），视觉改为宣纸书卷风。

**Architecture:** Vue 3 + Pinia + Tailwind 4 SPA。按 `api → stores → components → pages` 分层。核心逻辑（client 拦截器、tasks 轮询状态机、reader 进度同步）用 vitest 做 TDD；UI 组件手动验证 + `vue-tsc` 把关。阅读模型为「纯译文」：用户上传 EPUB → 手动触发精翻 → 书架轮询进度 → 译完进阅读器读译文。

**Tech Stack:** Vue 3.5, TypeScript, Vite 8, Pinia 3, Vue Router 4, Tailwind CSS 4, axios, vitest(新增), jsdom, @vue/test-utils

**Spec:** `docs/superpowers/specs/2026-06-29-frontend-rebuild-design.md`

---

## File Structure

```
web/
├── vite.config.ts                 [修改] 加 vitest 配置
├── package.json                   [修改] 加 vitest 测试依赖与脚本
├── tsconfig.app.json              [修改] 确认 vitest 类型
├── src/
│   ├── main.ts                    [重写] 去 settings/theme 初始化
│   ├── App.vue                    [重写] 去 NavBar/data-theme，纯净 router-view
│   ├── router/index.ts            [重写] 去 /settings，守卫适配新 auth store
│   ├── api/
│   │   ├── client.ts              [重写] axios 拦截器 + 全局 toast
│   │   ├── auth.ts                [重写]
│   │   ├── novels.ts              [重写] novels + folders
│   │   ├── reader.ts              [重写] toc / chapterTranslation / progress
│   │   └── tasks.ts               [新建] 精翻任务 CRUD
│   ├── stores/
│   │   ├── auth.ts                [重写]
│   │   ├── library.ts             [重写] 书架 + 文件夹
│   │   ├── tasks.ts               [新建] 精翻任务 + 进度轮询
│   │   ├── reader.ts              [重写] 目录 + 译文 + 进度同步
│   │   └── toast.ts               [新建] 全局错误 toast
│   ├── composables/
│   │   └── useTranslationStatus.ts [新建] 状态徽章文案/颜色映射
│   ├── pages/
│   │   ├── LoginPage.vue          [重写]
│   │   ├── RegisterPage.vue       [重写]
│   │   ├── LibraryPage.vue        [重写] 书架
│   │   └── ReaderPage.vue         [重写] 阅读器
│   ├── components/
│   │   ├── FileUploader.vue       [重写]
│   │   ├── FolderSidebar.vue      [新建]
│   │   ├── BookCard.vue           [重写] 状态徽章 + 触发翻译
│   │   ├── TocSidebar.vue         [重写] 每章状态圆点
│   │   ├── ReaderContent.vue      [新建] 译文渲染 + 未译占位
│   │   ├── ChapterNav.vue         [新建] 上下章
│   │   └── Toast.vue              [新建] 全局 toast UI
│   └── styles/
│       ├── main.css               [重写] Tailwind 入口 + 全局重置
│       └── theme.css              [新建] 宣纸主题变量 + 阅读区排版
├── tests/                         [新建]
│   ├── client.test.ts
│   ├── tasks.test.ts
│   └── reader.test.ts
```

**职责边界：** 每个 store 单一职责——auth(会话)、library(书架数据)、tasks(翻译任务+轮询)、reader(阅读状态+进度)。toast store 独立，避免循环依赖。api 层纯函数无状态。composable 放跨组件复用的纯映射逻辑。

---

## Phase 0 — 基建

### Task 1: 引入 vitest 测试基建

**Files:**
- Modify: `web/package.json`
- Modify: `web/vite.config.ts`
- Modify: `web/tsconfig.app.json`

- [ ] **Step 1: 安装测试依赖**

Run:
```bash
cd web && npm i -D vitest @vue/test-utils jsdom @vitest/coverage-v8
```

- [ ] **Step 2: 在 `vite.config.ts` 加 vitest 配置**

读 `web/vite.config.ts`，在文件顶部 import 后加 `/// <reference types="vitest/config" />`，并在 defineConfig 参数内增加 `test` 字段。最终内容：

```ts
/// <reference types="vitest/config" />
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import tailwindcss from '@tailwindcss/vite'

export default defineConfig({
  plugins: [vue(), tailwindcss()],
  test: {
    environment: 'jsdom',
    globals: true,
    include: ['tests/**/*.test.ts'],
  },
})
```
（保留原文件中已有的 server/proxy 等 plugin 之外的字段；若已有则只合并 `test`。）

- [ ] **Step 3: 在 `package.json` 加脚本**

在 `scripts` 内增加：
```json
"test": "vitest run",
"test:watch": "vitest"
```

- [ ] **Step 4: 验证空测试可跑**

创建 `web/tests/smoke.test.ts`：
```ts
import { describe, it, expect } from 'vitest'
describe('smoke', () => {
  it('runs', () => expect(1 + 1).toBe(2))
})
```
Run: `cd web && npm test`
Expected: 1 test passed.

- [ ] **Step 5: 删除 smoke 测试**（`rm web/tests/smoke.test.ts`），保留 `tests/` 目录。

- [ ] **Step 6: Commit**

```bash
git add web/package.json web/package-lock.json web/vite.config.ts web/tsconfig.app.json
git commit -m "chore(web): 引入 vitest 测试基建"
```

---

### Task 2: 清理旧前端代码 + 宣纸主题

**Files:**
- Delete: `web/src/stores/settings.ts`, `web/src/pages/SettingsPage.vue`, `web/src/components/{NavBar,ProgressBar,SectionRenderer,SelectionTooltip,StaleBanner}.vue`, `web/src/api/{auth,novels,reader,translation}.ts`, `web/src/stores/{auth,library,reader}.ts`, `web/src/pages/{LoginPage,RegisterPage,LibraryPage,ReaderPage}.vue`, `web/src/components/{BookCard,FileUploader,TocSidebar}.vue`
- Create: `web/src/styles/theme.css`
- Modify: `web/src/styles/main.css`, `web/src/main.ts`, `web/src/App.vue`

- [ ] **Step 1: 删除旧文件**

Run:
```bash
cd web/src && rm -f stores/settings.ts pages/SettingsPage.vue \
  components/NavBar.vue components/ProgressBar.vue components/SectionRenderer.vue \
  components/SelectionTooltip.vue components/StaleBanner.vue \
  api/auth.ts api/novels.ts api/reader.ts api/translation.ts \
  stores/auth.ts stores/library.ts stores/reader.ts stores/translation.ts \
  pages/LoginPage.vue pages/RegisterPage.vue pages/LibraryPage.vue pages/ReaderPage.vue \
  components/BookCard.vue components/FileUploader.vue components/TocSidebar.vue
```

- [ ] **Step 2: 创建 `web/src/styles/theme.css`**

```css
/* 宣纸书卷主题 */
:root {
  --paper:        #f4ecd8;
  --paper-deep:   #ebe0c4;
  --paper-card:   #faf3e0;
  --ink:          #3a2e1f;
  --ink-soft:     #6b5436;
  --accent:       #8b6f47;
  --accent-hover: #6f5733;
  --border:       #d9c9a3;
  --ok:           #4a6b3a;
  --warn:         #8a6d3b;
  --muted:        #9a8560;
  --danger:       #a04545;

  --reader-max-width: 720px;
  --reader-font-size: 17px;
  --reader-line-height: 2.0;
}
```

- [ ] **Step 3: 重写 `web/src/styles/main.css`**

```css
@import "tailwindcss";
@import "./theme.css";

* { margin: 0; padding: 0; box-sizing: border-box; }

body {
  background-color: var(--paper);
  color: var(--ink);
  font-family: "Noto Serif SC", "Songti SC", "SimSun", serif;
  -webkit-font-smoothing: antialiased;
}

a { color: var(--accent); text-decoration: none; }
a:hover { color: var(--accent-hover); }

button {
  cursor: pointer; border: none; border-radius: 6px;
  padding: 8px 16px; font-size: 14px; font-weight: 500;
  font-family: inherit; transition: all 0.15s;
}
button:disabled { opacity: 0.5; cursor: not-allowed; }

.btn-primary { background: var(--accent); color: var(--paper); }
.btn-primary:hover:not(:disabled) { background: var(--accent-hover); }
.btn-ghost { background: transparent; color: var(--ink-soft); border: 1px solid var(--border); }
.btn-ghost:hover:not(:disabled) { background: var(--paper-deep); }

input, textarea {
  background: var(--paper-card); color: var(--ink);
  border: 1px solid var(--border); border-radius: 6px;
  padding: 8px 12px; font-size: 14px; font-family: inherit;
}
input:focus, textarea:focus { outline: none; border-color: var(--accent); }

/* 阅读区排版 */
.reader-text {
  max-width: var(--reader-max-width);
  margin: 0 auto;
  font-size: var(--reader-font-size);
  line-height: var(--reader-line-height);
  color: var(--ink);
}
.reader-text p { text-indent: 2em; margin-bottom: 1em; }
```

- [ ] **Step 4: 重写 `web/src/App.vue`**（纯净骨架，无 NavBar/data-theme）

```vue
<template>
  <router-view />
  <Toast />
</template>

<script setup lang="ts">
import Toast from './components/Toast.vue'
</script>
```

- [ ] **Step 5: 重写 `web/src/main.ts`**

```ts
import { createApp } from 'vue'
import { createPinia } from 'pinia'
import App from './App.vue'
import router from './router'
import './styles/main.css'

const app = createApp(App)
app.use(createPinia())
app.use(router)
app.mount('#app')
```

> 此时项目无法编译（缺 router/stores/components），属正常，后续 Task 补齐。

- [ ] **Step 6: Commit**

```bash
git add -A web/src
git commit -m "refactor(web): 清理旧代码，落地宣纸主题骨架"
```

---

### Task 3: `api/client.ts` 拦截器（TDD）

**Files:**
- Create: `web/src/stores/toast.ts`
- Create: `web/src/api/client.ts`
- Create: `web/tests/client.test.ts`
- Create: `web/src/components/Toast.vue`

- [ ] **Step 1: 先建 toast store（client 依赖它）**

创建 `web/src/stores/toast.ts`：
```ts
import { defineStore } from 'pinia'
import { ref } from 'vue'

export const useToastStore = defineStore('toast', () => {
  const message = ref('')
  const _timer = ref<number | null>(null)

  function show(msg: string, duration = 3000) {
    message.value = msg
    if (_timer.value) clearTimeout(_timer.value)
    _timer.value = window.setTimeout(() => { message.value = '' }, duration)
  }
  function clear() { message.value = '' }

  return { message, show, clear }
})
```

- [ ] **Step 2: 写失败测试 `web/tests/client.test.ts`**

```ts
import { describe, it, expect, beforeEach, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import axios from 'axios'
import MockAdapter from 'axios-mock-adapter'

// 被测：拦截器逻辑。client.ts 导出 default axios 实例 + 命名导出 setToastSink。
import apiClient, { setToastSink } from '../src/api/client'

describe('api/client interceptors', () => {
  let mock: MockAdapter
  beforeEach(() => {
    setActivePinia(createPinia())
    mock = new MockAdapter(apiClient)
  })

  it('解包成功响应：返回 data.data', async () => {
    mock.onGet('/x').reply(200, { code: 0, message: 'ok', data: { v: 42 } })
    const res = await apiClient.get('/x')
    expect(res.data).toEqual({ v: 42 })
  })

  it('code !== 0 时 reject 成 ApiError', async () => {
    mock.onGet('/x').reply(200, { code: 40400, message: 'not found', data: null })
    await expect(apiClient.get('/x')).rejects.toMatchObject({ code: 40400, message: 'not found' })
  })

  it('网络错误 reject 且触发 toast', async () => {
    const sink = vi.fn()
    setToastSink(sink)
    mock.onGet('/x').networkError()
    await expect(apiClient.get('/x')).rejects.toMatchObject({ status: 0 })
    expect(sink).toHaveBeenCalledWith('网络异常')
  })
})
```

- [ ] **Step 3: 安装 mock 依赖并运行，确认失败**

Run: `cd web && npm i -D axios-mock-adapter && npm test -- client`
Expected: FAIL（`../src/api/client` 不存在）。

- [ ] **Step 4: 实现 `web/src/api/client.ts`**

```ts
import axios, { type AxiosError } from 'axios'

export interface ApiError {
  code: number
  message: string
  status: number
}

// toast 注入点：由组件层 setToastSink(useToastStore().show) 注入，避免 client→store 循环依赖。
let toastSink: (msg: string) => void = () => {}
export function setToastSink(fn: (msg: string) => void) { toastSink = fn }

const apiClient = axios.create({ baseURL: '/api/v1', withCredentials: true })

apiClient.interceptors.request.use((config) => {
  if (typeof FormData !== 'undefined' && config.data instanceof FormData) {
    const headers = config.headers as any
    if (headers) { delete headers['Content-Type']; delete headers['content-type'] }
  }
  return config
})

apiClient.interceptors.response.use(
  (response) => {
    const body = response.data
    if (body && body.code !== undefined && body.code !== 0) {
      const err: ApiError = { code: body.code, message: body.message || 'Unknown error', status: response.status }
      toastSink(body.message || '请求失败')
      return Promise.reject(err)
    }
    response.data = body?.data ?? body
    return response
  },
  (error: AxiosError) => {
    const err: ApiError = error.response
      ? {
          code: ((error.response.data as any)?.code) ?? error.response.status * 100,
          message: ((error.response.data as any)?.message) || error.message || 'Request failed',
          status: error.response.status,
        }
      : { code: 0, message: '网络异常', status: 0 }

    const url = String(error.config?.url || '')
    const isSessionProbe = url.includes('/auth/session')
    const onAuthPage = window.location.pathname === '/login' || window.location.pathname === '/register'
    if (err.status === 401 && !isSessionProbe && !onAuthPage) {
      window.location.replace('/login')
    } else if (err.status === 0) {
      toastSink('网络异常')
    } else if (err.status !== 401) {
      toastSink(err.message)
    }
    return Promise.reject(err)
  },
)

export default apiClient
```

- [ ] **Step 5: 运行测试，确认通过**

Run: `cd web && npm test -- client`
Expected: 3 tests passed.

- [ ] **Step 6: 创建 `web/src/components/Toast.vue` 并注入 sink**

```vue
<template>
  <Transition name="toast">
    <div v-if="toast.message" class="toast" @click="toast.clear">{{ toast.message }}</div>
  </Transition>
</template>

<script setup lang="ts">
import { onMounted } from 'vue'
import { useToastStore } from '../stores/toast'
import { setToastSink } from '../api/client'
const toast = useToastStore()
onMounted(() => setToastSink(toast.show))
</script>

<style scoped>
.toast {
  position: fixed; left: 50%; bottom: 32px; transform: translateX(-50%);
  background: var(--ink); color: var(--paper); padding: 10px 18px;
  border-radius: 8px; font-size: 14px; z-index: 9999; cursor: pointer;
  box-shadow: 0 4px 16px rgba(0,0,0,.25);
}
.toast-enter-active, .toast-leave-active { transition: opacity .2s, transform .2s; }
.toast-enter-from, .toast-leave-to { opacity: 0; transform: translate(-50%, 10px); }
</style>
```

- [ ] **Step 7: Commit**

```bash
git add web/src/api/client.ts web/src/stores/toast.ts web/src/components/Toast.vue web/tests/client.test.ts web/package.json
git commit -m "feat(web): api client 拦截器 + 全局 toast"
```

---

### Task 4: 路由 + 类型定义

**Files:**
- Create: `web/src/types.ts`
- Create: `web/src/router/index.ts`

- [ ] **Step 1: 创建集中类型 `web/src/types.ts`**

```ts
// ===== auth =====
export interface UserInfo { id: string; email: string }

// ===== novels =====
export interface NovelItem {
  id: string; title: string; author: string | null; format: string
  cover_path: string | null; filesize_bytes: number
  folder_id: string | null; created_at: number
}
export interface NovelDetail extends NovelItem {
  source_filename: string; updated_at: number
}
export interface FolderItem { id: string; name: string; created_at: number }

// ===== reader =====
export interface TocItem {
  id: string; chapter_idx: number; title: string | null
  source_text_scalar_count: number; translation_status: string
}
export interface ChapterTranslation {
  id: string; chapter_idx: number; title: string | null
  translation_text: string; total_chapters: number
}
export interface Progress {
  novel_id: string; section_idx: number; scroll_y: number; updated_at: number | null
}

// ===== tasks =====
export type TaskStatus = 'queued' | 'running' | 'bootstrap' | 'translating' | 'done' | 'failed' | 'cancelled'
export interface TaskDetail {
  job_id: string; status: TaskStatus; novel_id: string
  progress: { sections: { total: number; translated: number } }
}
export interface TaskListItem {
  job_id: string; novel_id: string; status: TaskStatus; created_at: number
}
export interface TaskList { page: number; per_page: number; total: number; items: TaskListItem[] }
```

- [ ] **Step 2: 重写 `web/src/router/index.ts`**

```ts
import { createRouter, createWebHistory } from 'vue-router'

const router = createRouter({
  history: createWebHistory(),
  routes: [
    { path: '/login', name: 'login', component: () => import('../pages/LoginPage.vue'), meta: { public: true } },
    { path: '/register', name: 'register', component: () => import('../pages/RegisterPage.vue'), meta: { public: true } },
    { path: '/', name: 'library', component: () => import('../pages/LibraryPage.vue') },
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
```

- [ ] **Step 3: Commit**

```bash
git add web/src/types.ts web/src/router/index.ts
git commit -m "feat(web): 集中类型定义 + 路由重写"
```

---

## Phase 1 — Auth

### Task 5: `api/auth.ts`

**Files:**
- Create: `web/src/api/auth.ts`

- [ ] **Step 1: 实现 `web/src/api/auth.ts`**

```ts
import apiClient from './client'
import type { UserInfo } from '../types'

export const authApi = {
  sendCode(email: string) {
    return apiClient.post('/auth/register/send-code', { email })
  },
  register(body: { email: string; password: string; verification_code: string }) {
    return apiClient.post('/auth/register', body)
  },
  login(body: { email: string; password: string }) {
    return apiClient.post<{ user: UserInfo }>('/auth/login', body)
  },
  logout() {
    return apiClient.post('/auth/logout')
  },
  session() {
    return apiClient.get<{ user: UserInfo | null }>('/auth/session')
  },
  publicConfig() {
    return apiClient.get<{ registration_enabled: boolean }>('/auth/public-config')
  },
}
```

- [ ] **Step 2: Commit**

```bash
git add web/src/api/auth.ts
git commit -m "feat(web): auth api 层"
```

---

### Task 6: `stores/auth.ts`（TDD）

**Files:**
- Create: `web/src/stores/auth.ts`
- Create: `web/tests/auth.test.ts`

- [ ] **Step 1: 写失败测试 `web/tests/auth.test.ts`**

```ts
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
```

- [ ] **Step 2: 运行确认失败**

Run: `cd web && npm test -- auth`
Expected: FAIL（store 不存在）。

- [ ] **Step 3: 实现 `web/src/stores/auth.ts`**

```ts
import { defineStore } from 'pinia'
import { ref } from 'vue'
import { authApi } from '../api/auth'
import type { UserInfo } from '../types'

export const useAuthStore = defineStore('auth', () => {
  const user = ref<UserInfo | null>(null)
  const initialized = ref(false)
  const registrationEnabled = ref(false)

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

  return { user, initialized, registrationEnabled, init, setUser, logout }
})
```

- [ ] **Step 4: 运行确认通过**

Run: `cd web && npm test -- auth`
Expected: 2 tests passed.

- [ ] **Step 5: Commit**

```bash
git add web/src/stores/auth.ts web/tests/auth.test.ts
git commit -m "feat(web): auth store + 测试"
```

---

### Task 7: LoginPage + RegisterPage

**Files:**
- Create: `web/src/pages/LoginPage.vue`
- Create: `web/src/pages/RegisterPage.vue`

- [ ] **Step 1: 创建 `web/src/pages/LoginPage.vue`**

```vue
<template>
  <div class="auth-wrap">
    <form class="auth-card" @submit.prevent="onSubmit">
      <h1>登录</h1>
      <input v-model="email" type="email" placeholder="邮箱" required />
      <input v-model="password" type="password" placeholder="密码" required />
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

const email = ref(''), password = ref(''), loading = ref(false)
const router = useRouter(), route = useRoute(), auth = useAuthStore()

async function onSubmit() {
  loading.value = true
  try {
    const res = await authApi.login({ email: email.value, password: password.value })
    auth.setUser(res.data.user)
    router.push((route.query.redirect as string) || '/')
  } finally { loading.value = false }
}
</script>

<style scoped>
.auth-wrap { min-height: 100vh; display: flex; align-items: center; justify-content: center; }
.auth-card { width: 320px; background: var(--paper-card); border: 1px solid var(--border);
  border-radius: 12px; padding: 32px; display: flex; flex-direction: column; gap: 14px; }
.auth-card h1 { font-size: 22px; color: var(--ink); text-align: center; }
.hint { font-size: 13px; color: var(--ink-soft); text-align: center; }
</style>
```

- [ ] **Step 2: 创建 `web/src/pages/RegisterPage.vue`**

```vue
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
.auth-card h1 { font-size: 22px; color: var(--ink); text-align: center; }
.code-row { display: flex; gap: 8px; }
.code-row input { flex: 1; }
.hint { font-size: 13px; color: var(--ink-soft); text-align: center; }
</style>
```

- [ ] **Step 3: Commit**

```bash
git add web/src/pages/LoginPage.vue web/src/pages/RegisterPage.vue
git commit -m "feat(web): 登录/注册页"
```

---

## Phase 2 — Library（书架 + 文件夹）

### Task 8: `api/novels.ts`

**Files:**
- Create: `web/src/api/novels.ts`

- [ ] **Step 1: 实现 `web/src/api/novels.ts`**

```ts
import apiClient from './client'
import type { NovelDetail, NovelItem, FolderItem } from '../types'

export const novelsApi = {
  list(folderId: string | null, page = 1, perPage = 20) {
    const params: Record<string, number | string> = { page, per_page: perPage }
    if (folderId) params.folder_id = folderId
    return apiClient.get<{ novels: NovelItem[]; total: number }>('/novels', { params })
  },
  get(id: string) { return apiClient.get<NovelDetail>(`/novels/${id}`) },
  upload(file: File) {
    const fd = new FormData(); fd.append('file', file)
    return apiClient.post<{ novel_id: string }>('/novels/upload', fd)
  },
  remove(id: string) { return apiClient.delete(`/novels/${id}`) },
  download(id: string) { return apiClient.get(`/novels/${id}/download`, { responseType: 'blob' }) },
  coverUrl(id: string) { return `/api/v1/novels/${id}/cover` },
  moveToFolder(id: string, folderId: string | null) {
    return apiClient.patch(`/novels/${id}/folder`, { folder_id: folderId })
  },
  listFolders() { return apiClient.get<FolderItem[]>('/folders') },
  createFolder(name: string) { return apiClient.post<FolderItem>('/folders', { name }) },
  deleteFolder(id: string) { return apiClient.delete(`/folders/${id}`) },
}
```

- [ ] **Step 2: Commit**

```bash
git add web/src/api/novels.ts
git commit -m "feat(web): novels/folders api 层"
```

---

### Task 9: `stores/library.ts`

**Files:**
- Create: `web/src/stores/library.ts`

- [ ] **Step 1: 实现 `web/src/stores/library.ts`**

```ts
import { defineStore } from 'pinia'
import { ref } from 'vue'
import { novelsApi } from '../api/novels'
import type { NovelItem, FolderItem } from '../types'

export const useLibraryStore = defineStore('library', () => {
  const novels = ref<NovelItem[]>([])
  const total = ref(0)
  const folders = ref<FolderItem[]>([])
  const currentFolder = ref<string | null>(null) // null = 全部
  const loading = ref(false)

  async function loadFolders() { folders.value = (await novelsApi.listFolders()).data }

  async function loadNovels() {
    loading.value = true
    try {
      const res = await novelsApi.list(currentFolder.value)
      novels.value = res.data.novels
      total.value = res.data.total
    } finally { loading.value = false }
  }

  function selectFolder(id: string | null) { currentFolder.value = id }

  async function createFolder(name: string) {
    await novelsApi.createFolder(name)
    await loadFolders()
  }

  async function deleteFolder(id: string) {
    await novelsApi.deleteFolder(id)
    if (currentFolder.value === id) currentFolder.value = null
    await loadFolders()
  }

  async function upload(file: File) {
    await novelsApi.upload(file)
    await loadNovels()
  }

  async function removeNovel(id: string) {
    await novelsApi.remove(id)
    await loadNovels()
  }

  async function init() { await Promise.all([loadFolders(), loadNovels()]) }

  return { novels, total, folders, currentFolder, loading,
    init, loadNovels, loadFolders, selectFolder, createFolder, deleteFolder, upload, removeNovel }
})
```

- [ ] **Step 2: Commit**

```bash
git add web/src/stores/library.ts
git commit -m "feat(web): library store"
```

---

### Task 10: FileUploader + FolderSidebar

**Files:**
- Create: `web/src/components/FileUploader.vue`
- Create: `web/src/components/FolderSidebar.vue`

- [ ] **Step 1: 创建 `web/src/components/FileUploader.vue`**

```vue
<template>
  <label class="uploader btn-primary">
    {{ uploading ? '上传中…' : '＋ 上传 EPUB' }}
    <input type="file" accept=".epub" hidden @change="onChange" :disabled="uploading" />
  </label>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { useLibraryStore } from '../stores/library'

const library = useLibraryStore()
const uploading = ref(false)

async function onChange(e: Event) {
  const file = (e.target as HTMLInputElement).files?.[0]
  if (!file) return
  uploading.value = true
  try { await library.upload(file) } finally {
    uploading.value = false
    ;(e.target as HTMLInputElement).value = ''
  }
}
</script>

<style scoped>
.uploader { display: inline-block; cursor: pointer; }
</style>
```

- [ ] **Step 2: 创建 `web/src/components/FolderSidebar.vue`**

```vue
<template>
  <aside class="folder-side">
    <div class="title">书架</div>
    <div class="item" :class="{ sel: library.currentFolder === null }" @click="library.selectFolder(null); emit('select')">
      全部 <span class="count">{{ library.total }}</span>
    </div>
    <div v-for="f in library.folders" :key="f.id"
         class="item" :class="{ sel: library.currentFolder === f.id }"
         @click="library.selectFolder(f.id); emit('select')">
      {{ f.name }}
    </div>
    <div class="new-folder">
      <input v-if="creating" v-model="name" placeholder="文件夹名" @keyup.enter="confirm" />
      <button v-else class="btn-ghost add" @click="creating = true">＋ 新建</button>
    </div>
  </aside>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { useLibraryStore } from '../stores/library'
const library = useLibraryStore()
const emit = defineEmits<{ select: [] }>()
const creating = ref(false), name = ref('')
async function confirm() {
  if (!name.value.trim()) return
  await library.createFolder(name.value.trim())
  name.value = ''; creating.value = false
}
</script>

<style scoped>
.folder-side { width: 200px; background: var(--paper-deep); padding: 16px 12px; border-right: 1px solid var(--border); }
.title { font-size: 13px; font-weight: 600; color: var(--ink); margin-bottom: 10px; }
.item { padding: 8px 10px; border-radius: 6px; font-size: 14px; color: var(--ink-soft); cursor: pointer; margin-bottom: 4px; display: flex; justify-content: space-between; }
.item:hover { background: var(--paper-card); }
.item.sel { background: var(--accent); color: var(--paper); }
.count { opacity: .7; font-size: 12px; }
.new-folder { margin-top: 12px; }
.new-folder input { width: 100%; font-size: 13px; }
.add { width: 100%; font-size: 13px; }
</style>
```

- [ ] **Step 3: Commit**

```bash
git add web/src/components/FileUploader.vue web/src/components/FolderSidebar.vue
git commit -m "feat(web): 上传组件 + 文件夹侧栏"
```

---

### Task 11: 翻译状态映射 + BookCard

**Files:**
- Create: `web/src/composables/useTranslationStatus.ts`
- Create: `web/src/components/BookCard.vue`

- [ ] **Step 1: 创建 `web/src/composables/useTranslationStatus.ts`**

```ts
import type { TaskStatus } from '../types'

export type BookState = 'none' | 'translating' | 'done' | 'failed'

export interface BadgeStyle { text: string; cls: string }

// 由 tasks store 的状态 + 进度推导书卡展示态
export function deriveBookState(taskStatus: TaskStatus | undefined, progress?: { translated: number; total: number }): BookState {
  if (taskStatus === 'done') return 'done'
  if (taskStatus === 'failed') return 'failed'
  if (taskStatus && ['queued', 'running', 'bootstrap', 'translating'].includes(taskStatus)) return 'translating'
  return 'none'
}

export function badgeFor(state: BookState, progress?: { translated: number; total: number }): BadgeStyle {
  switch (state) {
    case 'done': return { text: '已译完', cls: 'b-done' }
    case 'failed': return { text: '翻译失败', cls: 'b-fail' }
    case 'translating': {
      const pct = progress && progress.total > 0 ? Math.round((progress.translated / progress.total) * 100) : 0
      return { text: `翻译中 ${pct}%`, cls: 'b-run' }
    }
    default: return { text: '未翻译', cls: 'b-none' }
  }
}
```

- [ ] **Step 2: 创建 `web/src/components/BookCard.vue`**

```vue
<template>
  <div class="book-card">
    <div class="cover" @click="onOpen">
      <img v-if="novel.cover_path" :src="coverSrc" alt="cover" />
      <span v-else class="cover-fallback">{{ novel.title.slice(0, 4) }}</span>
    </div>
    <div class="title" :title="novel.title">{{ novel.title }}</div>
    <div class="author">{{ novel.author || '未知作者' }}</div>
    <span class="badge" :class="badge.cls">{{ badge.text }}</span>
    <div v-if="state === 'translating'" class="prog">
      <div :style="{ width: pct + '%' }"></div>
    </div>
    <div class="actions">
      <button v-if="state === 'none' || state === 'failed'" class="btn-primary sm" @click="emit('translate', novel.id)">
        {{ state === 'failed' ? '重试翻译' : '开始翻译' }}
      </button>
      <button v-if="state === 'done'" class="btn-primary sm" @click="onOpen">打开阅读</button>
      <button class="btn-ghost sm" @click="emit('remove', novel.id)">删除</button>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import { novelsApi } from '../api/novels'
import { deriveBookState, badgeFor } from '../composables/useTranslationStatus'
import type { NovelItem, TaskStatus } from '../types'

const props = defineProps<{
  novel: NovelItem
  taskStatus?: TaskStatus
  progress?: { translated: number; total: number }
}>()
const emit = defineEmits<{ translate: [id: string]; remove: [id: string]; open: [id: string] }>()

const coverSrc = computed(() => novelsApi.coverUrl(props.novel.id))
const state = computed(() => deriveBookState(props.taskStatus, props.progress))
const badge = computed(() => badgeFor(state.value, props.progress))
const pct = computed(() => props.progress && props.progress.total > 0
  ? Math.round((props.progress.translated / props.progress.total) * 100) : 0)

function onOpen() {
  if (state.value === 'done') emit('open', props.novel.id)
}
</script>

<style scoped>
.book-card { background: var(--paper-card); border: 1px solid var(--border); border-radius: 10px;
  padding: 14px; display: flex; flex-direction: column; gap: 6px; }
.cover { height: 160px; background: var(--paper-deep); border-radius: 6px; cursor: pointer;
  display: flex; align-items: center; justify-content: center; overflow: hidden; }
.cover img { width: 100%; height: 100%; object-fit: cover; }
.cover-fallback { font-size: 18px; color: var(--ink-soft); }
.title { font-size: 14px; font-weight: 600; color: var(--ink); line-height: 1.3;
  display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
.author { font-size: 12px; color: var(--ink-soft); }
.badge { align-self: flex-start; font-size: 11px; padding: 2px 8px; border-radius: 4px; }
.b-done { background: #d9e7d0; color: var(--ok); }
.b-run { background: #f0e0c0; color: var(--warn); }
.b-none { background: var(--paper-deep); color: var(--muted); }
.b-fail { background: #f0d4d4; color: var(--danger); }
.prog { height: 3px; background: var(--paper-deep); border-radius: 2px; overflow: hidden; }
.prog > div { height: 100%; background: var(--accent); transition: width .3s; }
.actions { display: flex; gap: 6px; margin-top: 4px; }
.sm { font-size: 12px; padding: 5px 10px; flex: 1; }
</style>
```

- [ ] **Step 3: Commit**

```bash
git add web/src/composables/useTranslationStatus.ts web/src/components/BookCard.vue
git commit -m "feat(web): 翻译状态映射 + 书卡"
```

---

### Task 12: LibraryPage 组装

**Files:**
- Create: `web/src/pages/LibraryPage.vue`

> 依赖 tasks store（Task 14）。此处先用占位 props 传 `undefined`，Task 14 完成后接通。

- [ ] **Step 1: 创建 `web/src/pages/LibraryPage.vue`**

```vue
<template>
  <div class="lib-layout">
    <FolderSidebar @select="onFolderSelect" />
    <main class="lib-main">
      <header class="lib-top">
        <h1>{{ currentName }}</h1>
        <div class="top-actions">
          <button class="btn-ghost" @click="onLogout">登出</button>
          <FileUploader />
        </div>
      </header>
      <div v-if="library.loading" class="empty">加载中…</div>
      <div v-else-if="library.novels.length === 0" class="empty">还没有书，上传一本开始吧</div>
      <div v-else class="grid">
        <BookCard
          v-for="n in library.novels" :key="n.id"
          :novel="n"
          :task-status="tasks.statusOf(n.id)"
          :progress="tasks.progressOf(n.id)"
          @translate="tasks.startTranslation"
          @remove="onRemove"
          @open="onOpen"
        />
      </div>
    </main>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted } from 'vue'
import { useRouter } from 'vue-router'
import { useLibraryStore } from '../stores/library'
import { useTasksStore } from '../stores/tasks'
import { useAuthStore } from '../stores/auth'
import FolderSidebar from '../components/FolderSidebar.vue'
import FileUploader from '../components/FileUploader.vue'
import BookCard from '../components/BookCard.vue'

const library = useLibraryStore()
const tasks = useTasksStore()
const auth = useAuthStore()
const router = useRouter()

const currentName = computed(() =>
  library.currentFolder ? library.folders.find(f => f.id === library.currentFolder)?.name || '文件夹' : '全部',
)

async function onFolderSelect() { await library.loadNovels() }
async function onRemove(id: string) { await library.removeNovel(id) }
function onOpen(id: string) { router.push({ name: 'reader', params: { novelId: id } }) }
async function onLogout() { await auth.logout(); router.push('/login') }

onMounted(async () => {
  await library.init()
  await tasks.bootstrap() // 拉取已存在任务并启动轮询
})
onUnmounted(() => tasks.stopAllPolling())
</script>

<style scoped>
.lib-layout { display: flex; min-height: 100vh; }
.lib-main { flex: 1; padding: 24px 32px; }
.lib-top { display: flex; justify-content: space-between; align-items: center; margin-bottom: 20px; }
.lib-top h1 { font-size: 22px; color: var(--ink); }
.top-actions { display: flex; gap: 10px; align-items: center; }
.empty { text-align: center; color: var(--ink-soft); padding: 60px 0; font-size: 14px; }
.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(180px, 1fr)); gap: 18px; }
</style>
```

- [ ] **Step 2: Commit**

```bash
git add web/src/pages/LibraryPage.vue
git commit -m "feat(web): 书架页组装"
```

---

## Phase 3 — Tasks（精翻）

### Task 13: `api/tasks.ts`

**Files:**
- Create: `web/src/api/tasks.ts`

- [ ] **Step 1: 实现 `web/src/api/tasks.ts`**

```ts
import apiClient from './client'
import type { TaskDetail, TaskList } from '../types'

export const tasksApi = {
  create(novelId: string) {
    return apiClient.post<{ job_id: string; status: string }>('/tasks', { novel_id: novelId })
  },
  detail(id: string) { return apiClient.get<TaskDetail>(`/tasks/${id}`) },
  list(page = 1, perPage = 50) {
    return apiClient.get<TaskList>('/tasks', { params: { page, per_page: perPage } })
  },
  cancel(id: string) { return apiClient.post(`/tasks/${id}/cancel`) },
  remove(id: string) { return apiClient.delete(`/tasks/${id}`) },
}
```

- [ ] **Step 2: Commit**

```bash
git add web/src/api/tasks.ts
git commit -m "feat(web): tasks api 层"
```

---

### Task 14: `stores/tasks.ts` 轮询状态机（TDD）

**Files:**
- Create: `web/src/stores/tasks.ts`
- Create: `web/tests/tasks.test.ts`

- [ ] **Step 1: 写失败测试 `web/tests/tasks.test.ts`**

```ts
import { describe, it, expect, beforeEach, vi, afterEach } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'
import type { TaskDetail } from '../src/types'

vi.useFakeTimers()

const done = (jid: string, nid: string, t: number): TaskDetail => ({
  job_id: jid, status: 'done', novel_id: nid, progress: { sections: { total: t, translated: t } },
})

describe('tasks store 轮询状态机', () => {
  let mock: MockAdapter
  beforeEach(() => {
    setActivePinia(createPinia())
    mock = new MockAdapter(apiClient)
  })
  afterEach(() => { vi.clearAllTimers() })

  it('startTranslation 后开始轮询，done 时停止', async () => {
    const { useTasksStore } = await import('../src/stores/tasks')
    const tasks = useTasksStore()
    mock.onPost('/tasks').reply(200, { code: 0, message: 'ok', data: { job_id: 'j1', status: 'queued' } })
    let calls = 0
    mock.onGet('/tasks/j1').reply(() => {
      calls++
      return [200, { code: 0, message: 'ok', data: calls >= 2 ? done('j1', 'n1', 10) : { job_id: 'j1', status: 'translating', novel_id: 'n1', progress: { sections: { total: 10, translated: 5 } } } }]
    })

    await tasks.startTranslation('n1')
    expect(tasks.statusOf('n1')).toBe('translating')

    await vi.advanceTimersByTimeAsync(3001) // 第1次轮询 → translating
    expect(tasks.statusOf('n1')).toBe('translating')
    const pollingCountAfterFirst = mock.history.get.length

    await vi.advanceTimersByTimeAsync(3001) // 第2次轮询 → done
    expect(tasks.statusOf('n1')).toBe('done')

    const before = mock.history.get.length
    await vi.advanceTimersByTimeAsync(6002)
    expect(mock.history.get.length).toBe(before) // done 后不再轮询
  })

  it('stopAllPolling 清除所有计时器', async () => {
    const { useTasksStore } = await import('../src/stores/tasks')
    const tasks = useTasksStore()
    mock.onPost('/tasks').reply(200, { code: 0, message: 'ok', data: { job_id: 'j2', status: 'queued' } })
    mock.onGet('/tasks/j2').reply(200, { code: 0, message: 'ok', data: { job_id: 'j2', status: 'running', novel_id: 'n2', progress: { sections: { total: 5, translated: 1 } } } })
    await tasks.startTranslation('n2')
    tasks.stopAllPolling()
    const before = mock.history.get.length
    await vi.advanceTimersByTimeAsync(10000)
    expect(mock.history.get.length).toBe(before)
  })
})
```

- [ ] **Step 2: 运行确认失败**

Run: `cd web && npm test -- tasks`
Expected: FAIL（store 不存在）。

- [ ] **Step 3: 实现 `web/src/stores/tasks.ts`**

```ts
import { defineStore } from 'pinia'
import { ref } from 'vue'
import { tasksApi } from '../api/tasks'
import type { TaskStatus } from '../types'

interface JobState {
  job_id: string
  novel_id: string
  status: TaskStatus
  progress: { translated: number; total: number }
}

const POLL_MS = 3000
const TERMINAL: TaskStatus[] = ['done', 'failed', 'cancelled']
const ACTIVE: TaskStatus[] = ['queued', 'running', 'bootstrap', 'translating']

export const useTasksStore = defineStore('tasks', () => {
  // novel_id -> JobState
  const byNovel = ref<Map<string, JobState>>(new Map())
  const timers = ref<Map<string, ReturnType<typeof setTimeout>>>(new Map())

  function statusOf(novelId: string): TaskStatus | undefined {
    return byNovel.value.get(novelId)?.status
  }
  function progressOf(novelId: string) {
    return byNovel.value.get(novelId)?.progress
  }

  async function startTranslation(novelId: string) {
    const res = await tasksApi.create(novelId)
    const job_id = res.data.job_id
    byNovel.value.set(novelId, { job_id, novel_id: novelId, status: 'queued', progress: { translated: 0, total: 0 } })
    schedulePoll(novelId, job_id)
  }

  async function pollOnce(novelId: string, jobId: string) {
    try {
      const res = await tasksApi.detail(jobId)
      const d = res.data
      const cur = byNovel.value.get(novelId)
      if (!cur) return
      cur.status = d.status
      cur.progress = { translated: d.progress.sections.translated, total: d.progress.sections.total }
      if (TERMINAL.includes(d.status)) {
        clearTimer(novelId)
        return
      }
    } catch { /* 单次失败忽略，继续轮询 */ }
    schedulePoll(novelId, jobId)
  }

  function schedulePoll(novelId: string, jobId: string) {
    clearTimer(novelId)
    const t = setTimeout(() => pollOnce(novelId, jobId), POLL_MS)
    timers.value.set(novelId, t)
  }
  function clearTimer(novelId: string) {
    const t = timers.value.get(novelId)
    if (t) { clearTimeout(t); timers.value.delete(novelId) }
  }
  function stopAllPolling() {
    timers.value.forEach(t => clearTimeout(t))
    timers.value.clear()
  }

  // 书架页 mount 时：拉取已有任务列表，对活跃任务恢复轮询
  async function bootstrap() {
    try {
      const res = await tasksApi.list(1, 100)
      for (const item of res.data.items) {
        if (ACTIVE.includes(item.status)) {
          byNovel.value.set(item.novel_id, { job_id: item.job_id, novel_id: item.novel_id, status: item.status, progress: { translated: 0, total: 0 } })
          schedulePoll(item.novel_id, item.job_id)
        }
      }
    } catch {}
  }

  return { statusOf, progressOf, startTranslation, pollOnce, stopAllPolling, bootstrap }
})
```

- [ ] **Step 4: 运行确认通过**

Run: `cd web && npm test -- tasks`
Expected: 2 tests passed.

- [ ] **Step 5: Commit**

```bash
git add web/src/stores/tasks.ts web/tests/tasks.test.ts
git commit -m "feat(web): tasks store 轮询状态机 + 测试"
```

---

## Phase 4 — Reader（阅读器）

### Task 15: `api/reader.ts`

**Files:**
- Create: `web/src/api/reader.ts`

- [ ] **Step 1: 实现 `web/src/api/reader.ts`**

```ts
import apiClient from './client'
import type { TocItem, ChapterTranslation, Progress } from '../types'

export const readerApi = {
  getToc(novelId: string) {
    return apiClient.get<{ items: TocItem[]; total: number }>(`/novels/${novelId}/toc`)
  },
  getChapterTranslation(chapterId: string) {
    return apiClient.get<ChapterTranslation>(`/translation/chapter/${chapterId}`)
  },
  getProgress(novelId: string) {
    return apiClient.get<Progress>(`/novels/${novelId}/progress`)
  },
  updateProgress(novelId: string, chapterIdx: number, scrollY: number) {
    return apiClient.put(`/novels/${novelId}/progress`, { section_idx: chapterIdx, scroll_y: scrollY })
  },
}
```

- [ ] **Step 2: Commit**

```bash
git add web/src/api/reader.ts
git commit -m "feat(web): reader api 层"
```

---

### Task 16: `stores/reader.ts` 进度同步（TDD）

**Files:**
- Create: `web/src/stores/reader.ts`
- Create: `web/tests/reader.test.ts`

- [ ] **Step 1: 写失败测试 `web/tests/reader.test.ts`**

```ts
import { describe, it, expect, beforeEach, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'

describe('reader store 进度同步', () => {
  beforeEach(() => { setActivePinia(createPinia()); new MockAdapter(apiClient).reset() })

  it('saveProgress 同 chapter+scroll 跳过上报', async () => {
    vi.resetModules()
    const mock = new MockAdapter(apiClient)
    mock.onGet('/novels/n1/toc').reply(200, { code: 0, message: 'ok', data: { items: [{ id: 'c0', chapter_idx: 0, title: 't', source_text_scalar_count: 10, translation_status: 'translated' }], total: 1 } })
    mock.onGet('/novels/n1/progress').reply(200, { code: 0, message: 'ok', data: { novel_id: 'n1', section_idx: 0, scroll_y: 100, updated_at: 1 } })
    const { useReaderStore } = await import('../src/stores/reader')
    const r = useReaderStore()
    await r.loadToc('n1', '书名')
    await r.loadProgress()
    await r.saveProgress({ scrollY: 100 }) // 与已保存一致
    const puts = mock.history.put
    expect(puts.length).toBe(0)
  })

  it('saveProgress scroll 变化触发上报', async () => {
    vi.resetModules()
    const mock = new MockAdapter(apiClient)
    mock.onGet('/novels/n1/toc').reply(200, { code: 0, message: 'ok', data: { items: [{ id: 'c0', chapter_idx: 0, title: 't', source_text_scalar_count: 10, translation_status: 'translated' }], total: 1 } })
    mock.onGet('/novels/n1/progress').reply(200, { code: 0, message: 'ok', data: { novel_id: 'n1', section_idx: 0, scroll_y: 100, updated_at: 1 } })
    mock.onPut('/novels/n1/progress').reply(200, { code: 0, message: 'ok', data: null })
    const { useReaderStore } = await import('../src/stores/reader')
    const r = useReaderStore()
    await r.loadToc('n1', '书名')
    await r.loadProgress()
    await r.saveProgress({ scrollY: 250 })
    const puts = mock.history.put
    expect(puts.length).toBe(1)
  })
})
```

- [ ] **Step 2: 运行确认失败**

Run: `cd web && npm test -- reader`
Expected: FAIL（store 不存在）。

- [ ] **Step 3: 实现 `web/src/stores/reader.ts`**

```ts
import { defineStore } from 'pinia'
import { ref, nextTick } from 'vue'
import { readerApi } from '../api/reader'
import type { TocItem, ChapterTranslation } from '../types'

export const useReaderStore = defineStore('reader', () => {
  const novelId = ref('')
  const title = ref('')
  const toc = ref<TocItem[]>([])
  const currentChapter = ref<ChapterTranslation | null>(null)
  const currentIdx = ref(0)
  const loading = ref(false)
  const lastSavedIdx = ref<number | null>(null)
  const lastSavedScroll = ref<number | null>(null)

  async function loadToc(id: string, t: string) {
    novelId.value = id; title.value = t
    const res = await readerApi.getToc(id)
    toc.value = res.data.items
  }

  async function loadChapter(idx: number) {
    const item = toc.value[idx]
    if (!item) return
    loading.value = true
    try {
      const res = await readerApi.getChapterTranslation(item.id)
      currentChapter.value = res.data
      currentIdx.value = idx
    } finally { loading.value = false }
  }

  async function loadProgress() {
    try {
      const res = await readerApi.getProgress(novelId.value)
      lastSavedIdx.value = res.data.section_idx
      lastSavedScroll.value = res.data.updated_at != null ? res.data.scroll_y : null
      return res.data
    } catch { return null }
  }

  async function saveProgress(opts: { scrollY?: number; force?: boolean } = {}) {
    const scrollY = opts.scrollY ?? window.scrollY
    const idx = currentIdx.value
    if (!opts.force && lastSavedIdx.value === idx && lastSavedScroll.value === scrollY) return
    await readerApi.updateProgress(novelId.value, idx, scrollY)
    lastSavedIdx.value = idx
    lastSavedScroll.value = scrollY
  }

  async function resume(id: string, t: string) {
    await loadToc(id, t)
    const p = await loadProgress()
    await loadChapter(p?.section_idx ?? 0)
    if (p && p.scroll_y > 0 && p.updated_at != null) {
      await nextTick()
      window.scrollTo(0, p.scroll_y)
    }
  }

  async function next() { if (currentIdx.value < toc.value.length - 1) await loadChapter(currentIdx.value + 1) }
  async function prev() { if (currentIdx.value > 0) await loadChapter(currentIdx.value - 1) }

  return { novelId, title, toc, currentChapter, currentIdx, loading,
    loadToc, loadChapter, loadProgress, saveProgress, resume, next, prev }
})
```

- [ ] **Step 4: 运行确认通过**

Run: `cd web && npm test -- reader`
Expected: 2 tests passed.

- [ ] **Step 5: Commit**

```bash
git add web/src/stores/reader.ts web/tests/reader.test.ts
git commit -m "feat(web): reader store 进度同步 + 测试"
```

---

### Task 17: TocSidebar + ReaderContent + ChapterNav

**Files:**
- Create: `web/src/components/TocSidebar.vue`
- Create: `web/src/components/ReaderContent.vue`
- Create: `web/src/components/ChapterNav.vue`

- [ ] **Step 1: 创建 `web/src/components/TocSidebar.vue`**

```vue
<template>
  <aside class="toc-side">
    <div class="toc-title">{{ reader.title }}</div>
    <div
      v-for="item in reader.toc" :key="item.id"
      class="ch" :class="{ act: item.chapter_idx === reader.currentIdx }"
      @click="emit('select', item.chapter_idx)"
    >
      <span class="ch-name">{{ item.title || `第 ${item.chapter_idx + 1} 章` }}</span>
      <span class="dot" :class="{ on: isTranslated(item.translation_status) }"></span>
    </div>
  </aside>
</template>

<script setup lang="ts">
import { useReaderStore } from '../stores/reader'
const reader = useReaderStore()
const emit = defineEmits<{ select: [idx: number] }>()
function isTranslated(status: string) {
  // 后端常量：translated/译完；保守判断非空且非 pending
  return status && !['pending', 'none', ''].includes(status)
}
</script>

<style scoped>
.toc-side { width: 240px; background: var(--paper-deep); padding: 16px 12px; border-right: 1px solid var(--border); overflow-y: auto; }
.toc-title { font-size: 14px; font-weight: 600; color: var(--ink); margin-bottom: 12px; }
.ch { display: flex; justify-content: space-between; align-items: center; padding: 8px 10px; border-radius: 6px; cursor: pointer; font-size: 13px; color: var(--ink-soft); margin-bottom: 2px; }
.ch:hover { background: var(--paper-card); }
.ch.act { background: var(--accent); color: var(--paper); }
.ch-name { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.dot { width: 7px; height: 7px; border-radius: 50%; background: var(--muted); flex-shrink: 0; margin-left: 8px; }
.dot.on { background: var(--ok); }
</style>
```

- [ ] **Step 2: 创建 `web/src/components/ReaderContent.vue`**

```vue
<template>
  <div class="reader-text">
    <h2 class="ch-title">{{ chapter?.title || `第 ${(chapter?.chapter_idx ?? 0) + 1} 章` }}</h2>
    <template v-if="hasTranslation">
      <p v-for="(para, i) in paragraphs" :key="i">{{ para }}</p>
    </template>
    <div v-else class="empty">
      <p>本章尚未翻译</p>
      <router-link to="/" class="btn-ghost">返回书架翻译</router-link>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { ChapterTranslation } from '../types'
const props = defineProps<{ chapter: ChapterTranslation | null }>()
const hasTranslation = computed(() => !!props.chapter && props.chapter.translation_text.trim().length > 0)
const paragraphs = computed(() => {
  const text = props.chapter?.translation_text || ''
  return text.split(/\n+/).map(s => s.trim()).filter(Boolean)
})
</script>

<style scoped>
.ch-title { font-size: 20px; color: var(--ink); margin-bottom: 24px; text-align: center; font-weight: 600; }
.empty { text-align: center; padding: 80px 0; color: var(--ink-soft); }
.empty p { margin-bottom: 16px; font-size: 15px; }
.empty .btn-ghost { display: inline-block; padding: 8px 18px; }
</style>
```

- [ ] **Step 3: 创建 `web/src/components/ChapterNav.vue`**

```vue
<template>
  <nav class="ch-nav">
    <button class="btn-ghost" :disabled="reader.currentIdx <= 0" @click="emit('prev')">‹ 上一章</button>
    <span class="pos">{{ reader.currentIdx + 1 }} / {{ reader.toc.length }}</span>
    <button class="btn-ghost" :disabled="reader.currentIdx >= reader.toc.length - 1" @click="emit('next')">下一章 ›</button>
  </nav>
</template>

<script setup lang="ts">
import { useReaderStore } from '../stores/reader'
const reader = useReaderStore()
const emit = defineEmits<{ prev: []; next: [] }>()
</script>

<style scoped>
.ch-nav { display: flex; justify-content: space-between; align-items: center; max-width: var(--reader-max-width); margin: 40px auto 0; padding-top: 20px; border-top: 1px solid var(--border); }
.pos { font-size: 13px; color: var(--ink-soft); }
</style>
```

- [ ] **Step 4: Commit**

```bash
git add web/src/components/TocSidebar.vue web/src/components/ReaderContent.vue web/src/components/ChapterNav.vue
git commit -m "feat(web): 目录/正文/章节导航组件"
```

---

### Task 18: ReaderPage 组装

**Files:**
- Create: `web/src/pages/ReaderPage.vue`

- [ ] **Step 1: 创建 `web/src/pages/ReaderPage.vue`**

```vue
<template>
  <div class="reader-layout">
    <TocSidebar @select="onSelectChapter" />
    <main class="reader-main" @scroll.passive="onScroll">
      <div v-if="reader.loading" class="loading">加载中…</div>
      <template v-else-if="reader.currentChapter">
        <ReaderContent :chapter="reader.currentChapter" />
        <ChapterNav @prev="onPrev" @next="onNext" />
      </template>
    </main>
  </div>
</template>

<script setup lang="ts">
import { onMounted, onUnmounted } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { useReaderStore } from '../stores/reader'
import { novelsApi } from '../api/novels'
import TocSidebar from '../components/TocSidebar.vue'
import ReaderContent from '../components/ReaderContent.vue'
import ChapterNav from '../components/ChapterNav.vue'

const route = useRoute(), router = useRouter()
const reader = useReaderStore()
const novelId = route.params.novelId as string
let scrollTimer: ReturnType<typeof setTimeout> | null = null

async function onSelectChapter(idx: number) {
  await reader.loadChapter(idx)
  window.scrollTo(0, 0)
}
async function onPrev() { await reader.prev(); window.scrollTo(0, 0); await reader.saveProgress({ force: true }) }
async function onNext() { await reader.next(); window.scrollTo(0, 0); await reader.saveProgress({ force: true }) }

function onScroll() {
  if (scrollTimer) clearTimeout(scrollTimer)
  scrollTimer = setTimeout(() => reader.saveProgress(), 500)
}

onMounted(async () => {
  const detail = await novelsApi.get(novelId)
  await reader.resume(novelId, detail.data.title)
})
onUnmounted(() => { if (scrollTimer) clearTimeout(scrollTimer); reader.saveProgress({ force: true }) })
</script>

<style scoped>
.reader-layout { display: flex; min-height: 100vh; }
.reader-main { flex: 1; padding: 40px 32px 80px; overflow-y: auto; }
.loading { text-align: center; color: var(--ink-soft); padding: 80px 0; }
</style>
```

- [ ] **Step 2: Commit**

```bash
git add web/src/pages/ReaderPage.vue
git commit -m "feat(web): 阅读器页组装"
```

---

## Phase 5 — 收尾验收

### Task 19: 类型检查 + 全链路手动验证

**Files:**
- 无新建，仅运行验证

- [ ] **Step 1: 运行全部单元测试**

Run: `cd web && npm test`
Expected: client(3) + auth(2) + tasks(2) + reader(2) = 9 tests passed.

- [ ] **Step 2: 类型检查通过**

Run: `cd web && npx vue-tsc -b`
Expected: 无错误。（若有，按提示修正类型。）

- [ ] **Step 3: 构建通过**

Run: `cd web && npm run build`
Expected: 构建成功，输出 `dist/`。

- [ ] **Step 4: 手动验证全链路（后端需运行在 :8080）**

启动前端：`cd web && npm run dev`，逐项验证：
1. 访问 `/` → 未登录跳 `/login`
2. 注册（发验证码 → 注册）→ 跳 `/login`
3. 登录 → 进书架，侧栏显示文件夹
4. 上传 EPUB → 书卡出现，状态「未翻译」
5. 点「开始翻译」→ 徽章变「翻译中 X%」，进度条增长
6. 等待译完 → 徽章「已译完」
7. 点「打开阅读」→ 进阅读器，目录每章带状态圆点
8. 选章 → 显示译文（宣纸排版）；上下章可用
9. 滚动后刷新 → 恢复到上次章节+位置
10. 点未翻译章节 → 显示「本章尚未翻译」占位
11. 登出 → 跳 `/login`

- [ ] **Step 5: Commit**

```bash
git add -A
git commit -m "test(web): 全部单测 + 类型检查 + 构建通过"
```

---

## Self-Review 结论

**Spec 覆盖核对：**
- §2 契约：Task 5/8/13/15 覆盖全部 20 接口 ✓
- §3 范围（保留 1/2/6）：Task 9/12（书架）、16/18（阅读器）、8/10（上传/文件夹）✓；划词/任务面板/主题/字体均未出现在计划 ✓
- §5 阅读模型：Task 17 ReaderContent 纯译文 + 未译占位 ✓；手动触发（Task 11/14）✓
- §8 视觉系统：Task 2 theme.css 宣纸变量 + 阅读排版 ✓
- §9 组件行为：BookCard 三态、tasks 轮询、ReaderContent 占位、TocSidebar 圆点、reader 进度同步 ✓
- §10 错误处理：Task 3 client 拦截器 + toast ✓
- §11 测试：vitest 覆盖 client/auth/tasks/reader 核心 ✓
- §13 验收：Task 19 ✓

**类型一致性核对：** `statusOf` / `progressOf`（tasks store）与 BookCard 调用一致；`saveProgress`（reader store）签名前后一致；`translation_status` 字符串判断在 TocSidebar 与 types 一致 ✓

**已知简化（不阻塞，实施时可按需细化）：**
- TocSidebar 的 `isTranslated` 用保守字符串判断，后端 `translation_status` 确切枚举值可在实施时对照 `server/src/contants` 微调
- LibraryPage 登出按钮为简化方案，未做用户菜单下拉
