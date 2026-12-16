import { h, type VNode } from 'vue'

// 服务端只放行这几种微标记（见 common/src/doc_ir/markup.rs）；这里把它们转成 VNode，不走 v-html。
// 不在名单里的标签一律当纯文字显示，哪怕服务端哪天漏了也不会被执行。
const ALLOWED = new Set(['em', 'strong', 'ruby', 'rt', 'sup'])
const TAG = /^<(\/?)([a-z0-9]+)([^>]*)>$/

function decode(s: string): string {
  return s.replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&amp;/g, '&')
}

type Frame = { tag: string; attrs: Record<string, string>; children: (VNode | string)[] }

export function renderMicroMarkup(html: string): (VNode | string)[] {
  const root: (VNode | string)[] = []
  const stack: Frame[] = []
  const sink = () => (stack.length ? stack[stack.length - 1].children : root)
  for (const part of html.split(/(<[^>]*>)/)) {
    if (!part) continue
    const m = TAG.exec(part)
    if (!m) { sink().push(decode(part)); continue }
    const [, closing, tag, rawAttrs] = m
    if (!ALLOWED.has(tag)) { sink().push(decode(part)); continue }
    if (closing) {
      // 关掉最近一层同名标签；找不到就忽略这个孤立闭合标签
      const i = stack.map(f => f.tag).lastIndexOf(tag)
      if (i < 0) continue
      const [frame] = stack.splice(i, 1)
      sink().push(h(frame.tag, frame.attrs, frame.children))
      continue
    }
    const fn = /data-fn="([^"]*)"/.exec(rawAttrs)?.[1]
    stack.push({ tag, attrs: fn != null ? { 'data-fn': fn } : {}, children: [] })
  }
  // 没闭合的标签照常收尾，内容不丢
  while (stack.length) { const f = stack.pop()!; sink().push(h(f.tag, f.attrs, f.children)) }
  return root
}