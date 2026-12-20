import { useQueryClient } from "@tanstack/react-query";
import type { IDockviewPanelProps } from "dockview-react";
import { AlertTriangle, ArrowLeft, ArrowRight, ArrowUp, FolderOpen, Loader2, RefreshCw, Search, X } from "lucide-react";
import { useEffect, useMemo, useState, type KeyboardEvent } from "react";
import { IconButton } from "../../components/ui";
import { formatBytes } from "../../lib/format";
import { api } from "../../lib/ipc";
import { baseName, parentOf } from "../../lib/paths";
import { filterEntries, sortEntries } from "../../lib/sort";
import { currentPath, useWorkspace } from "../../stores/workspace";
import { isContainer, type Entry, type NexusError } from "../../types/nexus";
import { qk, useListing } from "../queries";
import { FileList } from "./FileList";
import { PathBar } from "./PathBar";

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
  const listing = useListing(providerId, path);
  const [pathFocus, setPathFocus] = useState(0);
  const [listFocus, setListFocus] = useState(0);
  const [filterOpen, setFilterOpen] = useState(false);
  const [notice, setNotice] = useState<NexusError | null>(null);

  useEffect(() => {
    ws.ensurePane(id, props.params.providerId, props.params.path);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id]);

  useEffect(() => {
    if (path) props.api.setTitle(baseName(path));
    // Keep panel params in sync so a saved layout restores to the current folder.
    if (path) props.api.updateParameters({ providerId, path });
  }, [path, providerId, props.api]);

  useEffect(() => setNotice(null), [path]);

  const visible = useMemo(() => {
    if (!listing.data || !pane) return [];
    return sortEntries(filterEntries(listing.data.entries, pane.filter, ws.showHidden), pane.sort);
  }, [listing.data, pane, ws.showHidden]);

  if (!pane || !path) return null;

  const hiddenCount = listing.data ? listing.data.entries.filter((e) => e.hidden || e.system).length : 0;
  const selectedEntries = visible.filter((e) => pane.selection.includes(e.path));
  const selectedBytes = selectedEntries.reduce((n, e) => n + (e.size ?? 0), 0);
  const parent = parentOf(path);

  const go = (p: string) => ws.navigate(id, p);
  const up = () => parent && go(parent);
  const refresh = () => qc.invalidateQueries({ queryKey: qk.listing(providerId, path) });

  const open = async (e: Entry) => {
    if (isContainer(e)) {
      go(e.path);
      return;
    }
    try {
      await api.openWithSystem(providerId, e.path);
    } catch (err) {
      setNotice(err as NexusError);
    }
  };

  const paneKeys = (e: KeyboardEvent<HTMLDivElement>): boolean => {
    if (e.key === "Backspace" || (e.altKey && e.key === "ArrowUp")) {
      up();
    } else if (e.altKey && e.key === "ArrowLeft") {
      ws.back(id);
    } else if (e.altKey && e.key === "ArrowRight") {
      ws.forward(id);
    } else if (e.key === "F5") {
      refresh();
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
        <IconButton label="Refresh (F5)" onClick={refresh}>
          <RefreshCw size={13} className={listing.isFetching ? "animate-spin" : ""} />
        </IconButton>
        <div className="mx-1 flex min-w-0 flex-1">
          <PathBar path={path} onNavigate={go} focusSignal={pathFocus} />
        </div>
        {filterOpen ? (
          <div className="flex h-6 w-44 items-center rounded-[3px] border border-line bg-bg-0 px-1.5 focus-within:border-accent">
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
      </div>

      {notice && (
        <div role="alert" className="flex items-start gap-2 border-b border-line bg-[color-mix(in_srgb,var(--danger)_12%,var(--bg-1))] px-3 py-1.5 text-[12px]">
          <AlertTriangle size={14} className="mt-px shrink-0 text-danger" aria-hidden />
          <span className="flex-1 text-fg-1">{notice.message}</span>
          <button type="button" className="text-fg-3 hover:text-fg-1" aria-label="Dismiss" onClick={() => setNotice(null)}>
            <X size={12} />
          </button>
        </div>
      )}

      {listing.isPending ? (
        <div className="flex flex-1 items-center justify-center gap-2 text-fg-3" role="status">
          <Loader2 size={14} className="animate-spin" aria-hidden /> Reading folder…
        </div>
      ) : listing.isError ? (
        <ListingError error={listing.error} onRetry={refresh} onUp={parent ? up : undefined} onBack={pane.index > 0 ? () => ws.back(id) : undefined} />
      ) : (
        <>
          {visible.length === 0 ? (
            <div className="flex flex-1 flex-col items-center justify-center gap-1 text-fg-3">
              <FolderOpen size={22} strokeWidth={1.5} aria-hidden />
              <span>{pane.filter ? `No items match "${pane.filter}".` : hiddenCount > 0 ? "Only hidden items here." : "This folder is empty."}</span>
              {!pane.filter && hiddenCount > 0 && (
                <button type="button" className="text-accent hover:underline" onClick={() => ws.setShowHidden(true)}>
                  Show {hiddenCount} hidden item{hiddenCount === 1 ? "" : "s"}
                </button>
              )}
            </div>
          ) : (
            <FileList
              entries={visible}
              sel={pane}
              sort={pane.sort}
              rowHeight={ROW_HEIGHT[ws.density]}
              onSort={(s) => ws.setSort(id, s)}
              onSelect={(s) => ws.setSelection(id, s)}
              onOpen={open}
              onKeyDown={paneKeys}
              focusSignal={listFocus}
            />
          )}
        </>
      )}

      <div className="flex h-6 shrink-0 items-center gap-3 border-t border-line bg-bg-2 px-2.5 text-[11px] text-fg-3" aria-live="polite">
        {listing.data && (
          <>
            <span>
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
};

function ListingError({ error, onRetry, onUp, onBack }: { error: NexusError; onRetry: () => void; onUp?: () => void; onBack?: () => void }) {
  const [showDetail, setShowDetail] = useState(false);
  return (
    <div className="flex flex-1 items-center justify-center p-6" role="alert">
      <div className="max-w-md rounded-[4px] border border-line bg-bg-2 p-4">
        <div className="mb-1 flex items-center gap-2 font-semibold text-fg-1">
          <AlertTriangle size={15} className="text-danger" aria-hidden />
          {ERROR_TITLES[error.kind] ?? "Couldn't open this folder"}
        </div>
        <p className="text-[12px] text-fg-2">{error.message}</p>
        {error.detail && (
          <button type="button" className="mt-2 text-[11px] text-fg-3 hover:text-fg-1" onClick={() => setShowDetail((v) => !v)}>
            {showDetail ? "Hide" : "Show"} technical details
          </button>
        )}
        {showDetail && <pre className="mt-1 whitespace-pre-wrap break-all rounded-[3px] bg-bg-0 p-2 font-mono text-[11px] text-fg-3">{error.detail}</pre>}
        <div className="mt-3 flex gap-2">
          <button type="button" className="rounded-[3px] bg-accent px-3 py-1 text-[12px] font-medium text-white hover:brightness-110" onClick={onRetry}>
            Try again
          </button>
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
