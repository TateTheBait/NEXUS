import { cloudOf } from "../../lib/cloud";
import { api } from "../../lib/ipc";
import { baseName, samePath } from "../../lib/paths";
import type { ClipboardState } from "../../stores/ui";
import { toastError } from "../../stores/ui";
import { isContainer, isOpenableArchive, usesWindowsPaths, type Capability, type Entry } from "../../types/nexus";
import { addBrowserPane, openAnalyzer, openCompare, openSearch } from "../workspace/dock";
import { editFile, editorName, openFile } from "../edit/openFile";
import { useEdits } from "../../stores/edits";
import { useWorkspace } from "../../stores/workspace";
import type { MenuEntry } from "./BrowserMenu";
import { addBookmark, compressItems, copyToClipboard, deleteEntries, newFolder, otherPaneId, panePath, pasteInto, renameEntry, startTransfer, stepBack } from "./actions";
import { openRenameMany } from "../rename/RenameDialog";
import { useUndo } from "../../stores/undo";

export interface MenuContext {
  paneId: string;
  providerId: string;
  path: string;
  selected: Entry[];
  can: (c: Capability) => boolean;
  recycleAvailable: boolean;
  clipboard: ClipboardState | null;
  open: (e: Entry) => void;
  refresh: () => void;
}

export function addBookmarkCurrent(providerId: string, path: string) {
  return addBookmark(providerId, path, baseName(path));
}

const why = (ok: boolean, reason: string) => (ok ? false : reason);

export function buildMenu(c: MenuContext): MenuEntry[] {
  const other = otherPaneId(c.paneId);
  const target = panePath(other);
  const sameFolder = !!target && target.providerId === c.providerId && samePath(target.path, c.path);
  const transferTarget = target && !sameFolder ? target : null;
  const paths = c.selected.map((e) => e.path);
  const single = c.selected.length === 1 ? c.selected[0]! : null;
  const folder = single && isContainer(single) ? single : null;
  const clip = c.clipboard;
  const notHere = "Not supported at this location.";

  if (c.selected.length === 0) {
    const { undo, redo } = useUndo.getState();
    return [
      { label: undo ? `Undo ${undo.label}` : "Undo", shortcut: "Ctrl+Z", onSelect: () => stepBack("undo"), disabled: why(!!undo, "Nothing to undo.") },
      { label: redo ? `Redo ${redo.label}` : "Redo", shortcut: "Ctrl+Y", onSelect: () => stepBack("redo"), disabled: why(!!redo, "Nothing to redo.") },
      { label: "New folder", shortcut: "Ctrl+Shift+N", onSelect: () => newFolder(c.paneId, c.providerId, c.path), disabled: why(c.can("create_directory"), notHere) },
      { label: clip ? `Paste ${clip.paths.length} item${clip.paths.length === 1 ? "" : "s"}` : "Paste", shortcut: "Ctrl+V", onSelect: () => pasteInto(c.providerId, c.path), disabled: why(c.can("create_directory"), notHere) },
      "sep",
      { label: "Refresh", shortcut: "F5", onSelect: c.refresh },
      { label: "Bookmark this folder", shortcut: "Ctrl+D", onSelect: () => addBookmarkCurrent(c.providerId, c.path) },
      { label: "Search this folder…", shortcut: "F3", onSelect: () => openSearch(c.providerId, c.path) },
      { label: "Analyze storage", onSelect: () => openAnalyzer(c.providerId, c.path) },
      {
        label: "Compare with other pane",
        onSelect: () => transferTarget && openCompare({ providerId: c.providerId, path: c.path }, transferTarget),
        disabled: why(!!transferTarget, target ? "Both panes show this folder. Open another folder in the other pane." : "Open the folder to compare in a second pane (the Dual pane button in the title bar)."),
      },
      { label: "Open in Windows Explorer", onSelect: () => api.revealInExplorer(c.path).catch((e) => toastError(e)), disabled: why(usesWindowsPaths(c.providerId), notHere) },
    ];
  }

  const plural = c.selected.length > 1 ? ` ${c.selected.length} items` : "";
  return [
    ...(single ? [{ label: isOpenableArchive(c.providerId, single) ? "Open archive" : "Open", shortcut: "Enter", onSelect: () => c.open(single) } as MenuEntry] : []),
    ...(single && single.kind === "file"
      ? ([
          { label: `Edit${editorName() ? ` in ${editorName()}` : "…"}`, onSelect: () => editFile(c.providerId, single.path, single.name) },
          { label: "Edit with…", onSelect: () => useEdits.getState().setEditWith({ providerId: c.providerId, path: single.path, name: single.name }) },
          { label: "Open with…", onSelect: () => openFile(c.providerId, single.path, single.name, { kind: "choose" }) },
        ] as MenuEntry[])
      : []),
    ...(folder
      ? ([
          { label: "Open in new tab", onSelect: () => addBrowserPane({ providerId: c.providerId, path: folder.path }) },
          { label: "Open in other pane", onSelect: () => other && useWorkspace.getState().navigate(other, folder.path, c.providerId), disabled: why(!!other, "Open a second pane first.") },
          { label: "Search in this folder…", onSelect: () => openSearch(c.providerId, folder.path) },
          { label: "Analyze storage", onSelect: () => openAnalyzer(c.providerId, folder.path) },
        ] as MenuEntry[])
      : []),
    "sep",
    { label: `Cut${plural}`, shortcut: "Ctrl+X", onSelect: () => copyToClipboard("cut", c.providerId, paths), disabled: why(c.can("move"), notHere) },
    { label: `Copy${plural}`, shortcut: "Ctrl+C", onSelect: () => copyToClipboard("copy", c.providerId, paths) },
    {
      label: `Compress${plural}…`,
      onSelect: () => compressItems(c.providerId, c.path, paths),
      disabled: why(usesWindowsPaths(c.providerId), "Archives can be made on this PC or an SMB share. Copy the items here first."),
    },
    ...(folder && clip ? [{ label: "Paste into folder", onSelect: () => pasteInto(c.providerId, folder.path) } as MenuEntry] : []),
    {
      label: "Copy to other pane",
      shortcut: "Shift+F6",
      onSelect: () => transferTarget && startTransfer("copy", c.providerId, paths, transferTarget.providerId, transferTarget.path),
      disabled: why(!!transferTarget, !other ? "Open a second pane first." : sameFolder ? "The other pane shows this same folder." : notHere),
    },
    {
      label: "Move to other pane",
      shortcut: "F6",
      onSelect: () => transferTarget && startTransfer("move", c.providerId, paths, transferTarget.providerId, transferTarget.path),
      disabled: why(!!transferTarget && c.can("move"), !other ? "Open a second pane first." : sameFolder ? "The other pane shows this same folder." : notHere),
    },
    "sep",
    {
      label: single ? "Rename" : `Rename ${c.selected.length} items…`,
      shortcut: "F2",
      onSelect: () => (single ? renameEntry(c.paneId, c.providerId, single) : openRenameMany({ paneId: c.paneId, providerId: c.providerId, folder: c.path, entries: c.selected })),
      disabled: why(c.can("rename"), notHere),
    },
    {
      label: c.recycleAvailable ? "Move to Recycle Bin" : "Delete permanently",
      shortcut: "Del",
      danger: !c.recycleAvailable,
      onSelect: () => deleteEntries(c.providerId, c.selected, { permanent: false, recycleAvailable: c.recycleAvailable }),
      disabled: why(c.can("delete"), notHere),
    },
    ...(c.recycleAvailable && !cloudOf(c.providerId)
      ? [{ label: "Delete permanently", shortcut: "Shift+Del", danger: true, onSelect: () => deleteEntries(c.providerId, c.selected, { permanent: true, recycleAvailable: true }), disabled: why(c.can("delete"), notHere) } as MenuEntry]
      : []),
    "sep",
    ...(folder ? [{ label: "Add to bookmarks", onSelect: () => addBookmark(c.providerId, folder.path, folder.name) } as MenuEntry] : []),
    ...(single ? [{ label: "Show in Windows Explorer", onSelect: () => api.revealInExplorer(single.path).catch((e) => toastError(e)), disabled: why(usesWindowsPaths(c.providerId), notHere) } as MenuEntry] : []),
  ];
}
