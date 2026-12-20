import { useApp } from './app'
import { useRouter } from 'vue-router'
export function useArchiveNavigation() {
  const app = useApp(),
    router = useRouter()
  return (convId?: string, msgId?: string, date?: string, kind?: string, query?: string) => {
    app.archiveTarget = { convId, msgId, date, kind, query }
    return router.push('/archive')
  }
}
