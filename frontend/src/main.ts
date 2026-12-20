import { isTauri } from '@tauri-apps/api/core'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { router } from './router'
import { createApp } from 'vue'
import { createPinia } from 'pinia'
import App from './App.vue'
import './style.css'

if (isTauri() && getCurrentWindow().label === 'quick-reply') {
  void import('./views/QuickReply.vue').then(({ default: view }) => createApp(view).mount('#app'))
} else createApp(App).use(createPinia()).use(router).mount('#app')
