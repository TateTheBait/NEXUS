import { useQueryClient } from "@tanstack/react-query";
import { lockArchive, openProtectedArchive, unlockArchive } from "./archivePassword";
import type { IDockviewPanelProps } from "dockview-react";
import { AlertTriangle, Archive, ArrowLeft, ArrowRight, ArrowUp, FolderOpen, FolderSearch, LayoutGrid, List, Loader2, Lock, LockOpen, PieChart, RefreshCw, Search, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { IconButton } from "../../components/ui";
import { formatBytes } from "../../lib/format";
import { api } from "../../lib/ipc";
import { baseName, parentOf, samePath } from "../../lib/paths";
import { filterEntries, sortEntries } from "../../lib/sort";
import { currentPath, useWorkspace } from "../../stores/workspace";
import { connectionIdOf, isArchiveProvider, isAvailable, isContainer, isOpenableArchive, type ArchiveInfo, type Capability, type Entry, type NexusError } from "../../types/nexus";
import { openAnalyzer, openSearch } from "../workspace/dock";
import { openFile } from "../edit/openFile";
import { connect } from "../connections/connect";
import { qk, useArchives, useCapabilities, useConnections, useListing } from "../queries";
import { addBookmarkCurrent, buildMenu } from "./menu";
import { openRenameMany } from "../rename/RenameDialog";
import { copyToClipboard, deleteEntries, dropKind, newFolder, pasteInto, renameEntry, startTransfer, toOtherPane, stepBack } from "./actions";
import { draggedItems, filesFromOutside, pathsOf, setDrag, type DragPayload } from "./dnd";
import { useFolderWatch } from "./useFolderWatch";
import { useUi } from "../../stores/ui";
import { FileList } from "./FileList";
import { PathBar } from "./PathBar";
import { BrowserMenu, type MenuItem } from "./BrowserMenu";
import { commandsOf, offerCommands, type Command } from "../palette/commands";
import { quickLook } from "../workspace/QuickLook";

export interface BrowserParams {
  providerId: string;
  path: string;
}

const ROW_HEIGHT = { compact: 22, default: 26, comfortable: 30 } as const;

export function FileBrowserPanel(props: IDockviewPanelProps<BrowserParams>) {
  const id = props.api.id;
  const ws = useWorkspace();
  const pane = ws.panes[id];
  const path = currentPath(pane);
  const providerId = pane?.providerId ?? props.params.providerId;
  const qc = useQueryClient();
  const connections = useConnections();
  const archives = useArchives();
  const archive = isArchiveProvider(providerId) ? archives.data?.find((a) => a.providerId === providerId) : undefined;
  const providerName = archive?.name ?? connections.data?.find((c) => c.providerId === providerId)?.name;
  const [opening, setOpening] = useState(false);
  const listing = useListing(providerId, path);
  const caps = useCapabilities(providerId, path);
  const watching = useFolderWatch(providerId, path, listing.isSuccess);
  const clipboard = useUi((s) => s.clipboard);
  const [bgDrop, setBgDrop] = useState(false);
  const [pathFocus, setPathFocus] = useState(0);
  const [listFocus, setListFocus] = useState(0);
  const [filterOpen, setFilterOpen] = useState(false);
  const [notice, setNotice] = useState<NexusError | null>(null);

  useEffect(() => {
    ws.ensurePane(id, props.params.providerId, props.params.path);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id]);

  useEffect(() => {
    if (path) props.api.setTitle(path === "/" && providerName ? providerName : baseName(path));
    // Keep panel params in sync so a saved layout restores to the current folder.
    if (path) props.api.updateParameters({ providerId, path });
  }, [path, providerId, providerName, props.api]);

  useEffect(() => setNotice(null), [path]);

  // Opening a folder replaces the list; keep the keyboard on this pane instead of on nothing.
  const ready = listing.isSuccess;
  const empty = ready && listing.data.entries.length === 0;
  useEffect(() => {
    if (ready && document.activeElement === document.body && useWorkspace.getState().activePaneId === id) setListFocus((n) => n + 1);
  }, [ready, empty, path, id]);
  const emptyRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (listFocus > 0) emptyRef.current?.focus();
  }, [listFocus]);

  // Only what changes the order: not the selection, or every arrow key would sort the folder again.
  const { filter, sort, selection } = pane ?? {};
  const visible = useMemo(() => {
    if (!listing.data || filter == null || !sort) return [];
    return sortEntries(filterEntries(listing.data.entries, filter, ws.showHidden), sort);
  }, [listing.data, filter, sort, ws.showHidden]);
  const selectedEntries = useMemo(() => {
    const chosen = new Set(selection);
    return chosen.size ? visible.filter((e) => chosen.has(e.path)) : [];
  }, [visible, selection]);

  // For the command palette, which asks only when it opens; filled in below.
  const commands = useRef<() => Command[]>(() => []);
  useEffect(() => offerCommands(id, () => commands.current()), [id]);

  if (!pane || !path) return null;

  const hiddenCount = listing.data ? listing.data.entries.filter((e) => e.hidden || e.system).length : 0;
  const selectedBytes = selectedEntries.reduce((n, e) => n + (e.size ?? 0), 0);
  // At the top of an archive, "up" leaves it for the folder that holds the ZIP file.
  const archiveParent = archive && path === "/" ? parentOf(archive.archivePath) : null;
  const parent = parentOf(path) ?? archiveParent;

  const go = (p: string) => ws.navigate(id, p);
  // A drive path typed into a share, server or archive pane opens on this PC.
  const goTyped = (p: string) => (/^[a-zA-Z]:([\\/]|$)/.test(p) && providerId !== "local" ? ws.navigate(id, p, "local") : go(p));
  const up = () => {
    if (archive && path === "/" && archiveParent) ws.navigate(id, archiveParent, archive.containerProviderId);
    else if (parent) go(parent);
  };
  const refresh = () => qc.invalidateQueries({ queryKey: qk.listing(providerId, path) });

  const open = async (e: Entry) => {
    if (isContainer(e)) {
      go(e.path);
      return;
    }
    if (isOpenableArchive(providerId, e)) {
      setOpening(true);
      try {
        let info: ArchiveInfo | null;
        try {
          info = await api.archiveOpen(providerId, e.path);
        } catch (first) {
          if ((first as NexusError).kind !== "password_required") throw first;
          setOpening(false);
          info = await openProtectedArchive(providerId, e.path, e.name, first as NexusError);
          if (!info) return;
        }
        await qc.invalidateQueries({ queryKey: qk.archives });
        // Reopening shows the archive's current contents.
        qc.removeQueries({ queryKey: ["listing", info.providerId] });
        ws.navigate(id, "/", info.providerId);
      } catch (err) {
        setNotice(err as NexusError);
      } finally {
        setOpening(false);
      }
      return;
    }
    await openFile(providerId, e.path, e.name);
  };

  const can = (c: Capability) => isAvailable(caps.data?.[c]);
  const recycleAvailable = caps.data?.delete?.level === "native";
  const ctx = {
    paneId: id,
    providerId,
    path,
    selected: selectedEntries,
    can,
    recycleAvailable,
    clipboard,
    open,
    refresh,
  };

  /** `drag` null: files from another program, whose paths aren't known before the drop. */
  const canDropInto = (target: string, drag: DragPayload | null) => {
    if (isArchiveProvider(providerId) && !can("create_directory")) return false;
    if (!drag) return true;
    if (drag.providerId !== providerId) return true;
    if (samePath(drag.sourceFolder, target)) return false;
    return !drag.paths.some((p) => samePath(p, target));
  };
  const dropInto = (target: string, drag: DragPayload, mods: { ctrl: boolean; shift: boolean }) => {
    setDrag(null);
    if (!canDropInto(target, drag)) return;
    const kind = dropKind({ providerId: drag.providerId, path: drag.paths[0]! }, { providerId, path: target }, mods);
    startTransfer(kind, drag.providerId, drag.paths, providerId, target);
  };

  /**
   * Always a copy. Told that its files were "moved", the other program may delete
   * them right away, before NEXUS has copied and checked them.
   */
  const dropFiles = async (target: string, files: globalThis.FileList) => {
    const paths = await pathsOf(files);
    if (paths.length > 0) startTransfer("copy", "local", paths, providerId, target);
  };

  const preview = (e: Entry) => quickLook({ paneId: id, providerId, entries: visible, index: visible.indexOf(e), canPreview: can("file_preview"), open });

  // What both menus of this pane offer, and moving around in it.
  commands.current = () => {
    const one = selectedEntries.length === 1 ? selectedEntries[0]! : null;
    const go: MenuItem[] = [
      { label: "Go to a path…", shortcut: "Ctrl+L", onSelect: () => setPathFocus((n) => n + 1) },
      { label: "Filter this folder", shortcut: "Ctrl+F", onSelect: () => setFilterOpen(true) },
      { label: "Back", shortcut: "Alt+Left", onSelect: () => ws.back(id), disabled: pane.index === 0 && "There is no earlier folder." },
      { label: "Forward", shortcut: "Alt+Right", onSelect: () => ws.forward(id), disabled: pane.index >= pane.history.length - 1 && "There is no later folder." },
      { label: "Up one level", shortcut: "Backspace", onSelect: up, disabled: !parent && "This is the top." },
      { label: "Show as large icons", shortcut: "Ctrl+Shift+2", onSelect: () => ws.setView(id, "grid") },
      { label: "Show as details", shortcut: "Ctrl+Shift+6", onSelect: () => ws.setView(id, "details") },
    ];
    return [
      ...(one ? commandsOf(one.name, [{ label: "Preview", shortcut: "Space", onSelect: () => preview(one) }]) : []),
      ...(selectedEntries.length ? commandsOf(one?.name ?? `${selectedEntries.length} items`, buildMenu(ctx)) : []),
      ...commandsOf("This folder", [...buildMenu({ ...ctx, selected: [] }), ...go]),
    ];
  };

  const paneKeys = (e: KeyboardEvent<HTMLDivElement>): boolean => {
    const k = e.key.toLowerCase();
    if (e.key === "F2" && selectedEntries.length > 0 && can("rename")) {
      if (selectedEntries.length === 1) renameEntry(id, providerId, selectedEntries[0]!);
      else openRenameMany({ paneId: id, providerId, folder: path, entries: selectedEntries });
    } else if (e.key === "Delete" && selectedEntries.length > 0 && can("delete")) {
      deleteEntries(providerId, selectedEntries, { permanent: e.shiftKey, recycleAvailable });
    } else if (e.key === "F3" || (e.ctrlKey && e.shiftKey && k === "f")) {
      openSearch(providerId, path, pane.filter || undefined);
    } else if (e.ctrlKey && e.shiftKey && (e.code === "Digit2" || e.code === "Digit6")) {
      // As in Explorer: Ctrl+Shift+2 large icons, Ctrl+Shift+6 details.
      ws.setView(id, e.code === "Digit2" ? "grid" : "details");
    } else if (e.ctrlKey && e.shiftKey && k === "n" && can("create_directory")) {
      newFolder(id, providerId, path);
    } else if (e.ctrlKey && !e.shiftKey && k === "c" && selectedEntries.length > 0) {
      copyToClipboard("copy", providerId, selectedEntries.map((x) => x.path));
    } else if (e.ctrlKey && !e.shiftKey && k === "x" && selectedEntries.length > 0 && can("move")) {
      copyToClipboard("cut", providerId, selectedEntries.map((x) => x.path));
    } else if (e.ctrlKey && !e.shiftKey && k === "v") {
      pasteInto(providerId, path);
    } else if (e.ctrlKey && !e.shiftKey && k === "z") {
      stepBack("undo");
    } else if (e.ctrlKey && ((!e.shiftKey && k === "y") || (e.shiftKey && k === "z"))) {
      stepBack("redo");
    } else if (e.ctrlKey && k === "d") {
      addBookmarkCurrent(providerId, path);
    } else if (e.key === "Backspace" || (e.altKey && e.key === "ArrowUp")) {
      up();
    } else if (e.altKey && e.key === "ArrowLeft") {
      ws.back(id);
    } else if (e.altKey && e.key === "ArrowRight") {
      ws.forward(id);
    } else if (e.key === "F5") {
      refresh();
    } else if (e.key === "F6" && selectedEntries.length > 0 && (e.shiftKey || can("move"))) {
      // As in two-pane file managers: F6 moves to the other pane, Shift+F6 copies.
      toOtherPane(e.shiftKey ? "copy" : "move", id, providerId, path, selectedEntries.map((x) => x.path));
    } else if (e.ctrlKey && e.key.toLowerCase() === "l") {
      setPathFocus((n) => n + 1);
    } else if (e.ctrlKey && e.key.toLowerCase() === "f") {
      setFilterOpen(true);
    } else {
      return false;
    }
    e.preventDefault();
    return true;
  };

  const emptyNote = (
    <>
      <FolderOpen size={22} strokeWidth={1.5} aria-hidden />
      <span>{pane.filter ? `No items match "${pane.filter}".` : hiddenCount > 0 ? "Only hidden items here." : "This folder is empty."}</span>
      {pane.filter && (
        <button type="button" className="text-accent-text hover:underline" onClick={() => openSearch(providerId, path, pane.filter)}>
          Search the folders inside for "{pane.filter}"
        </button>
      )}
      {!pane.filter && hiddenCount > 0 && (
        <button type="button" className="text-accent-text hover:underline" onClick={() => ws.setShowHidden(true)}>
          Show {hiddenCount} hidden item{hiddenCount === 1 ? "" : "s"}
        </button>
      )}
    </>
  );

  return (
    <div
      className="flex h-full flex-col bg-bg-1"
      onMouseDownCapture={() => ws.setActivePane(id)}
      onFocusCapture={() => ws.setActivePane(id)}
      onKeyDown={(e) => {
        // Pane shortcuts also work when focus is on toolbar buttons.
        if (e.target === e.currentTarget || (e.target as HTMLElement).tagName === "BUTTON") paneKeys(e);
      }}
    >
      <div className="flex h-8 shrink-0 items-center gap-0.5 border-b border-line bg-bg-2 px-1.5">
        <IconButton label="Back (Alt+Left)" disabled={pane.index === 0} onClick={() => ws.back(id)}>
          <ArrowLeft size={14} />
        </IconButton>
        <IconButton label="Forward (Alt+Right)" disabled={pane.index >= pane.history.length - 1} onClick={() => ws.forward(id)}>
          <ArrowRight size={14} />
        </IconButton>
        <IconButton label="Up one level (Backspace)" disabled={!parent} onClick={up}>
          <ArrowUp size={14} />
        </IconButton>
        <IconButton
          label={
            watching === "notify"
              ? "Refresh (F5). This folder refreshes by itself when it changes."
              : watching === "poll"
                ? "Refresh (F5). This folder is checked for changes every 5 seconds."
                : "Refresh (F5)"
          }
          onClick={refresh}
        >
          <RefreshCw size={13} className={listing.isFetching ? "animate-spin" : ""} />
        </IconButton>
        <div className="mx-1 flex min-w-0 flex-1">
          <PathBar path={path} onNavigate={goTyped} focusSignal={pathFocus} />
        </div>
        {filterOpen ? (
          <div className="flex h-6 w-44 items-center rounded-[3px] border border-field bg-bg-0 px-1.5 focus-within:border-accent">
            <Search size={12} className="shrink-0 text-fg-3" aria-hidden />
            <input
              autoFocus
              aria-label="Filter this folder"
              placeholder="Filter this folder"
              className="min-w-0 flex-1 bg-transparent px-1.5 text-[12px] text-fg-1 outline-none placeholder:text-fg-3"
              value={pane.filter}
              onChange={(e) => ws.setFilter(id, e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  ws.setFilter(id, "");
                  setFilterOpen(false);
                  setListFocus((n) => n + 1);
                } else if (e.key === "Enter" || e.key === "ArrowDown") {
                  setListFocus((n) => n + 1);
                }
                e.stopPropagation();
              }}
            />
            <button
              type="button"
              aria-label="Clear filter"
              className="text-fg-3 hover:text-fg-1"
              onClick={() => {
                ws.setFilter(id, "");
                setFilterOpen(false);
              }}
            >
              <X size={12} />
            </button>
          </div>
        ) : (
          <IconButton label="Filter this folder (Ctrl+F)" onClick={() => setFilterOpen(true)}>
            <Search size={13} />
          </IconButton>
        )}
        <IconButton label="Search this folder and every folder inside it (F3)" onClick={() => openSearch(providerId, path, pane.filter || undefined)}>
          <FolderSearch size={13} />
        </IconButton>
        <IconButton
          label={pane.view === "grid" ? "Show as a details list (Ctrl+Shift+6)" : "Show as a grid with thumbnails (Ctrl+Shift+2)"}
          onClick={() => ws.setView(id, pane.view === "grid" ? "details" : "grid")}
        >
          {pane.view === "grid" ? <List size={13} /> : <LayoutGrid size={13} />}
        </IconButton>
        <IconButton label="Analyze storage in this folder" onClick={() => openAnalyzer(providerId, path)}>
          <PieChart size={13} />
        </IconButton>
      </div>

      {archive && (
        <div className="flex items-center gap-2 border-b border-line bg-bg-2 px-3 py-1 text-[12px] text-fg-2">
          <Archive size={13} className="shrink-0 text-fg-3" aria-hidden />
          <span className="min-w-0 flex-1 truncate" title={archive.readOnlyReason ?? undefined}>
            {archive.readOnlyReason ? "Read-only " : ""}
            {archive.format} archive · {archive.files.toLocaleString()} files · {formatBytes(archive.totalSize)}
            {archive.compressedSize != null && ` (${formatBytes(archive.compressedSize)} compressed)`}. {archive.readOnlyReason ? "Copy or drag items out to extract them" : "Copy items out to extract them, or in to add them"}
            {archive.unpacksToTemp ? "; the first extraction unpacks the archive to a temporary folder." : "; each file is checked against the archive's CRC-32."}
          </span>
          {archive.encryptedFiles > 0 &&
            (archive.passwordSet ? (
              <button type="button" className="flex shrink-0 items-center gap-1 rounded-[3px] px-1.5 py-0.5 text-fg-2 hover:bg-bg-3 hover:text-fg-1" title="Forget the password; protected files can't be read until it's entered again" onClick={() => lockArchive(archive)}>
                <LockOpen size={12} aria-hidden /> Unlocked · Forget password
              </button>
            ) : (
              <button type="button" className="flex shrink-0 items-center gap-1 rounded-[3px] border border-line-strong px-1.5 py-0.5 text-fg-1 hover:bg-bg-3" onClick={() => unlockArchive(archive)}>
                <Lock size={12} aria-hidden /> {archive.encryptedFiles.toLocaleString()} protected · Enter password
              </button>
            ))}
          {archive.skippedCount > 0 && (
            <span className="shrink-0 text-warning" title={archive.skipped.join("\n")}>
              {archive.skippedCount} unsafe {archive.skippedCount === 1 ? "entry" : "entries"} hidden
            </span>
          )}
        </div>
      )}
      {opening && (
        <div className="flex items-center gap-2 border-b border-line px-3 py-1 text-[12px] text-fg-2">
          <Loader2 size={13} className="animate-spin" aria-hidden /> Opening archive…
        </div>
      )}
      {notice && (
        <div role="alert" className="flex items-start gap-2 border-b border-line bg-[color-mix(in_srgb,var(--danger)_12%,var(--bg-1))] px-3 py-1.5 text-[12px]">
          <AlertTriangle size={14} className="mt-px shrink-0 text-danger" aria-hidden />
          <span className="flex-1 text-fg-1">{notice.message}</span>
          <button type="button" className="text-fg-3 hover:text-fg-1" aria-label="Dismiss" onClick={() => setNotice(null)}>
            <X size={12} />
          </button>
        </div>
      )}

      <BrowserMenu items={() => buildMenu(ctx)}>
        <div
          className={`flex min-h-0 flex-1 flex-col ${bgDrop ? "outline outline-2 -outline-offset-2 outline-accent" : ""}`}
          onDragOver={(e) => {
            const drag = draggedItems(e.dataTransfer);
            const outside = filesFromOutside(e.dataTransfer);
            if (!(drag || outside) || !canDropInto(path, drag)) return;
            e.preventDefault();
            e.dataTransfer.dropEffect = outside || e.ctrlKey ? "copy" : "move";
            if (!bgDrop) setBgDrop(true);
          }}
          onDragLeave={(e) => {
            if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setBgDrop(false);
          }}
          onDrop={(e) => {
            e.preventDefault();
            setBgDrop(false);
            const drag = draggedItems(e.dataTransfer);
            if (drag) dropInto(path, drag, { ctrl: e.ctrlKey, shift: e.shiftKey });
            else if (filesFromOutside(e.dataTransfer) && canDropInto(path, null)) dropFiles(path, e.dataTransfer.files);
          }}
        >
      {listing.isPending ? (
          <div className="flex flex-1 items-center justify-center gap-2 text-fg-3" role="status">
            <Loader2 size={14} className="animate-spin" aria-hidden /> Reading folder…
          </div>
        ) : listing.isError ? (
          <ListingError
            error={listing.error}
            onRetry={refresh}
            onUp={parent ? up : undefined}
            onBack={pane.index > 0 ? () => ws.back(id) : undefined}
            onConnect={
              connectionIdOf(providerId) != null && listing.error.kind === "not_connected"
                ? async () => {
                    if (await connect(connectionIdOf(providerId)!)) refresh();
                  }
                : undefined
            }
          />
        ) : (
          <>
            {visible.length === 0 && !parent ? (
              <div
                ref={emptyRef}
                tabIndex={0}
                role="group"
                aria-label="Empty folder"
                className="flex flex-1 flex-col items-center justify-center gap-1 text-fg-3"
                onKeyDown={(e) => {
                  if (e.target === e.currentTarget) paneKeys(e);
                }}
              >
                {emptyNote}
              </div>
            ) : (
              <FileList
                providerId={providerId}
                view={pane.view ?? "details"}
                label={`Files in ${baseName(path)}`}
                entries={visible}
                up={parent ? { name: baseName(parent), target: parentOf(path), go: up } : null}
                emptyNote={<div className="flex flex-col items-center gap-1 pt-12 text-fg-3">{emptyNote}</div>}
                sel={pane}
                sort={pane.sort}
                rowHeight={ROW_HEIGHT[ws.density]}
                onSort={(s) => ws.setSort(id, s)}
                onSelect={(s) => ws.setSelection(id, s)}
                onOpen={open}
                onPreview={preview}
                onKeyDown={paneKeys}
                focusSignal={listFocus}
                onDragStartEntries={(entry) => {
                  const dragged = selectedEntries.includes(entry) ? selectedEntries : [entry];
                  const paths = dragged.map((v) => v.path);
                  setDrag({ providerId, paths, sourceFolder: path, folders: dragged.filter(isContainer).map((v) => v.path) });
                  return paths;
                }}
                canDropInto={canDropInto}
                onDropInto={dropInto}
                onDropFiles={dropFiles}
              />
            )}
          </>
        )}
        </div>
      </BrowserMenu>

      <div className="flex h-6 shrink-0 items-center gap-3 border-t border-line bg-bg-2 px-2.5 text-[11px] text-fg-3">
        {listing.data && (
          <>
            <span aria-live="polite">
              <span className="sr-only">{baseName(path)}: </span>
              {visible.length.toLocaleString()} item{visible.length === 1 ? "" : "s"}
              {pane.filter && ` of ${listing.data.entries.length.toLocaleString()}`}
            </span>
            {selectedEntries.length > 0 && (
              <span className="text-fg-2">
                {selectedEntries.length.toLocaleString()} selected{selectedBytes > 0 && ` · ${formatBytes(selectedBytes)}`}
              </span>
            )}
            {!ws.showHidden && hiddenCount > 0 && <span>{hiddenCount} hidden</span>}
            {listing.data.skipped > 0 && (
              <span className="flex items-center gap-1 text-warning">
                <AlertTriangle size={11} aria-hidden /> {listing.data.skipped} unreadable
              </span>
            )}
          </>
        )}
      </div>
    </div>
  );
}

const ERROR_TITLES: Partial<Record<NexusError["kind"], string>> = {
  not_found: "Folder not found",
  permission_denied: "Access denied",
  unavailable: "Location unavailable",
  timeout: "Location not responding",
  invalid_path: "Not a valid folder",
  not_connected: "Not connected",
  connection_failed: "Couldn't reach the server",
  authentication_failed: "Sign-in failed",
  host_key_rejected: "Server identity not confirmed",
};

function ListingError({
  error,
  onRetry,
  onUp,
  onBack,
  onConnect,
}: {
  error: NexusError;
  onRetry: () => void;
  onUp?: () => void;
  onBack?: () => void;
  onConnect?: () => void;
}) {
  const [showDetail, setShowDetail] = useState(false);
  return (
    <div className="flex flex-1 items-center justify-center p-6" role="alert">
      <div className="max-w-md rounded-[4px] border border-line bg-bg-2 p-4">
        <div className="mb-1 flex items-center gap-2 font-semibold text-fg-1">
          <AlertTriangle size={15} className="text-danger" aria-hidden />
          {ERROR_TITLES[error.kind] ?? "Couldn't open this folder"}
        </div>
        <p className="text-[12px] text-fg-2">{error.message}</p>
        {error.hint && <p className="mt-1 text-[12px] text-fg-3">{error.hint}</p>}
        {error.detail && (
          <button type="button" className="mt-2 text-[11px] text-fg-3 hover:text-fg-1" onClick={() => setShowDetail((v) => !v)}>
            {showDetail ? "Hide" : "Show"} technical details
          </button>
        )}
        {showDetail && <pre className="mt-1 whitespace-pre-wrap break-all rounded-[3px] bg-bg-0 p-2 font-mono text-[11px] text-fg-3">{error.detail}</pre>}
        <div className="mt-3 flex gap-2">
          {onConnect ? (
            <button type="button" className="rounded-[3px] bg-accent-fill px-3 py-1 text-[12px] font-medium text-white hover:brightness-90" onClick={onConnect}>
              Connect
            </button>
          ) : (
            <button type="button" className="rounded-[3px] bg-accent-fill px-3 py-1 text-[12px] font-medium text-white hover:brightness-90" onClick={onRetry}>
              Try again
            </button>
          )}
          {onBack && (
            <button type="button" className="rounded-[3px] border border-line-strong px-3 py-1 text-[12px] text-fg-1 hover:bg-bg-3" onClick={onBack}>
              Go back
            </button>
          )}
          {onUp && (
            <button type="button" className="rounded-[3px] border border-line-strong px-3 py-1 text-[12px] text-fg-1 hover:bg-bg-3" onClick={onUp}>
              Up one level
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
