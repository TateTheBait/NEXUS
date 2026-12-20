// Typed wrappers around Tauri commands. Components never call `invoke` directly.
import { invoke } from "@tauri-apps/api/core";
import type {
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
  TransferJob,
  TransferKind,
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
  listProviders: () => call<ProviderInfo[]>("list_providers"),
  listVolumes: () => call<Volume[]>("list_volumes"),
  knownFolders: () => call<KnownFolder[]>("known_folders"),
  listDirectory: (providerId: string, path: string) => call<Listing>("list_directory", { providerId, path }),
  statEntry: (providerId: string, path: string) => call<Entry>("stat_entry", { providerId, path }),
  getCapabilities: (providerId: string, path: string) => call<CapabilitySet>("get_capabilities", { providerId, path }),
  openWithSystem: (providerId: string, path: string) => call<void>("open_with_system", { providerId, path }),
  revealInExplorer: (path: string) => call<void>("reveal_in_explorer", { path }),

  createFolder: (providerId: string, parent: string, name: string) => call<Entry>("create_folder", { providerId, parent, name }),
  renameEntry: (providerId: string, path: string, newName: string) => call<Entry>("rename_entry", { providerId, path, newName }),
  deleteEntries: (providerId: string, paths: string[], permanent: boolean) => call<DeleteReport>("delete_entries", { providerId, paths, permanent }),

  transferStart: (kind: TransferKind, providerId: string, sources: string[], destinationProviderId: string, destination: string, policy: ConflictPolicy = "ask") =>
    call<number>("transfer_start", { kind, providerId, sources, destinationProviderId, destination, policy }),
  transferList: () => call<TransferJob[]>("transfer_list"),
  transferCancel: (id: number) => call<void>("transfer_cancel", { id }),
  transferPause: (id: number, paused: boolean) => call<void>("transfer_pause", { id, paused }),
  transferResolveConflict: (id: number, action: ConflictAction, applyToRemaining: boolean) =>
    call<void>("transfer_resolve_conflict", { id, action, applyToRemaining }),
  transferRetry: (id: number) => call<number>("transfer_retry", { id }),
  transferClearFinished: () => call<void>("transfer_clear_finished"),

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
  connectionDisconnect: (id: number) => call<void>("connection_disconnect", { id }),
  hostKeyTrust: (host: string, port: number, fingerprint: string) => call<void>("host_key_trust", { host, port, fingerprint }),
  hostKeyForget: (host: string, port: number) => call<number>("host_key_forget", { host, port }),
};
