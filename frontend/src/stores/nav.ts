import { useApp } from './app'
import { useRouter } from 'vue-router'
export function useArchiveNavigation() {
  const app = useApp(),
    router = useRouter()
  return (convId: string, msgId?: string, date?: string, kind?: string) => {
    app.archiveTarget = { convId, msgId, date, kind }
    return router.push('/archive')
  }
}
