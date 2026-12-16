import { ref } from 'vue'

/** 唯一的响应式断点（≤ 768px 算手机），和样式里的 @media 保持同一个数 */
export const MOBILE_QUERY = '(max-width: 768px)'

const isMobile = ref(false)
let bound = false

function bind() {
  if (bound || typeof window === 'undefined' || !window.matchMedia) return
  bound = true
  const mq = window.matchMedia(MOBILE_QUERY)
  isMobile.value = mq.matches
  mq.addEventListener('change', e => { isMobile.value = e.matches })
}

export function useIsMobile() {
  bind()
  return isMobile
}