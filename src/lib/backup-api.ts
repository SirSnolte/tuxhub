// Calls and types of the backup (src-tauri/src/backup/commands.rs).
import { invoke } from "@tauri-apps/api/core";
import { errorKey, type Choice, type Plan } from "./backup-model";
import { tCode } from "./i18n.svelte";

export type BackupError = { code: string; message: string };

/** A group of a new backup, as the hub describes it. */
export type PlanGroup = {
  id: string;
  label: Record<string, string>;
  description?: Record<string, string>;
  method: "live" | "paths" | "socket-settings";
  portable: boolean;
  default: boolean;
  files: number;
  bytes: number;
  error?: string;
};

export type PlanItem = {
  key: string;
  kind: "hub" | "tool" | "app";
  name: string;
  version?: string;
  groups: PlanGroup[];
  error?: string;
};

export type PreviewGroup = {
  id: string;
  label: string;
  description: string;
  method: string;
  files: number;
  bytes: number;
  selected: boolean;
  disabled?: string;
  badges: string[];
};

export type PreviewItem = {
  key: string;
  kind: "hub" | "tool" | "app";
  name: string;
  version?: string;
  plan: Plan;
  selected: boolean;
  disabled?: string;
  badges: string[];
  groups: PreviewGroup[];
  search: string;
};

export type Preview = {
  file: string;
  created: string;
  source_os: string;
  source_host: string;
  hub: string;
  items: PreviewItem[];
};

export type TaskState =
  | { state: "waiting" | "installing" | "writing" | "done" | "needs-close" }
  | { state: "skipped"; reason: string }
  | { state: "failed"; message: string };

export type Task = {
  key: string;
  name: string;
  kind: "hub-settings" | "install" | "settings" | "sidebar";
  notes: string[];
} & TaskState;

export type Created = { path: string; bytes: number; warnings: boolean };

export type RunStatus = {
  time: string;
  outcome: "ok" | "warnings" | "error";
  file?: string;
  bytes: number;
  code?: string;
  automatic: boolean;
};

export type Frequency = "off" | "daily" | "weekly";

export type BackupStatus = {
  last: RunStatus | null;
  next: string | null;
  folder: string | null;
  folder_available: boolean;
  password_set: boolean;
  keyring: boolean;
  frequency: Frequency;
  running: boolean;
};

export type BackupSettings = {
  folder: string | null;
  frequency: Frequency;
  time: string;
  weekday: number;
  custom: Record<string, string[]>;
};

export type AddedFolder = { pattern: string; files: number; bytes: number };

export const backupApi = {
  planCreate: (locale: string) => invoke<PlanItem[]>("backup_plan_create", { locale }),
  create: (locale: string, selection: Choice | null, password: string | null) =>
    invoke<Created>("backup_create", { locale, selection, password }),
  checkFile: (path: string) => invoke<boolean>("backup_check_file", { path }),
  open: (path: string, password: string, locale: string) => invoke<Preview>("backup_open", { path, password, locale }),
  close: () => invoke<void>("backup_close"),
  find: (query: string) => invoke<[string, string][]>("backup_find", { query }),
  restore: (selection: Choice, found: Record<string, string>, locale: string) =>
    invoke<Task[]>("backup_restore", { selection, found, locale }),
  retry: (skipSettings: string[]) => invoke<Task[]>("backup_restore_retry", { skipSettings }),
  cancel: () => invoke<void>("backup_restore_cancel"),
  tasks: () => invoke<Task[]>("backup_restore_tasks"),
  status: () => invoke<BackupStatus>("backup_status"),
  settings: () => invoke<BackupSettings>("backup_settings_get"),
  setSettings: (settings: BackupSettings) => invoke<void>("backup_settings_set", { settings }),
  setPassword: (password: string, repeated: string) => invoke<void>("backup_password_set", { password, repeated }),
  addFolder: (key: string, path: string) => invoke<AddedFolder>("backup_folder_add", { key, path }),
  removeFolder: (key: string, pattern: string) => invoke<void>("backup_folder_remove", { key, pattern }),
  firstRun: () => invoke<boolean>("backup_first_run"),
  firstRunDone: () => invoke<void>("backup_first_run_done"),
};

/** Text of a backup error in the user's language. */
export function backupErr(e: unknown): string {
  const message = (e as { message?: unknown } | null)?.message;
  const text = typeof message === "string" ? message : typeof e === "string" ? e : String(e);
  const key = errorKey(e);
  return key ? tCode(key, text, { message: text }) : text;
}
