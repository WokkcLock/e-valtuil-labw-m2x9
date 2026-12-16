import { describe, it, expect, afterEach } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { createMemoryHistory, createRouter } from 'vue-router'
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'
import SettingsPage from '../src/pages/SettingsPage.vue'
import { useAuthStore } from '../src/stores/auth'
import type { AdminUserItem } from '../src/types'
import { envelope } from './factories'

const adminItem: AdminUserItem = { id: 'u1', email: 'admin@example.com', is_admin: true, created_at: 1000 }
const bobItem: AdminUserItem = { id: 'u2', email: 'bob@example.com', is_admin: false, created_at: 2000 }

let wrapper: VueWrapper | null = null
// 弹窗内容传送到 body 下，所以都从 document.body 里找
afterEach(() => {
  wrapper?.unmount()
  wrapper = null
  document.body.innerHTML = ''
})

const router = () => createRouter({
  history: createMemoryHistory(),
  routes: [{ path: '/:pathMatch(.*)*', component: { template: '<div />' } }],
})

async function mountSettings(user: { id: string; email: string; is_admin?: boolean }) {
  setActivePinia(createPinia())
  useAuthStore().setUser(user)
  const mock = new MockAdapter(apiClient)
  mock.onGet('/llm/providers').reply(() => envelope({ items: [] }))
  mock.onGet('/llm/bindings').reply(() => envelope({ items: [] }))
  mock.onGet('/llm/api-types').reply(() => envelope({ items: [] }))
  mock.onGet('/pipelines').reply(() => envelope({ active: 'bootstrap_qa', items: [] }))
  const accountRequests: string[] = []
  mock.onGet('/admin/users').reply(() => {
    accountRequests.push('list')
    return envelope({ items: [adminItem, bobItem] })
  })
  wrapper = mount(SettingsPage, { global: { plugins: [router()] } })
  await flushPromises()
  return { mock, accountRequests }
}

// 弹窗里的输入框在 body 下，不能走 wrapper.find；改值后要手动派发 input 事件才会进 v-model
function fill(formId: string, values: string[]) {
  const form = document.body.querySelector(`#${formId}`) as HTMLFormElement
  form.querySelectorAll('input').forEach((el, i) => {
    ;(el as HTMLInputElement).value = values[i]!
    el.dispatchEvent(new Event('input'))
  })
  form.dispatchEvent(new Event('submit'))
}

function rows() {
  return wrapper!.findAll('table.accounts tbody tr')
}

describe('SettingsPage 账户管理', () => {
  it('非管理员不显示账户管理，也不请求 /admin/users', async () => {
    const { accountRequests } = await mountSettings(bobItem)
    expect(wrapper!.find('[data-test=accounts]').exists()).toBe(false)
    expect(accountRequests).toEqual([])
  })

  it('管理员看到账户列表，能新建账户、重置密码', async () => {
    const { mock, accountRequests } = await mountSettings(adminItem)
    expect(accountRequests).toEqual(['list'])
    expect(rows()).toHaveLength(2)
    expect(rows()[0]!.text()).toContain('admin@example.com（我）')
    expect(rows()[0]!.text()).toContain('管理员')
    expect(rows()[1]!.text()).toContain('bob@example.com')
    expect(rows()[1]!.text()).toContain('普通')

    // 新建：提交 { email, password }，成功后表格多一行、弹窗关闭
    let created: unknown = null
    mock.onPost('/admin/users').reply((config) => {
      created = JSON.parse(config.data)
      return envelope({ id: 'u3', email: 'new@example.com', is_admin: false, created_at: 3000 })
    })
    await wrapper!.findAll('button').find(b => b.text() === '新建账户')!.trigger('click')
    await flushPromises()
    fill('user-form', ['new@example.com', 'newpass12'])
    await flushPromises()
    expect(created).toEqual({ email: 'new@example.com', password: 'newpass12' })
    expect(rows()).toHaveLength(3)
    expect(document.body.querySelector('#user-form')).toBeNull()

    // 重置密码：POST /admin/users/{id}/password { password }
    let resetBody: unknown = null
    mock.onPost('/admin/users/u2/password').reply((config) => {
      resetBody = JSON.parse(config.data)
      return envelope(null)
    })
    await rows()[1]!.find('button').trigger('click')
    await flushPromises()
    expect(document.body.querySelector('.modal-head h3')?.textContent).toContain('bob@example.com')
    fill('password-form', ['another123'])
    await flushPromises()
    expect(resetBody).toEqual({ password: 'another123' })
    expect(document.body.querySelector('#password-form')).toBeNull()
  })

  it('后端的错误标识在表单里显示成中文原因，弹窗不关', async () => {
    const { mock } = await mountSettings(adminItem)
    mock.onPost('/admin/users').reply(() => [409, { code: 40900, message: 'email_already_registered', data: null }])
    await wrapper!.findAll('button').find(b => b.text() === '新建账户')!.trigger('click')
    await flushPromises()
    fill('user-form', ['bob@example.com', 'newpass12'])
    await flushPromises()
    expect(document.body.querySelector('#user-form .error')?.textContent).toBe('该邮箱已注册')
    expect(document.body.querySelector('#user-form')).not.toBeNull()
    expect(rows()).toHaveLength(2)
  })
})
