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
export interface NotificationConfig {
  dailyMemoryEnabled: boolean
  fadingDays: number
}
export interface ReleaseAsset {
  name: string
  size: number
  downloadUrl: string
}
export interface UpdateCheckResult {
  currentVersion: string
  latestVersion: string
  hasUpdate: boolean
  releaseName: string
  releaseNotes: string
  releaseUrl: string
  publishedAt?: string | null
  installerAsset?: ReleaseAsset | null
  checksumAsset?: ReleaseAsset | null
  expectedSha256?: string | null
  checkedAt: number
}
export interface UpdateDownloadProgress {
  downloadedBytes: number
  totalBytes?: number | null
  percent: number
  sourceLabel: string
  status: string
}
export interface UpdateDownloadResult {
  filePath: string
  fileName: string
  bytes: number
  sha256: string
  verified: boolean
  sourceLabel: string
}
export interface StoryExportDir {
  customDir: string | null
  effectiveDir: string
  defaultDir: string
}
export interface DataLocationInfo {
  currentDir: string
  defaultDir: string
  customDir: string | null
  envOverridden: boolean
}
export interface DataLocationChangeResult {
  currentDir: string
  previousDir: string
  migratedFiles: number
  migratedBytes: number
  requiresRestart: boolean
}
export interface AppLockStatus {
  configured: boolean
  locked: boolean
  autoLockMinutes: number
  windowsHelloEnabled: boolean
  windowsHelloSupported: boolean
}
export interface ForgotPasswordResetResult {
  clearedSecrets: boolean
  clearedCollector: boolean
  preservedDatabase: boolean
}
export interface GovernanceSettings {
  desktop: {
    closeAction: 'ask' | 'tray' | 'exit'
    launchOnStartup: boolean
  }
  network: {
    mode: 'system' | 'direct' | 'custom'
    proxyUrl: string
  }
  updater: {
    mirrors: string[]
    verifySha256: boolean
  }
}
export interface StorageCategoryUsage {
  id: string
  label: string
  description: string
  path: string
  bytes: number
  fileCount: number
  reclaimable: boolean
}
export interface StorageUsageReport {
  dataDir: string
  totalBytes: number
  reclaimableBytes: number
  categories: StorageCategoryUsage[]
}
export interface CacheCleanupResult {
  removedFiles: number
  freedBytes: number
  remainingReclaimableBytes: number
}
export interface DiagnosticItem {
  id: string
  title: string
  status: 'ok' | 'warn' | 'error'
  summary: string
  detail: string
  fixHint: string
}
export interface DiagnosticsReport {
  checkedAt: number
  overall: 'ok' | 'warn' | 'error'
  items: DiagnosticItem[]
}
export interface SyncSchedule {
  id: string
  name: string
  convNames: string[]
  frequency: 'daily' | 'weekly'
  hour: number
  weekday: number | null
  enabled: boolean
  autoBuild: boolean
  lastRunAt: number | null
  nextRunAt: number
  updatedAt: number
}
export interface SyncScheduleInput {
  id?: string | null
  name: string
  convNames: string[]
  frequency: 'daily' | 'weekly'
  hour: number
  weekday?: number | null
  enabled: boolean
  autoBuild: boolean
}
export interface SyncAttemptRecord {
  id: string
  runId: string
  convName: string
  status: 'ok' | 'failed' | 'cancelled'
  addedMessages: number
  errorMessage: string
  finishedAt: number
}
export interface SyncRunRecord {
  id: string
  scheduleId: string | null
  startedAt: number
  finishedAt: number | null
  status: 'running' | 'ok' | 'partial' | 'failed' | 'cancelled'
  totalConvs: number
  okConvs: number
  failedConvs: number
  summary: string
  attempts: SyncAttemptRecord[]
}
export interface AppConfig {
  llm: LlmConfig
  privacy: { masking: boolean; includeGroups: boolean }
  embedding: { model: string; directory: string }
  notifications?: NotificationConfig
}
export interface Contact {
  id: string
  name: string
}
export interface AvailableContact extends Contact {
  messages: number
  isGroup: boolean
  platform?: string
  avatarSha?: string | null
  gender?: string
}
export interface ContactGroup {
  id: string
  name: string
  convIds: string[]
  updatedAt: number
}
export interface PersonConversation {
  convId: string
  name: string
  platform: string
  isGroup: boolean
  messages: number
}
export interface PersonRecord {
  id: string
  name: string
  note: string
  convIds: string[]
  conversations: PersonConversation[]
  updatedAt: number
}
export interface CommonShare {
  itemId: string
  title: string
  author: string
  topic: string
  countMine: number
  countTheirs: number
}
export interface Rank extends Contact {
  messages: number
  mine: number
  activeDays: number
  replyMinutes: number
  isGroup?: boolean
  charsMine?: number
  charsTheirs?: number
  myStarts?: number
  theirStarts?: number
  myReplyMedianSecs?: number | null
  theirReplyMedianSecs?: number | null
  myReplySamples?: number
  theirReplySamples?: number
  sharesSent?: number
  sharesReceived?: number
  longestStreak?: number
  avatarSha?: string | null
  gender?: string
}
export interface RitualMoment {
  time: string
  date: string
  contact: string
  convId: string
  msgId: string
  preview: string
}
export interface RitualContactRank {
  convId: string
  name: string
  streakDays: number
  morning: number
  night: number
  spark: number
}
export interface DouyinRituals {
  longestStreakDays: number
  streakStart: string | null
  streakEnd: string | null
  streakContact: string
  streakConvId: string
  morningCount: number
  nightCount: number
  sparkCount: number
  earliestMorning: RitualMoment | null
  latestNight: RitualMoment | null
  topContacts: RitualContactRank[]
}
export interface BusiestDay {
  date: string
  count: number
  contact: string
}
export interface LatestNight {
  time: string
  date: string
  contact: string
}
export interface StatsData {
  monthlyTopContacts?: {month:string;convId:string;name:string;messages:number;share:number;streak:number}[]
  mostReciprocalContacts?: {convId:string;name:string;messages:number;activeDays:number;reciprocityScore:number}[]
  topStickers?:string[]
  totals: {
    messages: number
    mine?: number
    theirs?: number
    charsMine?: number
    charsTheirs?: number
    contacts: number
    activeDays: number
    shares: number
    voice?: number
    emoji?: number
    images?: number
    videos?: number
  }
  monthly: { month: string; mine: number; theirs: number }[]
  heatmap: number[][]
  hours?: number[]
  lateNightRatio?: number
  busiestDay?: BusiestDay | null
  latestNight?: LatestNight | null
  contacts: Rank[]
  topics: { name: string; sent: number; received: number }[]
  authors: [string, number][]
  words: [string, number][]
  emoji: [string, number][]
  commonShares?: CommonShare[]
  availableContacts?: AvailableContact[]
}
export interface StatsFilterOptions {
  convIds?: string[] | null
  since?: number | null
  until?: number | null
}
export interface ProfileScopeOptions {
  convIds?: string[] | null
  year?: number | null
  personId?: string | null
}
export interface ProfileData {
  text: string
  manualNotes?: string
  estimate: string
  title?: string
  scopeType?: 'all' | 'single' | 'multi' | 'empty' | string
  updatedAt?: number | null
  exists?: boolean
}
export interface VideoTopicResonance {
  topic: string
  sent: number
  received: number
  sentResponded: number
  receivedResponded: number
  sentResponseRate: number | null
  receivedResponseRate: number | null
  sentReplyMedianSecs: number | null
  receivedReplyMedianSecs: number | null
}
export interface TopicCount {
  topic: string
  count: number
}
export interface ResonanceBadge {
  label: string
  topic: string
  sampleCount: number
  responseRate: number
  reason: string
}
export interface MemberVideoResonance {
  convId: string
  name: string
  isGroup: boolean
  sent: number
  received: number
  sentResponded: number
  receivedResponded: number
  sentResponseRate: number | null
  receivedResponseRate: number | null
  medianReplySecs: number | null
  resonanceIndex: number | null
  topTopics: TopicCount[]
  badges: ResonanceBadge[]
}
export interface VideoResonanceCell {
  convId: string
  contactName: string
  topic: string
  sent: number
  received: number
  responded: number
  responseRate: number | null
}
export interface VideoResonanceReport {
  totalShares: number
  sentTotal: number
  receivedTotal: number
  overallResponseRate: number | null
  overallMedianReplySecs: number | null
  resonanceIndex: number | null
  responseWindowSecs: number
  minSamplesForIndex: number
  minSamplesForBadge: number
  formulaNote: string
  caveatNote: string
  topics: VideoTopicResonance[]
  members: MemberVideoResonance[]
  matrix: VideoResonanceCell[]
  badges: ResonanceBadge[]
}
export interface LifecyclePoint {
  period: string
  startTs: number
  endTs: number
  messages: number
  mine: number
  theirs: number
  myStarts: number
  theirStarts: number
  initiativeRatio: number | null
  stage: string | null
  isTurningPoint: boolean
  turningNote: string | null
}
export interface TurningPoint {
  period: string
  startTs: number
  endTs: number
  kind: string
  messages: number
  note: string
}
export interface LifecycleReport {
  granularity: 'week' | 'month' | string
  sufficientHistory: boolean
  minActiveBuckets: number
  minMessages: number
  currentStage: string | null
  summaryNote: string
  points: LifecyclePoint[]
  turningPoints: TurningPoint[]
}
export interface SparkContactStat {
  convId: string
  name: string
  isGroup: boolean
  messages: number
  mutualActiveDays: number
  longestMutualStreak: number
  streakStart: string | null
  streakEnd: string | null
  lateNightMessages: number
  lateNightMine: number
  lateNightTheirs: number
  lateNightNights: number
  lateNightRatio: number
  myReplyMedianSecs: number | null
  theirReplyMedianSecs: number | null
  myReplySamples: number
  theirReplySamples: number
  replyGapSecs: number | null
}
export interface SparkCompanionshipReport {
  localMethodologyNote: string
  lateNightWindow: string
  totalLateNightMessages: number
  totalLateNightNights: number
  streakRanking: SparkContactStat[]
  lateNightRanking: SparkContactStat[]
  replyComparison: SparkContactStat[]
}
export interface InteractionAnalyticsReport {
  videoResonance: VideoResonanceReport
  lifecycle: LifecycleReport
  spark: SparkCompanionshipReport
}
export interface OnThisDayCard {
  msgId?: string
  id: string
  year: number
  yearsAgo: number
  date: string
  isLeapDay: boolean
  convId: string
  contactName: string
  messageCount: number
  startTs: number
  endTs: number
  preview: string
}
export interface FadingContactCard {
  id: string
  convId: string
  contactName: string
  totalMessages: number
  lastTs: number
  lastDate: string
  daysSilent: number
  lastWindowStartTs: number
  lastWindowEndTs: number
}
export interface DailyMemoryThresholds {
  fadingDays: number
  minHistoryMessages: number
  minOnThisDayMessages: number
}
export interface DailyMemoryCardsReport {
  referenceDate: string
  thresholds: DailyMemoryThresholds
  onThisDay: OnThisDayCard[]
  fadingContacts: FadingContactCard[]
}
export interface DailyNotificationPayload {
  date: string
  title: string
  body: string
  cardId: string
  convId: string
  startTs: number
  endTs: number
  drawerTitle: string
}
export type MemoryItemCategory = 'promise' | 'plan' | 'wishlist' | 'recommendation'
export type MemoryItemStatus = 'open' | 'done' | 'dismissed'
export interface MemoryItem {
  id: string
  convId: string
  contactName: string
  category: MemoryItemCategory | string
  summary: string
  quoteMsgId: string
  quoteText: string
  ts: number
  time: string
  status: MemoryItemStatus | string
}
export interface EpisodeItem {
  id: string
  convId: string
  contactName: string
  startTs: number
  endTs: number
  startTime: string
  endTime: string
  msgCount: number
  title: string
  summary: string
}
export interface UserFact {
  id: string
  convId: string
  contactName?: string | null
  content: string
  sourceSessionId: string
  createdAt: number
  enabled: boolean
}
export interface MemorySuggestion {
  suggestionId: string
  convId: string
  content: string
  reason: string
  sourceSessionId: string
  state?: 'pending' | 'saved' | 'dismissed'
}
export interface YearProfileSnapshot {
  year: number
  title: string
  contentMd: string
  manualNotes: string
  updatedAt: number
}
export interface YearSummaryStats {
  year: number
  messages: number
  mine: number
  theirs: number
  activeDays: number
  contacts: number
  shares: number
  lateNightRatio: number
  topWords: [string, number][]
  topTopics: [string, number][]
}
export interface YearDelta {
  messagesDiff: number
  messagesPct?: number | null
  activeDaysDiff: number
  sharesDiff: number
  lateNightRatioDiff: number
}
export interface YearHighlight {
  convId: string
  contactName: string
  sender: string
  ts: number
  time: string
  text: string
  mine: boolean
}
export interface DualYearComparison {
  yearA: number
  yearB: number
  statsA: YearSummaryStats
  statsB: YearSummaryStats
  delta: YearDelta
  profileA?: YearProfileSnapshot | null
  profileB?: YearProfileSnapshot | null
  missingProfileYears: number[]
  highlightsA: YearHighlight[]
  highlightsB: YearHighlight[]
}
export interface Original {
  msgId?: string
  sender: string
  time: string
  text: string
  mine: boolean
  hit?: boolean
  convId?: string
  platform?: string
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
  memorySuggestion?: MemorySuggestion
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
  | {
      type: 'memorySuggestion'
      suggestionId: string
      convId: string
      content: string
      reason: string
      sourceSessionId: string
    }
  | { type: 'done'; messageId: string }
  | { type: 'error'; message: string }
export type TaskStartRequest =
  | { kind: 'sync'; ids: string[]; incremental: boolean }
  | { kind: 'import'; paths: string[] }
  | { kind: 'build' }
  | { kind: 'profile'; convIds?: string[] | null; year?: number | null }
export type IndexPhase = 'importing' | 'imported' | 'fts_ready' | 'embedding' | 'ready'
export type ScopeMode = 'all' | 'single' | 'multi'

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
  checkUpdate(): Promise<UpdateCheckResult>
  openReleaseUrl(url: string): Promise<void>
  getStats(year: number | null, opts?: StatsFilterOptions): Promise<StatsData>
  getDouyinRituals(year: number | null, opts?: StatsFilterOptions): Promise<DouyinRituals>
  getSlot(
    year: number | null,
    weekday: number,
    hour: number,
    opts?: StatsFilterOptions,
  ): Promise<Original[]>
  getProfile(opts?: ProfileScopeOptions): Promise<ProfileData>
  saveProfile(text: string, opts?: ProfileScopeOptions & { manualNotes?: string }): Promise<void>
  listContactGroups(): Promise<ContactGroup[]>
  saveContactGroup(name: string, convIds: string[], id?: string): Promise<ContactGroup>
  deleteContactGroup(id: string): Promise<void>
  listPersons(): Promise<PersonRecord[]>
  savePerson(name: string, convIds: string[], opts?: { id?: string; note?: string }): Promise<PersonRecord>
  deletePerson(id: string): Promise<void>
  getInteractionAnalytics(
    year: number | null,
    opts?: StatsFilterOptions & { granularity?: 'week' | 'month' },
  ): Promise<InteractionAnalyticsReport>
  getPeriodMessages(
    startTs: number,
    endTs: number,
    opts?: { convIds?: string[] | null; limit?: number },
  ): Promise<Original[]>
  getDailyMemoryCards(opts?: {
    convIds?: string[] | null
    referenceDate?: string
    fadingDays?: number
  }): Promise<DailyMemoryCardsReport>
  takePendingDailyReminder(): Promise<DailyNotificationPayload | null>
  listMemoryItems(opts?: {
    convIds?: string[] | null
    category?: string
    status?: string
    limit?: number
  }): Promise<MemoryItem[]>
  updateMemoryItemStatus(id: string, status: MemoryItemStatus): Promise<void>
  deleteMemoryItem(id: string): Promise<void>
  extractMemoryItems(useLlm?: boolean): Promise<number>
  listEpisodes(
    year: number | null,
    opts?: StatsFilterOptions & { limit?: number },
  ): Promise<EpisodeItem[]>
  compareYears(
    yearA: number,
    yearB: number,
    opts?: { convIds?: string[] | null },
  ): Promise<DualYearComparison>
  listUserFacts(opts?: { convId?: string; includeDisabled?: boolean }): Promise<UserFact[]>
  saveUserFact(input: {
    id?: string
    convId?: string
    content: string
    sourceSessionId?: string
    enabled?: boolean
  }): Promise<UserFact>
  toggleUserFact(id: string, enabled: boolean): Promise<void>
  deleteUserFact(id: string): Promise<void>
  getReport(year: number): Promise<string>
  exportReport(year: number, dir?: string | null): Promise<string | void>
  getStoryExportDir(): Promise<StoryExportDir>
  setStoryExportDir(dir: string | null): Promise<StoryExportDir>
  chooseDirectory(title?: string): Promise<string | null>
  listSessions(): Promise<Session[]>
  deleteSession(sessionId: string): Promise<void>
  askStream(req: AskRequest, onEvent: (ev: StreamEvent) => void): Promise<() => void | Promise<void>>
  getChunkContext(chunkId: string, before?: number, after?: number): Promise<Original[]>
  login(cookie?: string): Promise<void>
  listConversations(): Promise<Contact[]>
  chooseFiles(): Promise<string[]>
  startTask(req: TaskStartRequest, onProgress: (ev: TaskProgressEvent) => void): Promise<string>
  cancelTask(taskId: string): Promise<void>
  // Phase 8 & 自定义数据存放位置
  getDataLocation(): Promise<DataLocationInfo>
  changeDataLocation(targetDir: string, migrate: boolean): Promise<DataLocationChangeResult>
  resetDataLocation(migrate: boolean): Promise<DataLocationChangeResult>
  getAppLockStatus(): Promise<AppLockStatus>
  setAppLockPassword(opts: {
    currentPassword?: string | null
    newPassword: string
    autoLockMinutes?: number
    windowsHelloEnabled?: boolean
  }): Promise<AppLockStatus>
  updateAppLockSettings(autoLockMinutes: number, windowsHelloEnabled: boolean): Promise<AppLockStatus>
  disableAppLock(currentPassword: string): Promise<AppLockStatus>
  lockApp(): Promise<AppLockStatus>
  unlockAppWithPassword(password: string): Promise<AppLockStatus>
  unlockAppWithWindowsHello(): Promise<AppLockStatus>
  forgotAppLockReset(confirmed: boolean): Promise<ForgotPasswordResetResult>
  getGovernanceSettings(): Promise<GovernanceSettings>
  saveGovernanceSettings(settings: GovernanceSettings): Promise<GovernanceSettings>
  applyWindowCloseAction(action: 'tray' | 'exit', remember: boolean): Promise<void>
  getStorageUsage(): Promise<StorageUsageReport>
  clearReclaimableCache(): Promise<CacheCleanupResult>
  runDiagnostics(): Promise<DiagnosticsReport>
  downloadUpdateInstaller(
    asset: ReleaseAsset,
    expectedSha256: string | null | undefined,
    onProgress: (ev: UpdateDownloadProgress) => void,
  ): Promise<UpdateDownloadResult>
  launchUpdateInstaller(filePath: string): Promise<void>
  listSyncSchedules(): Promise<SyncSchedule[]>
  saveSyncSchedule(input: SyncScheduleInput): Promise<SyncSchedule>
  toggleSyncSchedule(id: string, enabled: boolean): Promise<boolean>
  deleteSyncSchedule(id: string): Promise<boolean>
  listSyncRuns(limit?: number): Promise<SyncRunRecord[]>
  retrySyncRunFailed(runId: string, onProgress: (ev: TaskProgressEvent) => void): Promise<string>
  retrySyncConversation(
    convName: string,
    onProgress: (ev: TaskProgressEvent) => void,
  ): Promise<string>
}
