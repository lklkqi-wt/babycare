import { invoke } from "@tauri-apps/api/core";
import type {
  AppInfo,
  Baby,
  BotConfig,
  BotOverview,
  BotStatus,
  CareRecord,
  CheckupInput,
  CheckupRecord,
  CheckupStagedFile,
  CheckupFilePreview,
  CloudPullInfo,
  CloudRemoteInfo,
  CloudStatus,
  CloudTransferInfo,
  DailyPoint,
  DayData,
  DiaryExportResult,
  DiaryImportPreview,
  DiaryImportResult,
  PendingCodeInfo,
  RecordInput,
  ReminderInfo,
  StorageMode,
} from "../types";

export function errorMessage(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  return "操作没有成功，请稍后再试。";
}

export const api = {
  getBaby: () => invoke<Baby | null>("get_baby"),
  createBaby: (name: string, birthday: string, gender: string) =>
    invoke<Baby>("create_baby", { name, birthday, gender }),
  updateBaby: (id: number, name: string, birthday: string, gender: string) =>
    invoke<Baby>("update_baby", { id, name, birthday, gender }),

  getDay: (date: string) => invoke<DayData>("get_day", { date }),
  getDailySeries: (startDate: string, endDate: string) =>
    invoke<DailyPoint[]>("get_daily_series", { startDate, endDate }),
  getGrowthRecords: () => invoke<CareRecord[]>("get_growth_records"),
  getLastFeeding: () => invoke<CareRecord | null>("get_last_feeding"),
  listRecords: (filters: { kind?: string | null; startDate?: string | null; endDate?: string | null; search?: string | null }) =>
    invoke<CareRecord[]>("list_records", {
      kind: filters.kind ?? null,
      startDate: filters.startDate ?? null,
      endDate: filters.endDate ?? null,
      search: filters.search ?? null,
    }),
  saveRecord: (input: RecordInput) => invoke<CareRecord>("save_record", { input }),
  deleteRecord: (id: number) => invoke<void>("delete_record", { id }),

  getAppInfo: () => invoke<AppInfo>("get_app_info"),
  seedDemoData: () => invoke<Baby>("seed_demo_data"),
  clearAllData: () => invoke<void>("clear_all_data"),

  getBotOverview: () => invoke<BotOverview>("get_bot_overview"),
  saveBotConfig: (config: BotConfig) => invoke<BotStatus>("save_bot_config", { config }),
  generateBindCode: () => invoke<PendingCodeInfo>("generate_bind_code"),
  removeBotBinding: (id: number) => invoke<void>("remove_bot_binding", { id }),

  listCheckups: () => invoke<CheckupRecord[]>("list_checkups"),
  saveCheckup: (input: CheckupInput) => invoke<CheckupRecord>("save_checkup", { input }),
  deleteCheckup: (id: number) => invoke<void>("delete_checkup", { id }),
  importCheckupFile: (path: string) => invoke<CheckupStagedFile>("import_checkup_file", { path }),
  readCheckupFile: (sha256: string) => invoke<CheckupFilePreview>("read_checkup_file", { sha256 }),
  exportCheckupFile: (sha256: string, destination: string) => invoke<void>("export_checkup_file", { sha256, destination }),
  exportCheckupsZip: (destination: string) => invoke<[number, number]>("export_checkups_zip", { destination }),
  listReminders: () => invoke<ReminderInfo[]>("list_reminders"),
  cancelReminder: (id: number) => invoke<boolean>("cancel_reminder", { id }),
  snoozeReminder: (id: number, minutes: number) => invoke<boolean>("snooze_reminder", { id, minutes }),

  previewDiaryImport: (path: string) => invoke<DiaryImportPreview>("preview_diary_import", { path }),
  importDiaryFile: (path: string, mode: "merge" | "replace") =>
    invoke<DiaryImportResult>("import_diary_file", { path, mode }),
  exportDiaryFile: (path: string) => invoke<DiaryExportResult>("export_diary_file", { path }),

  getCloudStatus: () => invoke<CloudStatus>("get_cloud_status"),
  saveCloudConnection: (host: string, port: number, user: string) =>
    invoke<CloudStatus>("save_cloud_connection", { host, port, user }),
  setCloudMode: (mode: StorageMode) => invoke<CloudStatus>("set_cloud_mode", { mode }),
  testCloudConnection: () => invoke<CloudRemoteInfo>("test_cloud_connection"),
  cloudUpload: (force = false) => invoke<CloudTransferInfo>("cloud_upload_now", { force }),
  cloudDownload: () => invoke<CloudPullInfo>("cloud_download_now"),
};

/** Generate a random access token locally in the webview (Web Crypto). */
export function makeAccessToken(length = 32): string {
  const alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
  const values = new Uint32Array(length);
  crypto.getRandomValues(values);
  return Array.from(values, (value) => alphabet[value % alphabet.length]).join("");
}

export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    try {
      const area = document.createElement("textarea");
      area.value = text;
      area.style.position = "fixed";
      area.style.opacity = "0";
      document.body.appendChild(area);
      area.select();
      const ok = document.execCommand("copy");
      area.remove();
      return ok;
    } catch {
      return false;
    }
  }
}
