<template>
  <div class="settings-page">
    <header class="page-top">
      <div>
        <h1>设置</h1>
        <router-link to="/" class="back">← 返回书架</router-link>
      </div>
    </header>

    <div class="settings-layout">
    <nav class="settings-menu">
      <router-link to="/settings/providers" active-class="on">LLM provider</router-link>
      <router-link to="/settings/pipelines" active-class="on">流水线装载</router-link>
      <router-link v-if="auth.isAdmin" to="/settings/accounts" active-class="on" data-test="tab-accounts">账户管理</router-link>
    </nav>

    <section v-if="tab === 'providers'" class="block" data-test="panel-providers">
      <div class="block-head">
        <div>
          <h2>LLM provider</h2>
          <p class="hint">每个账号自己的 provider（API Key 以明文保存在本服务里）。建好后到下面给流水线装载。</p>
        </div>
        <button class="btn-primary" @click="openEditor(null)">添加 provider</button>
      </div>
      <div v-if="llm.loaded && llm.providers.length === 0" class="empty">还没有 provider，先添加一个</div>
      <div class="cards">
        <div v-for="p in llm.providers" :key="p.id" class="card">
          <div class="card-head">
            <strong>{{ p.name }}</strong>
            <span class="tag">{{ p.kind }}</span>
            <span v-if="!p.enabled" class="tag warn">类型已关闭</span>
          </div>
          <dl class="facts">
            <dt>Base URL</dt><dd>{{ p.base_url }}</dd>
            <dt>API Key</dt><dd><code>****{{ p.api_key_masked }}</code></dd>
            <dt>默认模型</dt><dd>{{ p.default_model }}</dd>
            <dt>模型</dt><dd>{{ p.model_options.join('、') || '—' }}</dd>
            <dt>装载在</dt>
            <dd>{{ p.bindings.length ? p.bindings.map(b => `${pipelineLabel(b.pipeline_name)} / ${slotLabel(b.pipeline_name, b.slot)}`).join('、') : '未装载' }}</dd>
          </dl>
          <div class="card-actions">
            <button class="btn-ghost sm" :disabled="llm.testing[p.id] || !p.enabled" @click="onTest(p)">
              {{ llm.testing[p.id] ? '测试中…' : '测试连接' }}
            </button>
            <button class="btn-ghost sm" @click="openEditor(p)">编辑</button>
            <button class="btn-link danger" @click="onDelete(p)">删除</button>
          </div>
          <p v-if="!p.enabled" class="hint">接口类型「{{ KIND_LABELS[p.kind] }}」已在后端配置 [llm.api_types] 中关闭：不能装载到流水线，测试连接也不会通过</p>
          <p v-if="testResults[p.id]" class="test-result" :class="{ ok: testResults[p.id]!.ok }">
            <template v-if="testResults[p.id]!.ok">连通 · {{ testResults[p.id]!.latency_ms }} ms · {{ testResults[p.id]!.model }}</template>
            <template v-else>失败：{{ testResults[p.id]!.error }}</template>
          </p>
        </div>
      </div>
    </section>

    <section v-if="tab === 'pipelines'" class="block" data-test="panel-pipelines">
      <div class="block-head">
        <div>
          <h2>流水线装载</h2>
          <p class="hint">每条流水线声明自己需要几个 LLM 槽位，每个槽位装一个 provider；全部装上才能开始翻译任务。</p>
        </div>
      </div>
      <div class="cards">
        <div v-for="p in pipelines.items" :key="p.name" class="card">
          <div class="card-head">
            <strong>{{ pipelineLabel(p.name) }}</strong>
            <span class="badge" :class="p.configured ? 'b-done' : 'b-none'">{{ p.configured ? '已就绪' : '未配置' }}</span>
          </div>
          <p class="desc">{{ p.description }}</p>
          <div v-for="s in p.slots ?? []" :key="s.key" class="slot">
            <div class="slot-text">
              <div class="slot-label">{{ s.label }} <code>{{ s.key }}</code></div>
              <div class="slot-desc">{{ s.description }}</div>
            </div>
            <select v-model="slotDraft(p.name, s.key).provider_id" :disabled="!llm.providers.length" @change="onProviderPick(p.name, s.key)">
              <option value="">— 选择 provider —</option>
              <option v-for="pr in llm.providers" :key="pr.id" :value="pr.id" :disabled="!pr.enabled">{{ pr.name }}（{{ pr.default_model }}）{{ pr.enabled ? '' : '（类型已关闭）' }}</option>
            </select>
            <select v-model="slotDraft(p.name, s.key).model">
              <option value="">默认模型</option>
              <option v-for="m in modelsOf(slotDraft(p.name, s.key).provider_id)" :key="m" :value="m">{{ m }}</option>
            </select>
          </div>
          <div class="card-actions">
            <button class="btn-primary sm" :disabled="saving[p.name]" @click="onSave(p)">
              {{ saving[p.name] ? '保存中…' : '保存装载' }}
            </button>
            <span v-if="dirty[p.name]" class="hint">有未保存的改动</span>
          </div>
        </div>
      </div>
    </section>

    <section v-if="tab === 'accounts'" class="block" data-test="accounts">
      <div class="block-head">
        <div>
          <h2>账户管理</h2>
          <p class="hint">只有管理员能看到这里。新建的账户直接视为已验证邮箱，用邮箱密码登录；重置密码后该账户已登录的会话全部失效（包括你自己）。</p>
        </div>
        <button class="btn-primary" @click="userEditorOpen = true">新建账户</button>
      </div>
      <table class="accounts">
        <thead>
          <tr><th>邮箱</th><th>角色</th><th class="col-time">创建时间</th><th></th></tr>
        </thead>
        <tbody>
          <tr v-for="u in accounts" :key="u.id">
            <td>{{ u.email }}<span v-if="u.id === auth.user?.id" class="hint">（我）</span></td>
            <td>{{ u.is_admin ? '管理员' : '普通' }}</td>
            <td class="col-time hint">{{ new Date(u.created_at * 1000).toLocaleDateString() }}</td>
            <td class="row-actions"><button class="btn-ghost sm" @click="openPassword(u)">重置密码</button></td>
          </tr>
        </tbody>
      </table>
    </section>
    </div>

    <ModalDialog :open="userEditorOpen" title="新建账户" width="480px" @close="userEditorOpen = false">
      <form id="user-form" class="form" @submit.prevent="onCreateUser">
        <label>邮箱<input v-model.trim="userForm.email" type="email" required placeholder="someone@example.com" autocomplete="off" /></label>
        <label>初始密码<input v-model="userForm.password" type="password" required minlength="8" autocomplete="new-password" placeholder="至少 8 位，告诉对方首次登录后自行牢记" /></label>
        <p v-if="userFormError" class="error">{{ userFormError }}</p>
      </form>
      <template #footer>
        <button class="btn-ghost" @click="userEditorOpen = false">取消</button>
        <button class="btn-primary" type="submit" form="user-form" :disabled="userSubmitting">{{ userSubmitting ? '保存中…' : '保存' }}</button>
      </template>
    </ModalDialog>

    <ModalDialog :open="passwordOpen" :title="`重置密码：${passwordTarget?.email ?? ''}`" width="480px" @close="passwordOpen = false">
      <form id="password-form" class="form" @submit.prevent="onResetPassword">
        <label>新密码<input v-model="passwordForm.password" type="password" required minlength="8" autocomplete="new-password" placeholder="至少 8 位" /></label>
        <p class="hint">重置后该账户已登录的会话全部失效。</p>
        <p v-if="passwordFormError" class="error">{{ passwordFormError }}</p>
      </form>
      <template #footer>
        <button class="btn-ghost" @click="passwordOpen = false">取消</button>
        <button class="btn-primary" type="submit" form="password-form" :disabled="passwordSubmitting">{{ passwordSubmitting ? '保存中…' : '保存' }}</button>
      </template>
    </ModalDialog>

    <ModalDialog :open="editorOpen" :title="editing ? '编辑 provider' : '添加 provider'" width="560px" @close="editorOpen = false">
      <form id="provider-form" class="form" @submit.prevent="onSubmit">
        <label>名称<input v-model.trim="form.name" required placeholder="比如：我的豆包" /></label>
        <label>类型
          <select v-model="form.kind">
            <option v-for="t in kindOptions" :key="t.kind" :value="t.kind" :disabled="!t.enabled">
              {{ KIND_LABELS[t.kind] }}{{ t.enabled ? '' : '（已在后端配置中关闭）' }}
            </option>
          </select>
        </label>
        <label>Base URL<input v-model.trim="form.base_url" required placeholder="https://api.example.com/v1" /></label>
        <label>API Key
          <input v-model="form.api_key" type="password" :required="!editing" autocomplete="new-password"
            :placeholder="editing ? '留空保持不变' : ''" />
        </label>
        <label>默认模型<input v-model.trim="form.default_model" required placeholder="doubao-seed-2-0-pro" /></label>
        <details class="advanced">
          <summary>高级</summary>
          <label>额外模型（每行一个，用默认参数）<textarea v-model="extraModels" rows="3" placeholder="model-a&#10;model-b" /></label>
          <label>Chat 路径<input v-model.trim="form.chat_path" placeholder="/chat/completions" /></label>
          <label>超时（秒）<input v-model.number="form.timeout_seconds" type="number" min="1" /></label>
          <label class="inline"><input v-model="form.stream" type="checkbox" /> 流式请求</label>
          <label>每分钟请求数上限<input v-model.number="form.rate_limit_per_min" type="number" min="1" placeholder="不限" /></label>
          <label>最大并发<input v-model.number="form.max_concurrency" type="number" min="1" placeholder="不限" /></label>
        </details>
        <p v-if="formError" class="error">{{ formError }}</p>
      </form>
      <template #footer>
        <button class="btn-ghost" @click="editorOpen = false">取消</button>
        <button class="btn-primary" type="submit" form="provider-form" :disabled="submitting">{{ submitting ? '保存中…' : '保存' }}</button>
      </template>
    </ModalDialog>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { useAuthStore } from '../stores/auth'
import { useLlmStore } from '../stores/llm'
import { usePipelinesStore } from '../stores/pipelines'
import { useToastStore } from '../stores/toast'
import { pipelineLabel } from '../composables/useTaskDisplay'
import type { AdminUserItem, LlmApiType, LlmBindingInput, LlmProvider, LlmProviderBody, LlmProviderKind, LlmTestResult, PipelineInfo, PipelineSlot } from '../types'
import { adminApi } from '../api/admin'
import ModalDialog from '../components/ModalDialog.vue'

const llm = useLlmStore()
const pipelines = usePipelinesStore()
const toast = useToastStore()
const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
// 当前页签来自路由 /settings/:tab；账户管理只有管理员能进，其他人直接跳回 provider 页
const tab = computed(() => String(route.params.tab ?? 'providers'))
watch([tab, () => auth.isAdmin], ([t, admin]) => {
  if (t === 'accounts' && !admin) router.replace('/settings/providers')
}, { immediate: true })
const KIND_LABELS: Record<LlmProviderKind, string> = {
  openai_chat: 'OpenAI Chat Completions', openai_responses: 'OpenAI Responses', anthropic: 'Anthropic Messages',
}
// 拿不到开关列表（旧后端）时三种类型都可选，由服务端兜底校验
const kindOptions = computed<LlmApiType[]>(() =>
  llm.apiTypes.length ? llm.apiTypes : (Object.keys(KIND_LABELS) as LlmProviderKind[]).map(kind => ({ kind, enabled: true })))

// ===== 流水线装载 =====
// 草稿：流水线 → 槽位 → { provider_id, model }。从服务端绑定初始化，保存前只改草稿
type SlotDraft = { provider_id: string; model: string }
const drafts = reactive<Record<string, Record<string, SlotDraft>>>({})
// 服务端那份的快照，用来判断「有未保存的改动」
const saved = reactive<Record<string, string>>({})
const saving = reactive<Record<string, boolean>>({})
const dirty = computed(() => {
  const out: Record<string, boolean> = {}
  for (const name of Object.keys(drafts)) out[name] = JSON.stringify(drafts[name]) !== saved[name]
  return out
})

function slotLabel(pipeline: string, slot: string) {
  return pipelines.items.find(p => p.name === pipeline)?.slots?.find(s => s.key === slot)?.label ?? slot
}
function modelsOf(providerId: string) {
  return llm.providerById(providerId)?.model_options ?? []
}
function initDrafts() {
  for (const p of pipelines.items) {
    const d: Record<string, SlotDraft> = {}
    for (const s of p.slots ?? []) {
      const b = llm.bindingOf(p.name, s.key)
      d[s.key] = { provider_id: b?.provider_id ?? '', model: b?.model ?? '' }
    }
    drafts[p.name] = d
    saved[p.name] = JSON.stringify(d)
  }
}

// 模板用：保证草稿存在。流水线列表可能先于 initDrafts 到达（例如从书架页跳过来时 store 已有数据），
// 直接读 drafts[p.name][s.key] 会在渲染期抛错导致整页空白
function slotDraft(pipeline: string, slot: string): SlotDraft {
  let d = drafts[pipeline]?.[slot]
  if (!d) {
    drafts[pipeline] ??= {}
    drafts[pipeline][slot] = d = { provider_id: '', model: '' }
  }
  return d
}
// 换了 provider：原来选的模型多半不在新 provider 的列表里，退回默认模型
function onProviderPick(pipeline: string, slot: string) {
  const d = drafts[pipeline]?.[slot]
  if (d && d.model && !modelsOf(d.provider_id).includes(d.model)) d.model = ''
}
async function onSave(p: PipelineInfo) {
  saving[p.name] = true
  try {
    // 没选 provider 的槽位不提交 = 清空该槽位
    const items: LlmBindingInput[] = (p.slots ?? [])
      .map((s: PipelineSlot) => ({ slot: s.key, ...slotDraft(p.name, s.key) }))
      .filter(i => i.provider_id)
      .map(i => ({ slot: i.slot, provider_id: i.provider_id, model: i.model || null }))
    await llm.saveBindings(p.name, items)
    saved[p.name] = JSON.stringify(drafts[p.name])
    toast.show('装载已保存')
  } catch {
    // 失败提示（槽位不合法、provider 不存在）由请求层统一弹出
  } finally {
    saving[p.name] = false
  }
}

// ===== provider 编辑 =====
const editorOpen = ref(false)
const editing = ref<LlmProvider | null>(null)
const submitting = ref(false)
const formError = ref('')
// 默认模型之外的其他模型，一行一个；只带默认参数
const extraModels = ref('')
const form = reactive<LlmProviderBody>(emptyBody())

function emptyBody(): LlmProviderBody {
  return {
    name: '', kind: 'openai_chat', base_url: '', api_key: '',
    chat_path: '/chat/completions', headers: {}, timeout_seconds: 20, stream: false,
    default_model: '', models: {},
    rate_limit_per_min: null, max_concurrency: null,
  }
}
function openEditor(p: LlmProvider | null) {
  editing.value = p
  formError.value = ''
  if (p) {
    const { api_key_masked: _m, model_options: _o, bindings: _b, created_at: _c, updated_at: _u, id: _i, enabled: _e, ...rest } = p
    Object.assign(form, emptyBody(), rest, {
      api_key: '',
      chat_path: p.chat_path ?? '/chat/completions',
      headers: p.headers ?? {},
      timeout_seconds: p.timeout_seconds ?? 20,
      stream: p.stream ?? false,
      models: p.models ?? {},
      rate_limit_per_min: p.rate_limit_per_min ?? null,
      max_concurrency: p.max_concurrency ?? null,
    })
    extraModels.value = p.model_options.filter(m => m !== p.default_model).join('\n')
  } else {
    Object.assign(form, emptyBody())
    extraModels.value = ''
  }
  editorOpen.value = true
}
async function onSubmit() {
  formError.value = ''
  if (!llm.kindEnabled(form.kind)) {
    formError.value = `接口类型「${KIND_LABELS[form.kind]}」已在后端配置 [llm.api_types] 中关闭，换一个类型或让管理员打开开关`
    return
  }
  // 额外模型：已有的保留原参数，新加的用空参数；从文本框删掉的就是不要了
  const models: LlmProviderBody['models'] = {}
  for (const line of extraModels.value.split('\n').map(s => s.trim()).filter(Boolean)) {
    models[line] = form.models[line] ?? {}
  }
  submitting.value = true
  try {
    const body: LlmProviderBody = { ...form, models }
    if (editing.value) await llm.updateProvider(editing.value.id, body)
    else await llm.createProvider(body)
    editorOpen.value = false
    toast.show('provider 已保存')
  } catch (e) {
    formError.value = (e as { message?: string }).message || '保存失败'
  } finally {
    submitting.value = false
  }
}
async function onDelete(p: LlmProvider) {
  if (!window.confirm(`删除 provider「${p.name}」？`)) return
  await llm.deleteProvider(p.id).catch(() => null)
}
const testResults = reactive<Record<string, LlmTestResult | null>>({})
async function onTest(p: LlmProvider) {
  try {
    testResults[p.id] = await llm.testProvider(p.id)
  } catch {
    testResults[p.id] = null
  }
}

// ===== 账户管理（只有管理员能看到；第一个管理员来自部署时的 BOOTSTRAP_DEFAULT_*）=====
const accounts = ref<AdminUserItem[]>([])
const userEditorOpen = ref(false)
const userSubmitting = ref(false)
const userFormError = ref('')
const userForm = reactive({ email: '', password: '' })
const passwordOpen = ref(false)
const passwordSubmitting = ref(false)
const passwordFormError = ref('')
const passwordTarget = ref<AdminUserItem | null>(null)
const passwordForm = reactive({ password: '' })

// 后端的错误标识 → 面向用户的文案
const ACCOUNT_ERRORS: Record<string, string> = {
  email_already_registered: '该邮箱已注册',
  invalid_email: '邮箱格式不对',
  'password must be at least 8 characters': '密码至少 8 位',
  user_not_found: '账户不存在',
}
function accountError(e: unknown): string {
  const msg = (e as { message?: string } | null)?.message ?? ''
  return ACCOUNT_ERRORS[msg] ?? (msg || '操作失败')
}
async function loadAccounts() {
  if (!auth.isAdmin) return
  try {
    accounts.value = (await adminApi.listUsers()).data.items
  } catch {
    // 失败提示由请求层统一弹出
  }
}
async function onCreateUser() {
  userFormError.value = ''
  userSubmitting.value = true
  try {
    const created = (await adminApi.createUser({ ...userForm })).data
    accounts.value.push(created)
    userEditorOpen.value = false
    userForm.email = ''
    userForm.password = ''
    toast.show(`已创建账户 ${created.email}`)
  } catch (e) {
    userFormError.value = accountError(e)
  } finally {
    userSubmitting.value = false
  }
}
function openPassword(u: AdminUserItem) {
  passwordTarget.value = u
  passwordForm.password = ''
  passwordFormError.value = ''
  passwordOpen.value = true
}
async function onResetPassword() {
  const target = passwordTarget.value
  if (!target) return
  passwordFormError.value = ''
  passwordSubmitting.value = true
  try {
    await adminApi.resetPassword(target.id, passwordForm.password)
    passwordOpen.value = false
    // 重置自己的密码会顺带踢掉当前会话：直接回登录页
    if (target.id === auth.user?.id) {
      await auth.logout()
      router.push('/login')
      return
    }
    toast.show(`已重置 ${target.email} 的密码`)
  } catch (e) {
    passwordFormError.value = accountError(e)
  } finally {
    passwordSubmitting.value = false
  }
}

onMounted(async () => {
  await Promise.all([llm.load(), pipelines.load(), loadAccounts()])
  initDrafts()
})
</script>

<style scoped>
.settings-page { max-width: 960px; margin: 0 auto; padding: 24px 32px 60px; }
.page-top { display: flex; justify-content: space-between; align-items: center; margin-bottom: 20px; }
.page-top h1 { font-size: 22px; color: var(--ink); margin-bottom: 4px; }
.back { font-size: 13px; }
/* 左侧页签菜单 + 右侧内容；手机上菜单折成横向一排（见底部媒体查询） */
.settings-layout { display: grid; grid-template-columns: 160px 1fr; gap: 24px; align-items: start; }
.settings-menu { display: flex; flex-direction: column; gap: 4px; position: sticky; top: 24px; }
.settings-menu a { display: block; padding: 8px 12px; border-radius: 8px; font-size: 14px; color: var(--ink-soft); text-decoration: none; white-space: nowrap; }
.settings-menu a:hover { background: var(--paper-card); color: var(--ink); }
.settings-menu a.on { background: var(--paper-card); color: var(--ink); font-weight: 600; }
.block { margin-bottom: 36px; }
.block-head { display: flex; justify-content: space-between; align-items: flex-start; gap: 16px; margin-bottom: 14px; }
.block-head h2 { font-size: 16px; color: var(--ink); margin-bottom: 4px; }
.hint { font-size: 12px; color: var(--ink-soft); }
.empty { color: var(--ink-soft); font-size: 14px; padding: 24px 0; text-align: center; }
.cards { display: grid; grid-template-columns: repeat(auto-fill, minmax(320px, 1fr)); gap: 16px; }
.card { background: var(--paper-card); border: 1px solid var(--border); border-radius: 10px; padding: 14px 16px;
  display: flex; flex-direction: column; gap: 10px; }
.card-head { display: flex; justify-content: space-between; align-items: center; gap: 8px; }
.card-head strong { font-size: 14px; color: var(--ink); }
.tag { font-size: 11px; color: var(--muted); border: 1px solid var(--border); border-radius: 4px; padding: 1px 6px; }
.desc { font-size: 12px; color: var(--ink-soft); margin: 0; }
.facts { display: grid; grid-template-columns: auto 1fr; gap: 4px 12px; margin: 0; font-size: 12px; }
.facts dt { color: var(--muted); white-space: nowrap; }
.facts dd { margin: 0; color: var(--ink); overflow: hidden; text-overflow: ellipsis; }
.facts code, .slot-label code { font-size: 11px; color: var(--muted); }
.card-actions { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; margin-top: auto; }
.card-actions .sm { font-size: 12px; padding: 5px 10px; }
.test-result { font-size: 12px; color: var(--danger); margin: 0; overflow: hidden; text-overflow: ellipsis; }
.test-result.ok { color: var(--ok); }
.slot { display: grid; grid-template-columns: 1fr 1fr 1fr; gap: 8px; align-items: center; padding: 8px 0;
  border-top: 1px solid var(--border); }
.slot-text { min-width: 0; }
.slot-label { font-size: 13px; color: var(--ink); }
.slot-desc { font-size: 11px; color: var(--muted); }
.slot select { min-width: 0; padding: 4px 6px; font-size: 12px; }
.form { display: flex; flex-direction: column; gap: 12px; }
.form label { display: flex; flex-direction: column; gap: 4px; font-size: 13px; color: var(--ink-soft); }
.form label.inline { flex-direction: row; align-items: center; gap: 8px; }
.form input, .form select, .form textarea { padding: 8px 10px; font-size: 14px; }
.advanced { border: 1px solid var(--border); border-radius: 6px; padding: 10px 12px; display: flex; flex-direction: column; gap: 10px; }
.advanced summary { font-size: 13px; color: var(--ink-soft); cursor: pointer; }
.advanced[open] summary { margin-bottom: 4px; }
.error { font-size: 13px; color: var(--danger); margin: 0; }
.accounts { width: 100%; border-collapse: collapse; font-size: 13px; }
.accounts th, .accounts td { text-align: left; padding: 8px 10px; border-bottom: 1px solid var(--border); vertical-align: middle; }
.accounts th { font-size: 12px; font-weight: 500; color: var(--muted); }
.accounts .row-actions { text-align: right; }
.accounts .btn-ghost.sm { font-size: 12px; padding: 5px 10px; }

/* 手机：单列，菜单折成标题下的横向标签，装载表单的三个下拉竖着排 */
@media (max-width: 768px) {
  .settings-page { padding: 16px 16px 40px; }
  .page-top { flex-wrap: wrap; gap: 8px; }
  .settings-layout { grid-template-columns: 1fr; gap: 16px; }
  .settings-menu { position: static; flex-direction: row; gap: 2px; overflow-x: auto; border-bottom: 1px solid var(--border); margin: 0 -16px; padding: 0 16px; }
  .settings-menu a { padding: 8px 10px; border-radius: 0; border-bottom: 2px solid transparent; }
  .settings-menu a.on { background: none; border-bottom-color: var(--ink); }
  .cards { grid-template-columns: 1fr; }
  .slot { grid-template-columns: 1fr; gap: 4px; }
  .slot select { width: 100%; }
  .accounts .col-time { display: none; }
}
</style>
