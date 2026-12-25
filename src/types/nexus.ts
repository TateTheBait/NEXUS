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
  | "connection_failed"
  | "authentication_failed"
  | "host_key_rejected"
  | "not_connected"
  | "io"
  | "cancelled"
  | "password_required"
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
  /** Cloud placeholder (OneDrive etc.); reading it would download it. */
  onlineOnly?: boolean;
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

/** "remove" undoes a copy; only the undo list starts it. */
export type TransferKind = "copy" | "move" | "compress" | "remove";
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

/** Files on the Windows clipboard, put there by any program. */
export interface WindowsClipboard {
  /** Changes whenever any program changes the clipboard. */
  sequence: number;
  files: { paths: string[]; cut: boolean } | null;
}

/** When a copy is read back and compared with its source, on top of the size check. */
export type VerifyMode = "size" | "moves" | "always";

export interface RenameReport {
  renamed: { from: string; to: string }[];
  failed: { path: string; message: string }[];
}

/** An action that can be undone or redone. */
export interface UndoInfo {
  id: number;
  /** Follows "Undo" or "Redo": `rename of "a.txt"`. */
  label: string;
  /** What can't be brought back afterwards; confirm first. */
  note: string | null;
}

/** What Ctrl+Z and Ctrl+Y would do. */
export interface UndoState {
  undo: UndoInfo | null;
  redo: UndoInfo | null;
}

export interface UndoResult {
  label: string;
  /** Moves and copies are undone by this transfer. */
  jobId: number | null;
  folders: { providerId: string; path: string }[];
  /** It was done, but not for every item. */
  problem: string | null;
}

export interface TransferJob {
  id: number;
  kind: TransferKind;
  /** It undoes an earlier transfer. */
  undo: boolean;
  providerId: string;
  destinationProviderId: string;
  sources: string[];
  destination: string;
  policy: ConflictPolicy;
  status: JobStatus;
  totalBytes: number;
  doneBytes: number;
  totalFiles: number;
  doneFiles: number;
  verifiedFiles: number;
  /** Of those, files read back and compared by contents. */
  readBackFiles: number;
  /** The current file is written and is being read back. */
  checking: boolean;
  skippedFiles: number;
  /** Files continued from a partial copy an earlier attempt left. */
  resumedFiles: number;
  current: string | null;
  bytesPerSec: number;
  errors: ItemIssue[];
  warnings: ItemIssue[];
  conflict: Conflict | null;
  message: string | null;
  /** Place in the queue while it waits for its turn, from 1. */
  queuePlace: number | null;
  /** Retry does only these failed items again; 0 = the whole transfer. */
  retryItems: number;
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

// ---- Connections (SFTP) ----

export type AuthMethod = "password" | "private_key" | "windows" | "agent";
/** `ftps` is encrypted, `ftp` is not; both use the provider id `ftp:<id>`. */
export type Protocol = "sftp" | "smb" | "webdav" | "ftps" | "ftp" | "s3" | "onedrive";

/** A saved connection. Never contains a password or passphrase. */
export interface ConnectionProfile {
  id: number;
  protocol: Protocol;
  name: string;
  host: string;
  port: number;
  username: string;
  auth: AuthMethod;
  keyPath: string | null;
  startPath: string | null;
  /** The password / passphrase is kept in Windows Credential Manager. */
  rememberSecret: boolean;
  lastConnectedAt?: number | null;
}

export type ConnStatus = "disconnected" | "connecting" | "connected" | "reconnecting" | "auth_required" | "error" | "unavailable";

export interface ConnectionState extends ConnectionProfile {
  providerId: string;
  connected: boolean;
  hasSavedSecret: boolean;
  status: ConnStatus;
  /** Why it is in this state (error message or progress); never a secret. */
  statusDetail: string | null;
}

export interface HostKeyInfo {
  host: string;
  port: number;
  algorithm: string;
  /** "SHA256:…", the format `ssh-keygen -l` prints. */
  fingerprint: string;
  previousFingerprint: string | null;
}

export type ConnectOutcome =
  | { status: "connected"; providerId: string; home: string; startPath: string }
  | { status: "host_key_unknown"; key: HostKeyInfo }
  | { status: "host_key_changed"; key: HostKeyInfo; error: NexusError }
  | { status: "needs_secret"; what: "password" | "passphrase" | "secret access key" | "browser sign-in"; rejected: boolean };

export interface TestStep {
  name: string;
  ok: boolean;
  detail: string;
  millis: number;
}

export interface TestReport {
  ok: boolean;
  steps: TestStep[];
  outcome: ConnectOutcome | null;
  error: NexusError | null;
}

export const isRemote = (providerId: string) => providerId !== "local";
export const connectionIdOf = (providerId: string): number | null => {
  const m = /^(?:sftp|smb|webdav|ftp|s3|onedrive):(\d+)$/.exec(providerId);
  return m ? Number(m[1]) : null;
};
/** Has a recycle bin of its own, on its website. Ctrl+Z can't restore from there. */
export const hasCloudBin = (providerId: string) => providerId.startsWith("onedrive:");
/** Providers whose paths are ordinary Windows paths (drive or \\server\share). */
export const usesWindowsPaths = (providerId: string) => providerId === "local" || providerId.startsWith("smb:");

// ---- Storage analyzer ----

export type ScanStatus = "scanning" | "completed" | "cancelled" | "failed";
export type FileCategory = "video" | "images" | "audio" | "documents" | "archives" | "code" | "programs" | "disk_images" | "other";

export interface ScanProgress {
  id: number;
  providerId: string;
  root: string;
  status: ScanStatus;
  files: number;
  dirs: number;
  bytes: number;
  linksSkipped: number;
  issueCount: number;
  issues: { path: string; message: string }[];
  current: string | null;
  elapsedMs: number;
  error: NexusError | null;
}

export interface TreeNode {
  id: number;
  name: string;
  path: string;
  size: number;
  files: number;
  dirs: number;
  isDir: boolean;
  isLink: boolean;
  unreadable: boolean;
  category?: FileCategory;
  children?: TreeNode[];
  rest?: { count: number; size: number };
}

export interface AnalyzedFile {
  id: number;
  path: string;
  name: string;
  size: number;
  modified: number | null;
  category: FileCategory;
  remoteOnly: boolean;
}

export interface CategoryTotal {
  category: FileCategory;
  files: number;
  bytes: number;
}

export type DupStatus = "not_started" | "running" | "completed" | "cancelled";
export interface DuplicateReport {
  status: DupStatus;
  minSize: number;
  candidateFiles: number;
  hashedBytes: number;
  totalBytes: number;
  skippedRemoteOnly: number;
  unreadable: number;
  groups: { size: number; hash: string; paths: string[] }[];
  reclaimableBytes: number;
}

/** An opened archive (ZIP, RAR, 7z, TAR…), browsed as a read-only provider `archive:<n>`. */
export interface ArchiveInfo {
  providerId: string;
  name: string;
  /** Display label: "ZIP", "RAR", "7z", "TAR.GZ"… */
  format: string;
  containerProviderId: string;
  archivePath: string;
  files: number;
  totalSize: number;
  /** Null when the format doesn't report compressed sizes. */
  compressedSize: number | null;
  /** The first extraction unpacks the archive to a temporary folder. */
  unpacksToTemp: boolean;
  /** Entries NEXUS refused to expose (unsafe names, links, duplicates). */
  skippedCount: number;
  /** Files that need the archive's password. */
  encryptedFiles: number;
  /** A password has been entered (kept in memory by the backend, never sent back). */
  passwordSet: boolean;
  skipped: string[];
}

export const isArchiveProvider = (providerId: string) => providerId.startsWith("archive:");
const ARCHIVE_NAME = /\.(zip|rar|7z|tar|tgz|tbz2?|txz|tzst|gz|bz2|xz|zst)$/i;
/** Files NEXUS can open as a folder. */
export const isOpenableArchive = (providerId: string, e: { kind: string; name: string }) =>
  e.kind === "file" && ARCHIVE_NAME.test(e.name) && (providerId === "local" || providerId.startsWith("smb:"));

/** A bounded, read-only file preview. */
export type FilePreviewData =
  | { kind: "text"; text: string; truncated: boolean; format: "json" | "markdown" | "code" | "plain" | "document" }
  | { kind: "table"; sheets: string[]; sheet: string; rows: string[][]; truncated: boolean }
  | { kind: "image"; mime: string; data: string }
  | { kind: "media"; media: "pdf" | "video" | "audio"; mime: string; url: string }
  | { kind: "unsupported"; reason: string };

// ---- Search ----

export type SearchKind = "all" | "files" | "folders";

export interface SearchHit {
  path: string;
  name: string;
  isDir: boolean;
  isLink: boolean;
  size: number | null;
  modified: number | null;
  /** Content search: first matching line, that line, number of matching lines. */
  line?: number;
  snippet?: string;
  matches?: number;
}

export interface SearchUpdate {
  id: number;
  status: "running" | "completed" | "limited" | "cancelled" | "failed";
  folders: number;
  items: number;
  unreadable: number;
  filesRead: number;
  filesSkipped: number;
  current: string | null;
  elapsedMs: number;
  error: NexusError | null;
  total: number;
  /** New results since the requested index. */
  hits: SearchHit[];
}

// ---- Transfer history and saved layouts ----

export interface HistoryEntry {
  id: number;
  kind: TransferKind;
  providerId: string;
  sources: string[];
  destinationProviderId: string;
  destination: string;
  status: JobStatus;
  totalBytes: number;
  doneBytes: number;
  totalFiles: number;
  doneFiles: number;
  verifiedFiles: number;
  skippedFiles: number;
  errorCount: number;
  issues: { path: string; message: string; warning: boolean }[];
  message: string | null;
  createdAt: number;
  finishedAt: number;
}

export interface SavedLayout {
  name: string;
  updatedAt: number;
}

// ---- Opening files in other apps / remote editing ----

export interface Editor {
  id: string;
  name: string;
  path: string;
  codeEditor: boolean;
}

export interface EditorList {
  editors: Editor[];
  defaultEditor: string | null;
}

export type OpenHow = { kind: "default" } | { kind: "editor"; id: string } | { kind: "choose" };

export type EditStatus = "synced" | "uploading" | "conflict" | "error" | "unsent" | "read_only";

export interface EditSession {
  id: number;
  providerId: string;
  remotePath: string;
  localPath: string;
  status: EditStatus;
  uploads: number;
  lastUpload: number | null;
  message: string | null;
  pending: boolean;
}

export interface OpenResult {
  mode: "direct" | "synced" | "read_only";
  session: EditSession | null;
}

export interface SavedSearch {
  id: number;
  name: string;
  providerId: string;
  path: string;
  query: string;
  content: string | null;
  matchCase: boolean;
  kind: SearchKind;
}

export type ChecksumAlgo = "md5" | "sha1" | "sha256" | "sha512";
export interface ChecksumResult {
  size: number;
  sums: { algo: ChecksumAlgo; hex: string }[];
}

export interface AutomationRule {
  /** 0 for a rule not saved yet. */
  id: number;
  name: string;
  enabled: boolean;
  sourceProvider: string;
  sourcePath: string;
  /** Words or a wildcard pattern, as in name search. */
  pattern: string;
  matchCase: boolean;
  minAgeMinutes: number;
  action: "copy" | "move" | "sync";
  destProvider: string;
  destPath: string;
  /** Never "replace": a rule only skips or keeps both. */
  /** keep_both: copy/move only; replace_older: sync only. */
  conflict: "skip" | "keep_both" | "replace_older";
  /** 0 = only by hand. */
  intervalMinutes: number;
  lastRun?: number | null;
  lastResult?: string | null;
}

export interface AutomationPlan {
  files: { path: string; name: string; size: number }[];
  tooRecent: number;
  partial: number;
  truncated: boolean;
  /** Sync: how many of `files` replace an older copy. */
  replaces?: number;
  /** Sync: files that differ but are left alone. */
  conflicts?: number;
}

export interface AutomationRun {
  jobId: number | null;
  files: number;
  message: string;
}

// ---- Folder comparison ----

export type Diff = "same" | "left_only" | "right_only" | "left_newer" | "right_newer" | "different" | "kind_mismatch" | "skipped";

export interface CompareSide {
  isDir: boolean;
  size: number | null;
  modified: number | null;
}

export interface CompareRow {
  /** Relative path, "/"-separated. */
  rel: string;
  diff: Diff;
  left: CompareSide | null;
  right: CompareSide | null;
  note: string | null;
}

export interface CompareUpdate {
  id: number;
  status: "running" | "done" | "cancelled" | "failed";
  folders: number;
  files: number;
  bytesCompared: number;
  unreadable: string[];
  current: string | null;
  elapsedMs: number;
  error: NexusError | null;
  total: number;
  rows: CompareRow[];
}

export interface UnixPermissions {
  /** Permission bits (0o7777). */
  mode: number;
  uid: number | null;
  gid: number | null;
  user: string | null;
  group: string | null;
}

export interface WinPermissions {
  owner: string | null;
  entries: { account: string; allow: boolean; rights: string; inherited: boolean }[];
  /** No DACL: everyone has full access. */
  unrestricted: boolean;
}
