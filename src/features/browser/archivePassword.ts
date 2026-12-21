import { api } from "../../lib/ipc";
import { queryClient } from "../../lib/queryClient";
import { promptDialog, toast, toastError } from "../../stores/ui";
import type { ArchiveInfo, NexusError } from "../../types/nexus";
import { qk } from "../queries";

const ask = (name: string, note?: string) =>
  promptDialog({
    title: `Password for “${name}”`,
    label: "Password",
    initial: "",
    confirmLabel: "Unlock",
    secret: true,
    note: note ?? "NEXUS keeps it in memory only while the archive is open. It is never saved.",
    validate: (v) => (v ? null : "Type the password."),
  });

const isPasswordError = (e: unknown) => (e as NexusError | undefined)?.kind === "password_required";

function refreshArchive(providerId: string) {
  queryClient.invalidateQueries({ queryKey: qk.archives });
  // Previews that failed for lack of the password are read again.
  queryClient.invalidateQueries({ predicate: (q) => q.queryKey[0] === "preview" && q.queryKey[1] === providerId });
}

/** Ask for the password of an open archive until it's right or the user cancels. */
export async function unlockArchive(info: ArchiveInfo): Promise<boolean> {
  let note: string | undefined;
  for (;;) {
    const pw = await ask(info.name, note);
    if (pw == null) return false;
    try {
      await api.archiveUnlock(info.providerId, pw);
      refreshArchive(info.providerId);
      toast({ tone: "success", title: "Archive unlocked", body: "Its protected files can now be previewed and extracted." });
      return true;
    } catch (e) {
      if (!isPasswordError(e)) {
        toastError(e, "Couldn't unlock the archive");
        return false;
      }
      note = (e as NexusError).message;
    }
  }
}

export async function lockArchive(info: ArchiveInfo) {
  try {
    await api.archiveLock(info.providerId);
    refreshArchive(info.providerId);
  } catch (e) {
    toastError(e, "Couldn't forget the password");
  }
}

/** Open an archive whose file list is itself protected: ask for the password and try again. */
export async function openProtectedArchive(providerId: string, path: string, name: string, first: NexusError): Promise<ArchiveInfo | null> {
  let note = first.message;
  for (;;) {
    const pw = await ask(name, note);
    if (pw == null) return null;
    try {
      return await api.archiveOpen(providerId, path, pw);
    } catch (e) {
      if (!isPasswordError(e)) throw e;
      note = (e as NexusError).message;
    }
  }
}
