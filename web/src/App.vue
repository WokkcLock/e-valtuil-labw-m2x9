<template>
  <router-view />
  <Toast />
</template>

<script setup lang="ts">
import { watch } from 'vue'
import { useRoute } from 'vue-router'
import Toast from './components/Toast.vue'
import { useTasksStore } from './stores/tasks'
import { useReaderSettings } from './stores/readerSettings'

const route = useRoute()
const tasks = useTasksStore()
// 阅读设置（字号 / 行高 / 页宽）在根上装一次：从 localStorage 读出来写进 CSS 变量，之后谁改都即时生效
useReaderSettings()

// 任务轮询跨页面存活，只有回到登录 / 注册页（退出登录或会话失效被弹回）时才全部停掉
watch(() => route.path, path => {
  if (path === '/login' || path === '/register') tasks.reset()
})
</script>
