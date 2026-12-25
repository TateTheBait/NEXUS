import { cloudOf } from "../../lib/cloud";
import { api } from "../../lib/ipc";
import { validateName } from "../../lib/names";
import { baseName, parentOf, samePath, volumeRoot } from "../../lib/paths";
import { queryClient } from "../../lib/queryClient";
import { confirmDialog, promptDialog, toast, toastError, useUi, type ClipboardState } from "../../stores/ui";
import { currentPath, useWorkspace } from "../../stores/workspace";
import { isArchiveProvider, usesWindowsPaths, type Entry, type TransferKind, type WindowsClipboard } from "../../types/nexus";
import { qk } from "../queries";
import { getDockApi } from "../workspace/dock";

export function refreshFolder(providerId: string, path: string | null | undefined) {
  if (!path) return;
  // The bar above an archive's files tells how many there are.
  if (isArchiveProvider(providerId)) queryClient.invalidateQueries({ queryKey: qk.archives });
  queryClient.invalidateQueries({
    queryKey: ["listing", providerId],
    predicate: (q) => {
      const p = q.queryKey[2];
      return typeof p === "string" && samePath(p, path);
    },
  });
  queryClient.invalidateQueries({ queryKey: qk.volumes });
}

/** Another open browser pane to act as the copy/move target, preferring visible ones. */
export function otherPaneId(paneId: string): string | null {
  const dock = getDockApi();
  if (!dock) return null;
  const ids = dock.panels.filter((p) => p.id.startsWith("browser-") && p.id !== paneId);
  const visible = ids.filter((p) => p.api.isVisible);
  return (visible[0] ?? ids[0])?.id ?? null;
}

export function panePath(paneId: string | null): { providerId: string; path: string } | null {
  if (!paneId) return null;
  const p = useWorkspace.getState().panes[paneId];
  const path = currentPath(p);
  return p && path ? { providerId: p.providerId, path } : null;
}

/** Copy or move the selection into the folder shown in the other pane (F6 / Shift+F6). */
export function toOtherPane(kind: TransferKind, paneId: string, providerId: string, path: string, paths: string[]) {
  const target = panePath(otherPaneId(paneId));
  if (!target) {
    toast({ tone: "info", title: "Open a second pane first", body: "Dual pane (title bar) or a new tab gives this pane a target." });
  } else if (target.providerId === providerId && samePath(target.path, path)) {
    toast({ tone: "info", title: "The other pane shows this same folder" });
  } else if (paths.length > 0) {
    startTransfer(kind, providerId, paths, target.providerId, target.path);
  }
}

export async function newFolder(paneId: string, providerId: string, parent: string) {
  const name = await promptDialog({ title: "New folder", label: "Folder name", initial: "New folder", confirmLabel: "Create", validate: validateName });
  if (name == null) return;
  try {
    const e = await whileArchiveIsWritten(providerId, api.createFolder(providerId, parent, name));
    await queryClient.invalidateQueries({ queryKey: qk.listing(providerId, parent) });
    useWorkspace.getState().setSelection(paneId, { selection: [e.path], anchor: e.path, cursor: e.path });
  } catch (err) {
    toastError(err, "Couldn't create the folder");
  }
}

/** Every change writes the archive anew; say so if that takes a moment. */
export async function whileArchiveIsWritten<T>(providerId: string, work: Promise<T>): Promise<T> {
  if (!isArchiveProvider(providerId)) return work;
  const t = setTimeout(() => toast({ tone: "info", title: "Changing the archive…", body: "NEXUS is writing and checking a new one, which takes a while for a large archive. The old one stays until that is done." }), 1500);
  return work.finally(() => clearTimeout(t));
}

/** Rename with a prompt. Returns the renamed entry, or null if cancelled or failed. */
export async function renameEntry(paneId: string | null, providerId: string, entry: Pick<Entry, "name" | "path" | "kind">): Promise<Entry | null> {
  const name = await promptDialog({
    title: "Rename",
    label: "New name",
    initial: entry.name,
    confirmLabel: "Rename",
    selectStem: entry.kind === "file",
    validate: validateName,
  });
  if (name == null || name === entry.name) return null;
  try {
    const e = await whileArchiveIsWritten(providerId, api.renameEntry(providerId, entry.path, name));
    refreshFolder(providerId, parentOf(entry.path));
    if (paneId) useWorkspace.getState().setSelection(paneId, { selection: [e.path], anchor: e.path, cursor: e.path });
    return e;
  } catch (err) {
    toastError(err, "Couldn't rename");
    return null;
  }
}

/** Undo (Ctrl+Z) or redo (Ctrl+Y) the newest rename, move, copy, new folder or Recycle Bin delete. */
export async function stepBack(which: "undo" | "redo") {
  const undo = which === "undo";
  try {
    const top = (await api.undoState())[which];
    if (!top) {
      toast({
        tone: "info",
        title: `Nothing to ${which}`,
        body: undo ? "Renames, moves, copies, new folders and Recycle Bin deletes can be undone until NEXUS closes." : "What you undo can be redone until you change something else.",
      });
      return;
    }
    const title = undo ? "Undo" : "Redo";
    if (top.note && !(await confirmDialog({ title: `${title} ${top.label}?`, body: top.note, confirmLabel: title }))) return;
    const r = await (undo ? api.undoLast(top.id) : api.redoLast(top.id));
    r.folders.forEach((f) => refreshFolder(f.providerId, f.path));
    if (r.problem) toast({ tone: "warning", title: `${undo ? "Undid" : "Redid"} part of the ${r.label}`, body: r.problem });
    // Moves and copies run as a transfer, which reports for itself when it's done.
    else if (r.jobId == null) toast({ tone: "success", title: `${undo ? "Undid" : "Redid"} ${r.label}` });
  } catch (err) {
    toastError(err, `Couldn't ${which}`);
  }
}

/** Delete after confirming. Returns the paths that were deleted (empty if cancelled). */
export async function deleteEntries(providerId: string, entries: Pick<Entry, "name" | "path">[], opts: { permanent: boolean; recycleAvailable: boolean }): Promise<string[]> {
  if (entries.length === 0) return [];
  // Cloud drives have only their own recycle bin, on their website; nothing can be deleted past it from here.
  const cloud = cloudOf(providerId);
  const permanent = !cloud && (opts.permanent || !opts.recycleAvailable);
  const what = entries.length === 1 ? `"${entries[0]!.name}"` : `${entries.length.toLocaleString()} items`;
  const ok = await confirmDialog(
    permanent
      ? {
          title: "Delete permanently?",
          body: opts.permanent
            ? `${what} will be deleted permanently. This can't be undone.`
            : `${isArchiveProvider(providerId) ? "Archives have" : "This drive has"} no Recycle Bin, so ${what} will be deleted permanently. This can't be undone.`,
          details: entries.slice(0, 8).map((e) => e.name).concat(entries.length > 8 ? [`…and ${entries.length - 8} more`] : []),
          confirmLabel: "Delete permanently",
          destructive: true,
        }
      : {
          title: cloud ? `Move to ${cloud.bin}?` : "Move to Recycle Bin?",
          body: cloud
            ? `${what} will be moved to ${cloud.bin}. You can restore ${entries.length === 1 ? "it" : "them"} on the ${cloud.label} website, but not with Ctrl+Z.`
            : `${what} will be moved to the Recycle Bin. You can restore ${entries.length === 1 ? "it" : "them"} from there.`,
          details: entries.slice(0, 8).map((e) => e.name).concat(entries.length > 8 ? [`…and ${entries.length - 8} more`] : []),
          confirmLabel: "Move to Recycle Bin",
        },
  );
  if (!ok) return [];
  try {
    const report = await whileArchiveIsWritten(providerId, api.deleteEntries(providerId, entries.map((e) => e.path), permanent));
    const parents = new Set(entries.map((e) => parentOf(e.path)));
    parents.forEach((p) => refreshFolder(providerId, p));
    if (report.failed.length) {
      toast({ tone: "error", title: `${report.failed.length} item${report.failed.length === 1 ? "" : "s"} couldn't be deleted`, body: report.failed[0]!.message });
    }
    if (report.deleted.length) {
      toast({ tone: "success", title: report.recycled ? `Moved ${report.deleted.length} item${report.deleted.length === 1 ? "" : "s"} to ${cloud ? cloud.bin : "the Recycle Bin"}` : `Deleted ${report.deleted.length} item${report.deleted.length === 1 ? "" : "s"} permanently`, body: report.recycled ? (cloud ? `You can restore ${report.deleted.length === 1 ? "it" : "them"} on the ${cloud.label} website.` : "Ctrl+Z brings it back.") : undefined });
    }
    return report.deleted;
  } catch (err) {
    toastError(err, "Couldn't delete");
    return [];
  }
}

export async function startTransfer(kind: TransferKind, providerId: string, paths: string[], destinationProviderId: string, destination: string): Promise<boolean> {
  if (paths.length === 0) return false;
  try {
    await api.transferStart(kind, providerId, paths, destinationProviderId, destination, "ask");
    return true;
  } catch (err) {
    toastError(err, kind === "move" ? "Couldn't start the move" : kind === "compress" ? "Couldn't start compressing" : "Couldn't start the copy");
    return false;
  }
}

/** Archive types NEXUS can create; the name's ending picks one. */
export const ARCHIVE_EXTS = [".zip", ".7z", ".tar", ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"];
export const archiveExtOf = (name: string) => ARCHIVE_EXTS.filter((e) => name.trim().toLowerCase().endsWith(e)).sort((a, b) => b.length - a.length)[0] ?? null;

/** Ask for an archive name, then compress the items into that archive in `folder` (a transfer job). */
export async function compressItems(providerId: string, folder: string, paths: string[]) {
  if (paths.length === 0) return;
  const stem = paths.length === 1 ? baseName(paths[0]!).replace(/\.[^.]+$/, "") || baseName(paths[0]!) : baseName(folder) || "Archive";
  const name = await promptDialog({
    title: "Compress",
    label: "Archive name — the ending picks the type: .zip, .7z, .tar, .tar.gz, .tar.bz2, .tar.xz or .tar.zst",
    initial: `${stem}.zip`,
    confirmLabel: "Compress",
    selectStem: true,
    validate: (v) => validateName(v) ?? (archiveExtOf(v) ? null : "End the name with .zip, .7z, .tar, .tar.gz, .tar.bz2, .tar.xz or .tar.zst."),
  });
  if (name == null) return;
  const sep = folder.endsWith("\\") ? "" : "\\";
  await startTransfer("compress", providerId, paths, providerId, `${folder}${sep}${name.trim()}`);
}

/** Copy or cut. Files on this PC and on shares also go to the Windows clipboard. */
export async function copyToClipboard(mode: "copy" | "cut", providerId: string, paths: string[]) {
  if (paths.length === 0) return;
  const clip = { mode, providerId, paths };
  const { setClipboard } = useUi.getState();
  setClipboard(clip);
  let shared = false;
  try {
    // Files on a server can't be handed to other programs; only remember what was there before.
    const sequence = usesWindowsPaths(providerId) ? await api.clipboardWriteFiles(paths, mode === "cut") : (await api.clipboardReadFiles()).sequence;
    shared = usesWindowsPaths(providerId);
    if (useUi.getState().clipboard === clip) setClipboard({ ...clip, shared, sequence });
  } catch {
    // Pasting inside NEXUS still works.
  }
  toast({
    tone: "info",
    title: `${mode === "cut" ? "Cut" : "Copied"} ${paths.length} item${paths.length === 1 ? "" : "s"}`,
    body: shared ? "Paste with Ctrl+V in any pane, or in Windows Explorer." : "Paste with Ctrl+V in any pane.",
  });
}

/** What Paste would use: whichever was copied last, in NEXUS or in another program. */
export function currentClip(own: ClipboardState | null, win: WindowsClipboard | null): ClipboardState | null {
  if (!win || (own && own.sequence === win.sequence)) return own;
  if (win.files) return { mode: win.files.cut ? "cut" : "copy", providerId: "local", paths: win.files.paths, shared: true, sequence: win.sequence };
  // Shared files that are no longer on the Windows clipboard were pasted or replaced elsewhere.
  return own?.shared ? null : own;
}

export async function pasteInto(providerId: string, destination: string) {
  const { clipboard, setClipboard } = useUi.getState();
  const clip = currentClip(clipboard, await api.clipboardReadFiles().catch(() => null));
  if (!clip) {
    setClipboard(null);
    toast({ tone: "info", title: "Nothing to paste", body: "Copy or cut files first, here or in Windows Explorer." });
    return;
  }
  const started = await startTransfer(clip.mode === "cut" ? "move" : "copy", clip.providerId, clip.paths, providerId, destination);
  if (started && clip.mode === "cut") {
    setClipboard(null);
    if (clip.shared && clip.sequence != null) await api.clipboardClear(clip.sequence).catch(() => {});
  }
}

export async function addBookmark(providerId: string, path: string, suggested: string) {
  const label = await promptDialog({ title: "Add bookmark", label: "Bookmark name", initial: suggested, confirmLabel: "Add bookmark", validate: (v) => (v.trim() ? null : "Enter a name.") });
  if (label == null) return;
  try {
    await api.bookmarkAdd(providerId, path, label);
    await queryClient.invalidateQueries({ queryKey: qk.bookmarks });
    toast({ tone: "success", title: `Bookmarked "${label}"` });
  } catch (err) {
    toastError(err, "Couldn't add the bookmark");
  }
}

/**
 * Explorer-style default for drag and drop: move within a drive or server,
 * copy anywhere else. Ctrl forces copy, Shift forces move.
 */
export function dropKind(
  src: { providerId: string; path: string },
  dest: { providerId: string; path: string },
  mods: { ctrl: boolean; shift: boolean },
): TransferKind {
  if (mods.ctrl) return "copy";
  if (mods.shift) return "move";
  return src.providerId === dest.providerId && volumeRoot(src.path) === volumeRoot(dest.path) ? "move" : "copy";
}
