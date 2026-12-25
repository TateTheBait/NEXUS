// Typed wrappers around Tauri commands. Components never call `invoke` directly.
import { invoke } from "@tauri-apps/api/core";
import type {
  ArchiveInfo,
  AutomationPlan,
  AutomationRule,
  AutomationRun,
  ChecksumAlgo,
  ChecksumResult,
  CompareUpdate,
  UnixPermissions,
  WinPermissions,
  SavedSearch,
  EditorList,
  EditSession,
  OpenHow,
  OpenResult,
  HistoryEntry,
  SavedLayout,
  SearchKind,
  SearchUpdate,
  FilePreviewData,
  Bookmark,
  CapabilitySet,
  ConflictAction,
  ConflictPolicy,
  ConnectionProfile,
  ConnectionState,
  ConnectOutcome,
  DeleteReport,
  Entry,
  KnownFolder,
  Listing,
  NexusError,
  ProviderInfo,
  TestReport,
  AnalyzedFile,
  CategoryTotal,
  DuplicateReport,
  FileCategory,
  ScanProgress,
  TreeNode,
  TransferJob,
  TransferKind,
  RenameReport,
  UndoResult,
  UndoState,
  VerifyMode,
  WindowsClipboard,
  Volume,
} from "../types/nexus";

export function toNexusError(err: unknown): NexusError {
  if (err && typeof err === "object" && "kind" in err && "message" in err) {
    return err as NexusError;
  }
  return { kind: "internal", message: "Something went wrong talking to the NEXUS backend.", detail: String(err) };
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (err) {
    throw toNexusError(err);
  }
}

export const api = {
  archiveOpen: (providerId: string, path: string, password?: string) => call<ArchiveInfo>("archive_open", { providerId, path, password }),
  archiveUnlock: (providerId: string, password: string) => call<ArchiveInfo>("archive_unlock", { providerId, password }),
  archiveLock: (providerId: string) => call<ArchiveInfo>("archive_lock", { providerId }),
  archivesList: () => call<ArchiveInfo[]>("archives_list"),
  previewFile: (providerId: string, path: string, sheet?: string) => call<FilePreviewData>("preview_file", { providerId, path, sheet }),
  /** PNG bytes of the Windows icon (empty when there is none). */
  systemIcon: (providerId: string, path: string, isDir: boolean, size: number) => call<ArrayBuffer>("system_icon", { providerId, path, isDir, size }),
  /** Raw bytes of an image file, for thumbnails. */
  readImage: (providerId: string, path: string) => call<ArrayBuffer>("read_image", { providerId, path }),
  transferHistory: (limit?: number) => call<HistoryEntry[]>("transfer_history", { limit }),
  transferHistoryClear: (id?: number) => call<number>("transfer_history_clear", { id }),
  layoutsList: () => call<SavedLayout[]>("layouts_list"),
  layoutGet: (name: string) => call<string>("layout_get", { name }),
  layoutSave: (name: string, data: string) => call<SavedLayout>("layout_save", { name, data }),
  layoutDelete: (name: string) => call<void>("layout_delete", { name }),
  editorsList: () => call<EditorList>("editors_list"),
  editorAdd: (name: string, path: string) => call<EditorList>("editor_add", { name, path }),
  editorRemove: (id: string) => call<EditorList>("editor_remove", { id }),
  editorSetDefault: (id: string | null) => call<void>("editor_set_default", { id }),
  fileOpen: (providerId: string, path: string, how: OpenHow) => call<OpenResult>("file_open", { providerId, path, how }),
  openVscodeWebsite: () => call<void>("open_vscode_website"),
  editSessions: () => call<EditSession[]>("edit_sessions"),
  editUploadNow: (id: number) => call<void>("edit_upload_now", { id }),
  editResolve: (id: number, choice: "overwrite" | "use_server" | "keep_both") => call<void>("edit_resolve", { id, choice }),
  editClose: (id: number) => call<void>("edit_close", { id }),
  searchStart: (providerId: string, path: string, options: { query: string; matchCase: boolean; kind: SearchKind; content?: string; limit?: number }) =>
    call<number>("search_start", { providerId, path, options }),
  savedSearches: () => call<SavedSearch[]>("saved_searches_list"),
  savedSearchAdd: (search: Omit<SavedSearch, "id">) => call<SavedSearch>("saved_search_add", { search }),
  savedSearchDelete: (id: number) => call<void>("saved_search_delete", { id }),
  connectionPromptAnswer: (requestId: number, answers: string[] | null) => call<void>("connection_prompt_answer", { requestId, answers }),
  winPermissions: (providerId: string, path: string) => call<WinPermissions>("win_permissions", { providerId, path }),
  setWinAttributes: (providerId: string, path: string, readonly: boolean | null, hidden: boolean | null) =>
    call<{ readonly: boolean; hidden: boolean }>("set_win_attributes", { providerId, path, readonly, hidden }),
  providerSpace: (providerId: string, path: string) => call<{ totalBytes: number; freeBytes: number } | null>("provider_space", { providerId, path }),
  unixPermissions: (providerId: string, path: string) => call<UnixPermissions | null>("unix_permissions", { providerId, path }),
  setUnixMode: (providerId: string, path: string, mode: number) => call<UnixPermissions>("set_unix_mode", { providerId, path, mode }),
  watchStart: (providerId: string, path: string) => call<{ id: number; mode: "notify" | "poll" | "none" }>("watch_start", { providerId, path }),
  watchStop: (id: number) => call<void>("watch_stop", { id }),
  compareStart: (leftProvider: string, leftPath: string, rightProvider: string, rightPath: string, options: { content: boolean }) =>
    call<number>("compare_start", { leftProvider, leftPath, rightProvider, rightPath, options }),
  compareUpdate: (id: number, from: number) => call<CompareUpdate>("compare_update", { id, from }),
  compareCancel: (id: number) => call<void>("compare_cancel", { id }),
  compareClose: (id: number) => call<void>("compare_close", { id }),
  searchUpdate: (id: number, from: number) => call<SearchUpdate>("search_update", { id, from }),
  searchCancel: (id: number) => call<void>("search_cancel", { id }),
  searchClose: (id: number) => call<void>("search_close", { id }),
  searchForget: (id: number, paths: string[]) => call<void>("search_forget", { id, paths }),
  analyzerStart: (providerId: string, path: string) => call<number>("analyzer_start", { providerId, path }),
  analyzerProgress: (id: number) => call<ScanProgress>("analyzer_progress", { id }),
  analyzerCancel: (id: number) => call<void>("analyzer_cancel", { id }),
  analyzerClose: (id: number) => call<void>("analyzer_close", { id }),
  analyzerTree: (id: number, node: number, depth: number, maxChildren: number) => call<TreeNode>("analyzer_tree", { id, node, depth, maxChildren }),
  analyzerLargest: (id: number, limit: number, category: FileCategory | null) => call<AnalyzedFile[]>("analyzer_largest", { id, limit, category }),
  analyzerCategories: (id: number) => call<CategoryTotal[]>("analyzer_categories", { id }),
  analyzerDuplicatesStart: (id: number, minSize: number) => call<void>("analyzer_duplicates_start", { id, minSize }),
  analyzerDuplicatesCancel: (id: number) => call<void>("analyzer_duplicates_cancel", { id }),
  analyzerDuplicates: (id: number) => call<DuplicateReport>("analyzer_duplicates", { id }),
  analyzerForget: (id: number, paths: string[]) => call<number>("analyzer_forget", { id, paths }),
  analyzerRenamed: (id: number, path: string, newName: string) => call<void>("analyzer_renamed", { id, path, newName }),
  listProviders: () => call<ProviderInfo[]>("list_providers"),
  listVolumes: () => call<Volume[]>("list_volumes"),
  knownFolders: () => call<KnownFolder[]>("known_folders"),
  listDirectory: (providerId: string, path: string) => call<Listing>("list_directory", { providerId, path }),
  statEntry: (providerId: string, path: string) => call<Entry>("stat_entry", { providerId, path }),
  getCapabilities: (providerId: string, path: string) => call<CapabilitySet>("get_capabilities", { providerId, path }),
  openWithSystem: (providerId: string, path: string) => call<void>("open_with_system", { providerId, path }),
  revealInExplorer: (path: string) => call<void>("reveal_in_explorer", { path }),
  checksumFile: (providerId: string, path: string, algos: ChecksumAlgo[], token: string) => call<ChecksumResult>("checksum_file", { providerId, path, algos, token }),
  checksumCancel: (token: string) => call<void>("checksum_cancel", { token }),
  automationList: () => call<AutomationRule[]>("automation_list"),
  automationSave: (rule: AutomationRule) => call<AutomationRule>("automation_save", { rule }),
  automationDelete: (id: number) => call<void>("automation_delete", { id }),
  automationPreview: (rule: AutomationRule) => call<AutomationPlan>("automation_preview", { rule }),
  automationRun: (id: number) => call<AutomationRun>("automation_run", { id }),
  updateCheck: () => call<{ current: string; newer: string | null }>("update_check"),
  updateOpenPage: () => call<void>("update_open_page"),
  appInfo: () => call<{ version: string; dataDir: string | null; database: string | null }>("app_info"),

  createFolder: (providerId: string, parent: string, name: string) => call<Entry>("create_folder", { providerId, parent, name }),
  renameEntry: (providerId: string, path: string, newName: string) => call<Entry>("rename_entry", { providerId, path, newName }),
  /** Rename items of one folder. Refused as a whole if a new name can't be used. */
  renameMany: (providerId: string, items: { path: string; name: string }[]) => call<RenameReport>("rename_many", { providerId, items }),
  deleteEntries: (providerId: string, paths: string[], permanent: boolean) => call<DeleteReport>("delete_entries", { providerId, paths, permanent }),

  transferStart: (kind: TransferKind, providerId: string, sources: string[], destinationProviderId: string, destination: string, policy: ConflictPolicy = "ask") =>
    call<number>("transfer_start", { kind, providerId, sources, destinationProviderId, destination, policy }),
  transferList: () => call<TransferJob[]>("transfer_list"),
  transferCancel: (id: number) => call<void>("transfer_cancel", { id }),
  transferPause: (id: number, paused: boolean) => call<void>("transfer_pause", { id, paused }),
  transferResolveConflict: (id: number, action: ConflictAction, applyToRemaining: boolean) =>
    call<void>("transfer_resolve_conflict", { id, action, applyToRemaining }),
  transferRetry: (id: number) => call<number>("transfer_retry", { id }),
  /** Move a waiting transfer in the queue: -1 is one place earlier. */
  transferReorder: (id: number, by: number) => call<void>("transfer_reorder", { id, by }),
  /** Bytes per second for all transfers together, 0 for no limit. */
  transferSpeedLimit: () => call<number>("transfer_speed_limit"),
  transferSetSpeedLimit: (bytesPerSec: number) => call<void>("transfer_set_speed_limit", { bytesPerSec }),
  transferClearFinished: () => call<void>("transfer_clear_finished"),
  clipboardWriteFiles: (paths: string[], cut: boolean) => call<number>("clipboard_write_files", { paths, cut }),
  clipboardReadFiles: () => call<WindowsClipboard>("clipboard_read_files"),
  clipboardClear: (sequence: number) => call<void>("clipboard_clear", { sequence }),
  /** Drag files to any program; ends when they are dropped or it is cancelled. */
  dragOut: (paths: string[]) => call<void>("drag_out", { paths }),
  droppedFiles: (id: string) => call<{ paths: string[]; withoutPath: number }>("dropped_files", { id }),
  undoState: () => call<UndoState>("undo_state"),
  undoLast: (id: number) => call<UndoResult>("undo_last", { id }),
  redoLast: (id: number) => call<UndoResult>("redo_last", { id }),
  transferVerifyMode: () => call<VerifyMode>("transfer_verify_mode"),
  transferSetVerifyMode: (mode: VerifyMode) => call<void>("transfer_set_verify_mode", { mode }),

  bookmarksList: () => call<Bookmark[]>("bookmarks_list"),
  bookmarkAdd: (providerId: string, path: string, label: string) => call<Bookmark>("bookmark_add", { providerId, path, label }),
  bookmarkRemove: (id: number) => call<void>("bookmark_remove", { id }),
  bookmarkRename: (id: number, label: string) => call<void>("bookmark_rename", { id, label }),
  bookmarkMove: (id: number, index: number) => call<void>("bookmark_move", { id, index }),
  bookmarksRestoreDefaults: () => call<number>("bookmarks_restore_defaults"),
  storageStatus: () => call<{ persistent: boolean }>("storage_status"),

  // Secrets are passed straight to the backend, which keeps them only in
  // memory or in Windows Credential Manager. Never log these arguments.
  connectionsList: () => call<ConnectionState[]>("connections_list"),
  connectionSave: (profile: ConnectionProfile, secret: string | null) => call<ConnectionProfile>("connection_save", { profile, secret }),
  connectionDelete: (id: number) => call<void>("connection_delete", { id }),
  connectionTest: (profile: ConnectionProfile, secret: string | null) => call<TestReport>("connection_test", { profile, secret }),
  connectionConnect: (id: number, secret: string | null, remember: boolean) => call<ConnectOutcome>("connection_connect", { id, secret, remember }),
  /** Cloud services this build can sign in to. */
  cloudServices: () => call<string[]>("cloud_services"),
  /** Opens the user's browser and waits until they have signed in there. */
  connectionSignIn: (id: number) => call<ConnectOutcome>("connection_sign_in", { id }),
  connectionSignInCancel: (id: number) => call<void>("connection_sign_in_cancel", { id }),
  connectionDisconnect: (id: number) => call<void>("connection_disconnect", { id }),
  hostKeyTrust: (host: string, port: number, fingerprint: string) => call<void>("host_key_trust", { host, port, fingerprint }),
  hostKeyForget: (host: string, port: number) => call<number>("host_key_forget", { host, port }),
};
