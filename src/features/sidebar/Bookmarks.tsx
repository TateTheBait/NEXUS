import { Cloud, Download, FileText, Folder, Globe, HardDrive, Home, Server, Image, Monitor, Music, Plus, RotateCcw, Video, X, type LucideIcon } from "lucide-react";
import { useState } from "react";
import { IconButton } from "../../components/ui";
import { api } from "../../lib/ipc";
import { baseName } from "../../lib/paths";
import { queryClient } from "../../lib/queryClient";
import { promptDialog, toast, toastError } from "../../stores/ui";
import { currentPath, useWorkspace } from "../../stores/workspace";
import type { Bookmark } from "../../types/nexus";
import { addBookmark } from "../browser/actions";
import { BrowserMenu } from "../browser/BrowserMenu";
import { draggedItems, setDrag } from "../browser/dnd";
import { qk, useBookmarks } from "../queries";
import { addBrowserPane, openLocation } from "../workspace/dock";

const DEFAULT_ICONS: Record<string, LucideIcon> = {
  home: Home,
  desktop: Monitor,
  documents: FileText,
  downloads: Download,
  pictures: Image,
  music: Music,
  videos: Video,
};
const BOOKMARK_MIME = "application/x-nexus-bookmark";

const refresh = () => queryClient.invalidateQueries({ queryKey: qk.bookmarks });
const run = (f: () => Promise<unknown>, what: string) =>
  f()
    .then(refresh)
    .catch((e) => toastError(e, what));

async function renameBookmark(b: Bookmark) {
  const label = await promptDialog({ title: "Rename bookmark", label: "Bookmark name", initial: b.label, confirmLabel: "Rename", validate: (v) => (v.trim() ? null : "Enter a name.") });
  if (label != null && label !== b.label) run(() => api.bookmarkRename(b.id, label), "Couldn't rename the bookmark");
}

function addActiveFolder() {
  const ws = useWorkspace.getState();
  const pane = ws.activePaneId ? ws.panes[ws.activePaneId] : undefined;
  const path = currentPath(pane);
  if (!pane || !path) {
    toast({ tone: "info", title: "Open a folder first", body: "Bookmarks save the folder shown in the active pane." });
    return;
  }
  addBookmark(pane.providerId, path, baseName(path));
}

async function restoreDefaults() {
  try {
    const n = await api.bookmarksRestoreDefaults();
    refresh();
    toast({ tone: n ? "success" : "info", title: n ? `Restored ${n} default bookmark${n === 1 ? "" : "s"}` : "All default bookmarks are already present" });
  } catch (e) {
    toastError(e, "Couldn't restore defaults");
  }
}

export function BookmarksSection({ isActive }: { isActive: (p: string) => boolean }) {
  const { data: bookmarks = [], isPending, isError } = useBookmarks();
  const [dropIndex, setDropIndex] = useState<number | null>(null);
  const [sectionDrop, setSectionDrop] = useState(false);

  const onSectionDragOver = (e: React.DragEvent) => {
    if ((draggedItems(e.dataTransfer)?.folders.length ?? 0) > 0) {
      e.preventDefault();
      e.dataTransfer.dropEffect = "link";
      setSectionDrop(true);
    }
  };
  const onSectionDrop = async (e: React.DragEvent) => {
    setSectionDrop(false);
    const drag = draggedItems(e.dataTransfer);
    if (!drag) return;
    setDrag(null);
    e.preventDefault();
    let added = 0;
    for (const f of drag.folders) {
      try {
        await api.bookmarkAdd(drag.providerId, f, baseName(f));
        added++;
      } catch (err) {
        toastError(err, `Couldn't bookmark ${baseName(f)}`);
      }
    }
    refresh();
    if (added) toast({ tone: "success", title: `Added ${added} bookmark${added === 1 ? "" : "s"}` });
  };

  return (
    <section
      aria-label="Bookmarks"
      className={`mb-2 ${sectionDrop ? "outline outline-2 -outline-offset-2 outline-accent" : ""}`}
      onDragOver={onSectionDragOver}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setSectionDrop(false);
      }}
      onDrop={onSectionDrop}
    >
      <div className="flex h-6 items-center justify-between pl-3 pr-1.5 text-[10.5px] font-semibold uppercase tracking-[0.06em] text-fg-3">
        <h2>Bookmarks</h2>
        <div className="flex">
          <IconButton label="Restore default bookmarks" className="h-5 w-5" onClick={restoreDefaults}>
            <RotateCcw size={11} />
          </IconButton>
          <IconButton label="Bookmark the active pane's folder (Ctrl+D)" className="h-5 w-5" onClick={addActiveFolder}>
            <Plus size={13} />
          </IconButton>
        </div>
      </div>
      <ul className="flex flex-col">
        {isPending && <li className="px-3 py-1 text-fg-3">Loading…</li>}
        {isError && <li className="px-3 py-1 text-danger">Couldn't load bookmarks.</li>}
        {!isPending && bookmarks.length === 0 && (
          <li className="px-3 py-1 text-[11.5px] leading-snug text-fg-3">
            No bookmarks. Press <kbd className="font-mono">Ctrl+D</kbd> in a folder, or drag folders here.
          </li>
        )}
        {bookmarks.map((b, i) => {
          const Icon = /^s?ftp:/.test(b.providerId) ? Server : b.providerId.startsWith("smb:") ? HardDrive : /^(webdav|s3|onedrive|dropbox|google_drive):/.test(b.providerId) ? Cloud : b.providerId !== "local" ? Globe : (b.defaultId && DEFAULT_ICONS[b.defaultId]) || Folder;
          const active = b.providerId === "local" && isActive(b.path);
          return (
            <li
              key={b.id}
              className={`relative ${dropIndex === i ? "shadow-[inset_0_2px_0_var(--accent)]" : ""}`}
              draggable
              onDragStart={(e) => {
                e.dataTransfer.setData(BOOKMARK_MIME, String(b.id));
                e.dataTransfer.effectAllowed = "move";
              }}
              onDragOver={(e) => {
                if (!e.dataTransfer.types.includes(BOOKMARK_MIME)) return;
                e.preventDefault();
                e.stopPropagation();
                setDropIndex(i);
              }}
              onDragLeave={() => setDropIndex((d) => (d === i ? null : d))}
              onDrop={(e) => {
                const id = Number(e.dataTransfer.getData(BOOKMARK_MIME));
                setDropIndex(null);
                if (!id) return;
                e.preventDefault();
                e.stopPropagation();
                const from = bookmarks.findIndex((x) => x.id === id);
                run(() => api.bookmarkMove(id, from < i ? i - 1 : i), "Couldn't reorder");
              }}
            >
              <BrowserMenu
                items={() => [
                  { label: "Open", onSelect: () => openLocation(b.providerId, b.path) },
                  { label: "Open in new tab", onSelect: () => addBrowserPane({ providerId: b.providerId, path: b.path }) },
                  "sep",
                  { label: "Rename bookmark…", onSelect: () => renameBookmark(b) },
                  { label: "Move up", onSelect: () => run(() => api.bookmarkMove(b.id, i - 1), "Couldn't reorder"), disabled: i === 0 },
                  { label: "Move down", onSelect: () => run(() => api.bookmarkMove(b.id, i + 1), "Couldn't reorder"), disabled: i === bookmarks.length - 1 },
                  "sep",
                  { label: "Remove bookmark", onSelect: () => run(() => api.bookmarkRemove(b.id), "Couldn't remove the bookmark") },
                ]}
              >
                <div className="group flex items-center">
                  <button
                    type="button"
                    title={b.path}
                    aria-current={active ? "location" : undefined}
                    className={`flex min-w-0 flex-1 items-center gap-2 py-1 pl-3 pr-7 text-left hover:bg-bg-3 ${active ? "bg-accent-soft text-fg-1 shadow-[inset_2px_0_0_var(--accent)]" : "text-fg-2"}`}
                    onClick={(e) => openLocation(b.providerId, b.path, e.ctrlKey)}
                    onAuxClick={(e) => e.button === 1 && openLocation(b.providerId, b.path, true)}
                  >
                    <Icon size={15} strokeWidth={1.75} className={`shrink-0 ${b.providerId !== "local" ? "text-network" : "text-fg-2"}`} aria-hidden />
                    <span className="truncate">{b.label}</span>
                  </button>
                  <button
                    type="button"
                    aria-label={`Remove bookmark ${b.label}`}
                    title="Remove bookmark (the folder itself is not affected)"
                    className="absolute right-1.5 rounded-[3px] p-0.5 text-fg-3 opacity-0 hover:bg-bg-4 hover:text-fg-1 focus:opacity-100 group-hover:opacity-100"
                    onClick={() => run(() => api.bookmarkRemove(b.id), "Couldn't remove the bookmark")}
                  >
                    <X size={12} />
                  </button>
                </div>
              </BrowserMenu>
            </li>
          );
        })}
      </ul>
    </section>
  );
}


