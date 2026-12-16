export interface OverviewData {
  messages: number
  conversations: number
  vectors: number
  builtAt: number | null
  years: number[]
}
export interface LlmConfig {
  baseUrl: string
  model: string
  apiKey?: string
  hasKey?: boolean
}
export interface AppConfig {
  llm: LlmConfig
  privacy: { masking: boolean; includeGroups: boolean }
  embedding: { model: string; directory: string }
}
export interface Contact {
  id: string
  name: string
}
export interface Rank extends Contact {
  messages: number
  mine: number
  activeDays: number
  replyMinutes: number
}
export interface StatsData {
  totals: { messages: number; contacts: number; activeDays: number; shares: number }
  monthly: { month: string; mine: number; theirs: number }[]
  heatmap: number[][]
  contacts: Rank[]
  topics: { name: string; sent: number; received: number }[]
  authors: [string, number][]
  words: [string, number][]
  emoji: [string, number][]
}
export interface Original {
  sender: string
  time: string
  text: string
  mine: boolean
  hit?: boolean
}
export interface ChunkHit {
  chunkId: string
  sender: string
  time: string
}
export interface Message {
  id?: string
  role: 'assistant' | 'user'
  text: string
  sources?: ChunkHit[]
  skills?: string[]
  note?: string
  messageId?: string
}
export interface Session {
  id: string
  title: string
  messages: Message[]
}
export interface AskRequest {
  sessionId: string
  question: string
  contacts?: string[]
  sinceTs?: number | null
  untilTs?: number | null
  skills: string[]
  replyInStyle: boolean
}
export type StreamEvent =
  | { type: 'meta'; sources: ChunkHit[]; skills: string[]; note?: string }
  | { type: 'delta'; text: string }
  | { type: 'done'; messageId: string }
  | { type: 'error'; message: string }
export type TaskStartRequest =
  | { kind: 'sync'; ids: string[]; incremental: boolean }
  | { kind: 'import'; paths: string[] }
  | { kind: 'build' | 'profile' }
export type IndexPhase = 'importing' | 'imported' | 'fts_ready' | 'embedding' | 'ready'

export interface TaskProgressEvent {
  taskId: string
  status: 'running' | 'done' | 'cancelled' | 'error'
  step: string
  progress: number
  hint?: string
  speed?: string
  remaining?: string
  done?: number
  total?: number
  phase?: IndexPhase
}
export interface AppBridge {
  getOverview(): Promise<OverviewData>
  getConfig(): Promise<AppConfig>
  saveConfig(cfg: AppConfig): Promise<void>
  testLlmConnection(cfg: LlmConfig): Promise<{ ok: boolean; message: string }>
  listModels(cfg: LlmConfig): Promise<string[]>
  getStats(year: number | null): Promise<StatsData>
  getSlot(year: number | null, weekday: number, hour: number): Promise<Original[]>
  getProfile(): Promise<{ text: string; estimate: string }>
  saveProfile(text: string): Promise<void>
  getReport(year: number): Promise<string>
  exportReport(year: number): Promise<void>
  listSessions(): Promise<Session[]>
  deleteSession(sessionId: string): Promise<void>
  askStream(req: AskRequest, onEvent: (ev: StreamEvent) => void): Promise<() => void | Promise<void>>
  getChunkContext(chunkId: string, before?: number, after?: number): Promise<Original[]>
  login(cookie?: string): Promise<void>
  listConversations(): Promise<Contact[]>
  chooseFiles(): Promise<string[]>
  startTask(req: TaskStartRequest, onProgress: (ev: TaskProgressEvent) => void): Promise<string>
  cancelTask(taskId: string): Promise<void>
}
