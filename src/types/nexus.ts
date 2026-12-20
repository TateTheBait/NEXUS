// Types mirroring the Rust backend (src-tauri/src). Keep in sync.

export type ErrorKind =
  | "not_found"
  | "permission_denied"
  | "already_exists"
  | "invalid_path"
  | "path_traversal"
  | "unsupported"
  | "unavailable"
  | "timeout"
  | "unknown_provider"
  | "io"
  | "internal";

export interface NexusError {
  kind: ErrorKind;
  message: string;
  detail?: string;
  operation?: string;
  provider?: string;
  hint?: string;
}

export type ProviderKind = "local" | "smb" | "sftp" | "ftp" | "web_dav" | "cloud" | "object_storage" | "archive";

export interface ProviderInfo {
  id: string;
  kind: ProviderKind;
  displayName: string;
}

export type EntryKind = "file" | "directory" | "link" | "other";

export interface Entry {
  name: string;
  path: string;
  kind: EntryKind;
  linkTargetKind?: EntryKind | null;
  size: number | null;
  modified: number | null;
  created: number | null;
  extension: string | null;
  hidden: boolean;
  system: boolean;
  readonly: boolean;
}

export interface Listing {
  providerId: string;
  path: string;
  parent: string | null;
  entries: Entry[];
  skipped: number;
}

export type DriveType = "fixed" | "removable" | "network" | "optical" | "ram_disk" | "unknown";
export type VolumeStatus = "ready" | "no_media" | "unresponsive";

export interface Volume {
  root: string;
  label: string | null;
  filesystem: string | null;
  driveType: DriveType;
  status: VolumeStatus;
  totalBytes: number | null;
  freeBytes: number | null;
  readOnly: boolean;
  remotePath: string | null;
  limitations: string[];
}

export interface KnownFolder {
  id: string;
  label: string;
  path: string;
}

export type Capability =
  | "list_directory"
  | "metadata_retrieval"
  | "create_directory"
  | "read_file"
  | "write_file"
  | "upload"
  | "download"
  | "copy"
  | "move"
  | "rename"
  | "delete"
  | "search"
  | "recursive_scan"
  | "file_preview"
  | "file_watching"
  | "permissions"
  | "symbolic_links"
  | "checksums"
  | "version_history"
  | "quota_information"
  | "server_side_copy"
  | "atomic_operations"
  | "metadata_modification"
  | "resumable_transfers";

export type Support =
  | { level: "native" }
  | { level: "managed"; note: string }
  | { level: "planned"; note: string }
  | { level: "unsupported"; reason: string };

export type CapabilitySet = Record<Capability, Support>;

export function isContainer(e: Entry): boolean {
  return e.kind === "directory" || (e.kind === "link" && e.linkTargetKind === "directory");
}

export const isAvailable = (s: Support | undefined) => !!s && (s.level === "native" || s.level === "managed");

// ---- File operations / transfers ----

export interface DeleteReport {
  deleted: string[];
  failed: { path: string; message: string }[];
  recycled: boolean;
}

export type TransferKind = "copy" | "move";
export type ConflictPolicy = "ask" | "skip" | "replace" | "keep_both";
export type ConflictAction = "skip" | "replace" | "keep_both" | "cancel";
export type JobStatus =
  | "queued"
  | "planning"
  | "running"
  | "paused"
  | "awaiting_conflict"
  | "completed"
  | "completed_with_errors"
  | "failed"
  | "cancelled";

export const isFinished = (s: JobStatus) => s === "completed" || s === "completed_with_errors" || s === "failed" || s === "cancelled";

export interface Conflict {
  source: string;
  destination: string;
  sourceSize: number | null;
  destinationSize: number | null;
  sourceModified: number | null;
  destinationModified: number | null;
  index: number;
}

export interface ItemIssue {
  path: string;
  message: string;
}

export interface TransferJob {
  id: number;
  kind: TransferKind;
  providerId: string;
  sources: string[];
  destination: string;
  policy: ConflictPolicy;
  status: JobStatus;
  totalBytes: number;
  doneBytes: number;
  totalFiles: number;
  doneFiles: number;
  verifiedFiles: number;
  skippedFiles: number;
  current: string | null;
  bytesPerSec: number;
  errors: ItemIssue[];
  warnings: ItemIssue[];
  conflict: Conflict | null;
  message: string | null;
  createdAt: number;
  finishedAt: number | null;
}

// ---- Bookmarks ----

export interface Bookmark {
  id: number;
  providerId: string;
  path: string;
  label: string;
  position: number;
  defaultId: string | null;
}
