import { createRouter, createWebHashHistory } from 'vue-router'
import MemoryView from '../views/MemoryView.vue'
export const router = createRouter({
  history: createWebHashHistory(),
  routes: [
    { path: '/archive', component: () => import('../views/ArchiveView.vue') },
    { path: '/memory', component: MemoryView },
    { path: '/setup', component: () => import('../views/SetupView.vue') },
    { path: '/sync', component: () => import('../views/SyncView.vue') },
    { path: '/chat/:id?', component: () => import('../views/ChatView.vue') },
    { path: '/about', component: () => import('../views/AboutView.vue') },
    { path: '/:pathMatch(.*)*', redirect: '/memory' },
  ],
  scrollBehavior: () => ({ top: 0 }),
})
