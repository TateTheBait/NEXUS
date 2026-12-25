// Cloud drives that are signed in to in the browser: what they are called, and where
// deleted items go. Everything else about them is in the backend.

export interface Cloud {
  label: string;
  /** Whose sign-in page it is. */
  company: string;
  accounts: string;
  /** Where deleted items go, as in "moved to …". */
  bin: string;
}

export const CLOUDS: Record<"onedrive" | "dropbox" | "google_drive", Cloud> = {
  onedrive: { label: "OneDrive", company: "Microsoft", accounts: "Personal Microsoft accounts", bin: "OneDrive's recycle bin" },
  dropbox: { label: "Dropbox", company: "Dropbox", accounts: "Dropbox accounts", bin: "Dropbox's deleted files" },
  google_drive: { label: "Google Drive", company: "Google", accounts: "Google accounts", bin: "Google Drive's trash" },
};

/** The cloud service of a protocol or a provider id such as `onedrive:4`, if it is one. */
export function cloudOf(id: string): Cloud | undefined {
  const key = id.split(":")[0]!;
  return Object.hasOwn(CLOUDS, key) ? CLOUDS[key as keyof typeof CLOUDS] : undefined;
}
