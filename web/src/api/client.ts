import axios, { type AxiosError } from 'axios'

export interface ApiError {
  code: number
  message: string
  status: number
}

const apiClient = axios.create({
  baseURL: '/api/v1',
  withCredentials: true,
})

apiClient.interceptors.request.use((config) => {
  // Let the browser set the proper `multipart/form-data; boundary=...` header for FormData.
  // A default/forced Content-Type (e.g. application/json) can break axum's Multipart extractor.
  if (typeof FormData !== 'undefined' && config.data instanceof FormData) {
    const headers = config.headers as any
    if (headers) {
      delete headers['Content-Type']
      delete headers['content-type']
    }
  }
  return config
})

apiClient.interceptors.response.use(
  (response) => {
    const body = response.data
    if (body && body.code !== undefined && body.code !== 0) {
      const err: ApiError = {
        code: body.code,
        message: body.message || 'Unknown error',
        status: response.status,
      }
      return Promise.reject(err)
    }
    response.data = body?.data ?? body
    return response
  },
  (error: AxiosError) => {
    const err: ApiError = (() => {
      if (error.response) {
        const body = error.response.data as Record<string, unknown> | undefined
        return {
          code: (body?.code as number) ?? error.response.status * 100,
          message: (body?.message as string) || error.message || 'Request failed',
          status: error.response.status,
        }
      }
      return {
        code: 0,
        message: '网络错误',
        status: 0,
      }
    })()

    if (err.status === 401) {
      const requestUrl = String(error.config?.url || '')
      const isSessionProbe = requestUrl.includes('/auth/session')
      const onAuthPage = window.location.pathname === '/login' || window.location.pathname === '/register'

      if (!isSessionProbe && !onAuthPage) {
        window.location.replace('/login')
      }
    }

    return Promise.reject(err)
  }
)

export default apiClient
