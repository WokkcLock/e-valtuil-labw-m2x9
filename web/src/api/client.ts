import axios from 'axios'

const apiClient = axios.create({
  baseURL: '/api/v1',
  withCredentials: true,
  headers: { 'Content-Type': 'application/json' },
})

apiClient.interceptors.response.use(
  (response) => {
    const body = response.data
    if (body && body.code !== undefined && body.code !== 0) {
      return Promise.reject(new Error(body.message || 'Unknown error'))
    }
    response.data = body?.data ?? body
    return response
  },
  (error) => {
    if (error.response?.status === 401) {
      const requestUrl = String(error.config?.url || '')
      const isSessionProbe = requestUrl.includes('/auth/session')
      const onAuthPage = window.location.pathname === '/login' || window.location.pathname === '/register'

      if (!isSessionProbe && !onAuthPage) {
        window.location.replace('/login')
      }
    }
    return Promise.reject(error)
  }
)

export default apiClient
