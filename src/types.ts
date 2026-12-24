export type Gender = "girl" | "boy" | "unknown";

export interface Baby {
  id: number;
  name: string;
  birthday: string;
  gender: Gender;
  createdAt: string;
  updatedAt: string;
}

export type RecordKind = "growth" | "feeding" | "diaper" | "medication";
export type RecordSource = "manual" | "qq";
export type FeedingSide = "left" | "right" | "both";

export interface CareRecord {
  id: number;
  babyId: number;
  kind: RecordKind;
  recordedAt: string;
  weightKg: number | null;
  heightCm: number | null;
  amountMl: number | null;
  /** 亲喂时长（分钟）；与奶量 amountMl 可同时存在 */
  nurseMin: number | null;
  side: FeedingSide | null;
  peeCount: number | null;
  poopCount: number | null;
  medName: string | null;
  dose: string | null;
  note: string;
  source: RecordSource;
  createdAt: string;
  updatedAt: string;
}

export interface RecordInput {
  id?: number | null;
  kind: RecordKind;
  recordedAt: string;
  weightKg?: number | null;
  heightCm?: number | null;
  amountMl?: number | null;
  nurseMin?: number | null;
  side?: FeedingSide | null;
  peeCount?: number | null;
  poopCount?: number | null;
  medName?: string | null;
  dose?: string | null;
  note?: string | null;
}

export interface DailySummary {
  date: string;
  milkMl: number;
  feedingCount: number;
  peeCount: number;
  poopCount: number;
  medicationCount: number;
  recordCount: number;
}

export interface DayData {
  date: string;
  summary: DailySummary;
  records: CareRecord[];
}

export interface DailyPoint {
  date: string;
  milkMl: number;
  feedingCount: number;
  peeCount: number;
  poopCount: number;
  medicationCount: number;
}

export type BotMode = "onebot" | "official";

export interface BotConfig {
  /** onebot = 反向 WebSocket 网关（NapCat/LLOneBot）；official = QQ 开放平台官方机器人。 */
  mode: BotMode;
  enabled: boolean;
  host: string;
  port: number;
  accessToken: string;
  allowGroup: boolean;
  officialAppId: string;
  officialAppSecret: string;
}

export interface BotStatus {
  running: boolean;
  connectedClients: number;
  listening: string | null;
  startedAt: string | null;
  lastEventAt: string | null;
  selfId: string | null;
  lastError: string | null;
}

export interface BotBinding {
  id: number;
  provider: BotMode;
  chatType: "private" | "group";
  groupId: number;
  userId: number;
  displayName: string;
  babyId: number;
  babyName: string;
  createdAt: string;
  lastActiveAt: string;
}

export interface BotLogEntry {
  id: number;
  direction: "in" | "out" | "system";
  peer: string;
  content: string;
  createdAt: string;
}

export interface PendingCodeInfo {
  code: string;
  expiresAt: string;
  expiresInSeconds: number;
}

export interface BotOverview {
  config: BotConfig;
  status: BotStatus;
  bindings: BotBinding[];
  logs: BotLogEntry[];
  pendingCode: PendingCodeInfo | null;
}

export interface AppInfo {
  version: string;
  dbPath: string;
  dataDir: string;
  babyCount: number;
  recordCount: number;
}

export interface DiaryImportCounts {
  feed: number;
  diaper: number;
  supplement: number;
  weight: number;
  height: number;
}

export interface DiaryImportPreview {
  babyName: string;
  birthDate: string;
  sex: "male" | "female" | "unknown" | string;
  babyMatches: boolean;
  totalEntries: number;
  duplicateEntries: number;
  newEntries: number;
  counts: DiaryImportCounts;
  firstAt: string | null;
  lastAt: string | null;
  exportedAt: string | null;
  warnings: string[];
}

export interface DiaryImportResult {
  imported: number;
  skipped: number;
  replaced: boolean;
  totalRecords: number;
  babyUpdated: boolean;
}

export interface DiaryExportResult {
  path: string;
  fileName: string;
  entryCount: number;
  byteCount: number;
}

export type Page = "today" | "growth" | "records" | "checkups" | "bot" | "profile";

export type EditorState =
  | { mode: "create"; kind: RecordKind; focus?: "weight" | "height" | "pee" | "poop" | "nurse"; date?: string }
  | { mode: "edit"; record: CareRecord };

export type StorageMode = "local" | "server";

export interface CloudConfig {
  mode: StorageMode;
  host: string;
  port: number;
  user: string;
  revision: number;
  lastSyncAt: string | null;
  lastSyncSha: string | null;
  lastError: string | null;
  lastMergeAt: string | null;
  lastMergeSummary: string | null;
}

export interface ReminderInfo {
  id: number;
  babyId: number;
  provider: string;
  chatType: string;
  groupId: number;
  userId: number;
  peerLabel: string;
  label: string;
  dueAt: string;
  status: string;
  createdAt: string;
  sentAt: string | null;
  error: string;
  repeatRule: string;
  sentCount: number;
  updatedAt: string;
}


export interface CheckupFileInfo {
  id: number;
  checkupId: number;
  sha256: string;
  originalName: string;
  mime: string;
  sizeBytes: number;
  createdAt: string;
  sortOrder: number;
}

export interface CheckupRecord {
  id: number;
  babyId: number;
  checkupDate: string;
  title: string;
  checkupType: string;
  recordKind: string;
  hospital: string;
  department: string;
  notes: string;
  createdAt: string;
  updatedAt: string;
  files: CheckupFileInfo[];
}

export interface CheckupFileInput {
  sha256: string;
  originalName: string;
  mime: string;
}

export interface CheckupInput {
  id: number | null;
  checkupDate: string;
  title: string;
  checkupType: string;
  recordKind: string;
  hospital: string;
  department: string;
  notes: string;
  files: CheckupFileInput[];
}

export interface CheckupStagedFile {
  sha256: string;
  originalName: string;
  mime: string;
  sizeBytes: number;
}

export interface CheckupFilePreview {
  dataBase64: string;
  mime: string;
  sizeBytes: number;
  originalName: string;
}

export interface CloudStatus {
  config: CloudConfig;
  keyConfigured: boolean;
  knownHostsConfigured: boolean;
  localRecordCount: number;
  localSize: number;
  localSha256: string | null;
  dirty: boolean;
}

export interface CloudRemoteInfo {
  revision: number;
  savedAt: string | null;
  sha256: string | null;
  size: number;
  device: string | null;
  hasData: boolean;
  recordCount: number | null;
}

export interface CloudTransferInfo {
  uploaded: boolean;
  alreadySynced: boolean;
  revision: number;
  savedAt: string | null;
  localSha256: string;
  size: number;
}

export interface CloudPullInfo {
  revision: number;
  savedAt: string | null;
  recordCount: number;
  localBackupPath: string;
}
