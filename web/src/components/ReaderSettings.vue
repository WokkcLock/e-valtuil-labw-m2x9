<template>
  <span class="rs">
    <button class="rs-btn" :class="{ on: open }" title="字体设置" aria-label="字体设置" @click="open = !open">Aa</button>

    <!-- 点击面板外面关掉；桌面是透明遮罩，手机上是压暗的遮罩 -->
    <div v-if="open" class="rs-mask" @click="open = false"></div>

    <!-- 桌面：贴着按钮的下拉面板；手机：底部弹出面板 -->
    <section v-if="open" class="rs-panel" role="dialog" aria-label="字体设置">
      <header class="rs-head">
        <h4>阅读设置</h4>
        <button class="rs-reset" @click="reset">恢复默认</button>
      </header>

      <div class="rs-row">
        <span class="rs-label">字号</span>
        <div class="rs-step">
          <button aria-label="减小字号" :disabled="settings.fontSize <= FONT_SIZE.min" @click="stepFontSize(settings, -1)">−</button>
          <b>{{ settings.fontSize }} px</b>
          <button aria-label="增大字号" :disabled="settings.fontSize >= FONT_SIZE.max" @click="stepFontSize(settings, 1)">＋</button>
        </div>
      </div>

      <div class="rs-row">
        <span class="rs-label">行高</span>
        <div class="rs-step">
          <button aria-label="减小行高" :disabled="settings.lineHeight <= LINE_HEIGHT.min" @click="stepLineHeight(settings, -1)">−</button>
          <b>{{ settings.lineHeight.toFixed(1) }}</b>
          <button aria-label="增大行高" :disabled="settings.lineHeight >= LINE_HEIGHT.max" @click="stepLineHeight(settings, 1)">＋</button>
        </div>
      </div>

      <div class="rs-row">
        <span class="rs-label">页宽</span>
        <div class="rs-seg">
          <button
            v-for="(label, key) in PAGE_WIDTH_LABELS" :key="key"
            :class="{ on: settings.pageWidth === key }"
            @click="settings.pageWidth = key"
          >{{ label }}</button>
        </div>
      </div>

      <button class="rs-done btn-primary" @click="open = false">完成</button>
    </section>
  </span>
</template>

<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'
import { FONT_SIZE, LINE_HEIGHT, PAGE_WIDTH_LABELS, resetSettings, stepFontSize, stepLineHeight, useReaderSettings } from '../stores/readerSettings'

const settings = useReaderSettings()
const open = ref(false)

function reset() { resetSettings() }

function onKey(e: KeyboardEvent) {
  if (e.key === 'Escape' && open.value) open.value = false
}
onMounted(() => window.addEventListener('keydown', onKey))
onUnmounted(() => window.removeEventListener('keydown', onKey))
</script>

<style scoped>
.rs { position: relative; display: inline-flex; }
.rs-btn { width: 28px; height: 28px; padding: 0; font-size: 14px; font-weight: 600; border: 1px solid var(--border); border-radius: 6px;
  background: transparent; color: var(--ink-soft); cursor: pointer; line-height: 1; }
.rs-btn:hover, .rs-btn.on { border-color: var(--accent); color: var(--accent); }
.rs-mask { position: fixed; inset: 0; z-index: 900; background: transparent; }
.rs-panel { position: absolute; right: 0; top: calc(100% + 6px); z-index: 901; width: 260px; padding: 14px 16px 12px;
  background: var(--paper-card); border: 1px solid var(--border); border-radius: 10px;
  box-shadow: 0 8px 24px rgba(58, 46, 31, .18); font-family: var(--font-ui); color: var(--ink); }
.rs-head { display: flex; justify-content: space-between; align-items: center; margin-bottom: 10px; }
.rs-head h4 { font-size: 14px; font-weight: 600; }
.rs-reset { font-size: 12px; padding: 2px 6px; border: none; background: transparent; color: var(--muted); cursor: pointer; }
.rs-reset:hover { color: var(--accent); }
.rs-row { display: flex; justify-content: space-between; align-items: center; gap: 10px; padding: 8px 0; }
.rs-row + .rs-row { border-top: 1px solid var(--border); }
.rs-label { font-size: 13px; color: var(--ink-soft); }
.rs-step { display: flex; align-items: center; gap: 8px; }
.rs-step button { width: 28px; height: 28px; padding: 0; border: 1px solid var(--border); border-radius: 6px; background: transparent;
  color: var(--ink); font-size: 16px; line-height: 1; cursor: pointer; }
.rs-step button:hover:not(:disabled) { border-color: var(--accent); color: var(--accent); }
.rs-step button:disabled { opacity: .35; cursor: default; }
.rs-step b { min-width: 48px; text-align: center; font-size: 13px; font-weight: 500; font-variant-numeric: tabular-nums; }
.rs-seg { display: flex; border: 1px solid var(--border); border-radius: 6px; overflow: hidden; }
.rs-seg button { padding: 5px 12px; border: none; border-radius: 0; background: transparent; font-size: 13px; color: var(--ink-soft); cursor: pointer; }
.rs-seg button + button { border-left: 1px solid var(--border); }
.rs-seg button.on { background: var(--accent); color: var(--paper); }
.rs-done { display: none; width: 100%; margin-top: 10px; }

/* 手机：底部面板，遮罩压暗，出现「完成」 */
@media (max-width: 768px) {
  .rs-mask { background: rgba(40, 30, 15, .45); z-index: 1000; }
  .rs-panel { position: fixed; left: 0; right: 0; bottom: 0; top: auto; width: auto; z-index: 1001;
    border-radius: 14px 14px 0 0; border-bottom: none; padding: 16px 20px calc(16px + env(safe-area-inset-bottom));
    animation: rs-up .18s ease-out; }
  .rs-panel::before { content: ''; display: block; width: 36px; height: 4px; border-radius: 2px; background: var(--border); margin: -6px auto 10px; }
  .rs-done { display: block; }
  .rs-step button { width: 36px; height: 36px; font-size: 18px; }
  .rs-seg button { padding: 8px 16px; }
}
@keyframes rs-up { from { transform: translateY(16px); opacity: 0; } to { transform: none; opacity: 1; } }
</style>