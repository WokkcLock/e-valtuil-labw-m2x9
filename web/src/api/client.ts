import axios, { type AxiosError, type AxiosInstance } from 'axios'

export interface ApiError {
  code: number
  message: string
  status: number
}

// toast 注入点：由组件层 setToastSink(useToastStore().show) 注入，避免 client→store 循环依赖。
let toastSink: (msg: string) => void = () => {}
export function setToastSink(fn: (msg: string) => void) { toastSink = fn }

// 全局单例：即使模块被 vi.resetModules() 重新执行（测试场景），也复用同一个 axios 实例，
// 保证 MockAdapter 注入在 store 测试中仍生效；拦截器只注册一次。生产环境每个应用只有一个 apiClient。
const GLOBAL_KEY = '__elab_api_client__'
function buildClient(): AxiosInstance {
  const instance = axios.create({ baseURL: '/api/v1', withCredentials: true })
  instance.interceptors.request.use((config) => {
    if (typeof FormData !== 'undefined' && config.data instanceof FormData) {
      const headers = config.headers as any
      if (headers) { delete headers['Content-Type']; delete headers['content-type'] }
    }
    return config
  })
  instance.interceptors.response.use(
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
  return instance
}
const apiClient: AxiosInstance = (globalThis as any)[GLOBAL_KEY] ?? ((globalThis as any)[GLOBAL_KEY] = buildClient())

export default apiClient
