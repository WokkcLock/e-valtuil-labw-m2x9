import { describe, it, expect, afterEach, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils'
import { routerKey, routeLocationKey } from 'vue-router'
import MockAdapter from 'axios-mock-adapter'
import apiClient from '../src/api/client'
import LoginPage from '../src/pages/LoginPage.vue'

// 请求层靠 pathname 判断「是不是已经在登录页」：是的话 401 不跳转、不弹全局提示，交给页面自己显示
window.history.replaceState({}, '', '/login')

let wrapper: VueWrapper | null = null
afterEach(() => {
  wrapper?.unmount()
  wrapper = null
})

// 页面用的是 useRouter() / useRoute()，测试里不建真正的路由，直接注入两个桩
async function mountPage() {
  const pinia = createPinia()
  setActivePinia(pinia)
  const push = vi.fn()
  const mock = new MockAdapter(apiClient)
  wrapper = mount(LoginPage, {
    global: {
      plugins: [pinia],
      stubs: { RouterLink: true },
      provide: { [routerKey as symbol]: { push }, [routeLocationKey as symbol]: { query: {} } },
    },
  })
  const submit = async () => {
    await wrapper!.findAll('input')[0].setValue('reader@example.com')
    await wrapper!.findAll('input')[1].setValue('wrong-password')
    await wrapper!.find('form').trigger('submit')
    await flushPromises()
  }
  return { push, mock, submit }
}

describe('LoginPage：登录失败要能看出来', () => {
  it('邮箱或密码不对：表单下方给出提示，不跳转', async () => {
    const { mock, submit, push } = await mountPage()
    mock.onPost('/auth/login').reply(() => [401, { code: 40100, message: 'unauthorized', data: null }])

    await submit()

    expect(wrapper!.find('.error').text()).toBe('邮箱或密码不正确')
    expect(push).not.toHaveBeenCalled()
  })

  it('别的失败：显示服务端给的原因；按钮恢复可点', async () => {
    const { mock, submit, push } = await mountPage()
    mock.onPost('/auth/login').reply(() => [500, { code: 50000, message: '数据库开小差了', data: null }])

    await submit()

    expect(wrapper!.find('.error').text()).toBe('数据库开小差了')
    expect((wrapper!.find('button[type="submit"]').element as HTMLButtonElement).disabled).toBe(false)
    expect(push).not.toHaveBeenCalled()
  })

  it('登录成功：跳回原来的页面，不留错误提示', async () => {
    const { mock, submit, push } = await mountPage()
    mock.onPost('/auth/login').reply(() => [200, {
      code: 0, message: 'ok', data: { user: { id: 'u1', email: 'reader@example.com' } },
    }])

    await submit()

    expect(push).toHaveBeenCalledWith('/')
    expect(wrapper!.find('.error').exists()).toBe(false)
  })
})
