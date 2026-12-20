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
  | "metadata_modification";

export type Support =
  | { level: "native" }
  | { level: "managed"; note: string }
  | { level: "planned"; note: string }
  | { level: "unsupported"; reason: string };

export type CapabilitySet = Record<Capability, Support>;

export function isContainer(e: Entry): boolean {
  return e.kind === "directory" || (e.kind === "link" && e.linkTargetKind === "directory");
}
