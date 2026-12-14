<template>
  <router-view />
  <Toast />
</template>

<script setup lang="ts">
import { watch } from 'vue'
import { useRoute } from 'vue-router'
import Toast from './components/Toast.vue'
import { useTasksStore } from './stores/tasks'

const route = useRoute()
const tasks = useTasksStore()

// 任务轮询跨页面存活，只有回到登录 / 注册页（退出登录或会话失效被弹回）时才全部停掉
watch(() => route.path, path => {
  if (path === '/login' || path === '/register') tasks.reset()
})
</script>
