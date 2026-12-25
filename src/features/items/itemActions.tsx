import { cloudOf } from "../../lib/cloud";
import { editFile, editorName, openFile } from "../edit/openFile";
import { useEdits } from "../../stores/edits";
import { ExternalLink, FolderOpen, Trash2 } from "lucide-react";
import { createContext, useContext } from "react";
import { api } from "../../lib/ipc";
import { parentOf } from "../../lib/paths";
import { toast, toastError } from "../../stores/ui";
import { deleteEntries, renameEntry } from "../browser/actions";
import type { MenuEntry } from "../browser/BrowserMenu";
import { usesWindowsPaths } from "../../types/nexus";
import { addBrowserPane, openAnalyzer, openLocation } from "../workspace/dock";

/** One file or folder shown in a result view (analysis, search). */
export interface AnalyzerItem {
  path: string;
  name: string;
  isDir: boolean;
  /** Links are listed but never followed; delete removes only the link. */
  isLink?: boolean;
}

/** What every item action needs from the view showing the item. */
export interface ItemCtx {
  providerId: string;
  recycleAvailable: boolean;
  /** Items were deleted through NEXUS; the view drops them. */
  onDeleted: (paths: string[]) => Promise<void> | void;
  /** An item was renamed through NEXUS; the view follows. */
  onRenamed: (path: string, newName: string) => Promise<void> | void;
}

export const ItemCtxContext = createContext<ItemCtx | null>(null);
export const useItemCtx = () => useContext(ItemCtxContext);

const folderOf = (it: AnalyzerItem) => (it.isDir ? it.path : (parentOf(it.path) ?? it.path));

export function openInNewTab(c: ItemCtx, it: AnalyzerItem) {
  addBrowserPane({ providerId: c.providerId, path: folderOf(it) });
}

export function reveal(it: AnalyzerItem) {
  api.revealInExplorer(it.path).catch((e) => toastError(e, "Couldn't open Explorer"));
}

export async function deleteItem(c: ItemCtx, it: AnalyzerItem, permanent: boolean) {
  const deleted = await deleteEntries(c.providerId, [it], { permanent, recycleAvailable: c.recycleAvailable });
  if (deleted.length === 0) return;
  try {
    await c.onDeleted(deleted);
  } catch (e) {
    toastError(e, "Deleted, but this view couldn't be updated; refresh it");
  }
}

async function renameItem(c: ItemCtx, it: AnalyzerItem) {
  const e = await renameEntry(null, c.providerId, { name: it.name, path: it.path, kind: it.isDir ? "directory" : "file" });
  if (!e) return;
  try {
    await c.onRenamed(it.path, e.name);
  } catch (err) {
    toastError(err, "Renamed, but this view couldn't be updated; refresh it");
  }
}

export function itemMenu(c: ItemCtx, it: AnalyzerItem): MenuEntry[] {
  const folder = it.isDir && !it.isLink;
  return [
    ...(folder
      ? [
          { label: "Open in new tab", onSelect: () => openInNewTab(c, it) },
          { label: "Open in current file pane", onSelect: () => openLocation(c.providerId, it.path) },
          { label: "Analyze this folder in a new tab", onSelect: () => openAnalyzer(c.providerId, it.path) },
        ]
      : [
          { label: "Open", onSelect: () => openFile(c.providerId, it.path, it.name) },
          { label: `Edit${editorName() ? ` in ${editorName()}` : "…"}`, onSelect: () => editFile(c.providerId, it.path, it.name) },
          { label: "Edit with…", onSelect: () => useEdits.getState().setEditWith({ providerId: c.providerId, path: it.path, name: it.name }) },
          { label: "Open with…", onSelect: () => openFile(c.providerId, it.path, it.name, { kind: "choose" }) },
          { label: "Open containing folder in new tab", onSelect: () => openInNewTab(c, it) },
          { label: "Show in current file pane", onSelect: () => openLocation(c.providerId, folderOf(it)) },
        ]),
    { label: "Show in Windows Explorer", onSelect: () => reveal(it), disabled: usesWindowsPaths(c.providerId) ? false : "Only for this PC's drives and SMB shares." },
    {
      label: "Copy path",
      onSelect: () =>
        navigator.clipboard.writeText(it.path).then(
          () => toast({ tone: "success", title: "Path copied" }),
          (e) => toastError(e, "Couldn't copy the path"),
        ),
    },
    "sep",
    { label: "Rename…", shortcut: "F2", onSelect: () => renameItem(c, it) },
    {
      label: "Move to Recycle Bin",
      shortcut: "Del",
      onSelect: () => deleteItem(c, it, false),
      disabled: c.recycleAvailable ? false : "This location has no Recycle Bin; use Delete permanently.",
    },
    ...(cloudOf(c.providerId) ? [] : [{ label: "Delete permanently…", shortcut: "Shift+Del", danger: true, onSelect: () => deleteItem(c, it, true) }]),
  ];
}

/** Keyboard on a focused row: F2 renames, Delete recycles, Shift+Delete deletes permanently. */
export function itemKeys(c: ItemCtx | null, it: AnalyzerItem) {
  return (e: React.KeyboardEvent) => {
    if (!c || e.target !== e.currentTarget) return;
    if (e.key === "F2") {
      e.preventDefault();
      renameItem(c, it);
    } else if (e.key === "Delete") {
      e.preventDefault();
      deleteItem(c, it, e.shiftKey || !c.recycleAvailable);
    }
  };
}

const iconBtn = "rounded-[2px] p-0.5 text-fg-3 hover:bg-bg-4 hover:text-fg-1";

/** Hover buttons on a row; right-click the row for every action. */
export function ItemButtons({ it }: { it: AnalyzerItem }) {
  const c = useItemCtx();
  if (!c) return null;
  return (
    <span className="flex shrink-0 gap-0.5 opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100">
      <button type="button" title={it.isDir && !it.isLink ? "Open in new tab" : "Open the containing folder in a new tab"} aria-label="Open in new tab" className={iconBtn} onClick={() => openInNewTab(c, it)}>
        <FolderOpen size={12} />
      </button>
      {usesWindowsPaths(c.providerId) && (
        <button type="button" title="Show in Windows Explorer" aria-label="Show in Windows Explorer" className={iconBtn} onClick={() => reveal(it)}>
          <ExternalLink size={12} />
        </button>
      )}
      <button
        type="button"
        title={cloudOf(c.providerId) ? `Move to ${cloudOf(c.providerId)!.bin}` : c.recycleAvailable ? "Move to Recycle Bin (Shift-click: delete permanently)" : "Delete permanently"}
        aria-label="Delete"
        className={`${iconBtn} hover:text-danger`}
        onClick={(e) => deleteItem(c, it, e.shiftKey || !c.recycleAvailable)}
      >
        <Trash2 size={12} />
      </button>
    </span>
  );
}
