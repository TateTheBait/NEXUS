import { useVirtualizer } from "@tanstack/react-virtual";
import type { IDockviewPanelProps } from "dockview-react";
import { AlertTriangle, FileSearch, Loader2, Search, Square, Star } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { EntryIcon } from "../../components/icons";
import { formatBytes, formatDate } from "../../lib/format";
import { api } from "../../lib/ipc";
import { parentOf } from "../../lib/paths";
import type { Entry, NexusError, SearchHit, SearchKind, SearchUpdate } from "../../types/nexus";
import { BrowserMenu } from "../browser/BrowserMenu";
import { ItemButtons, ItemCtxContext, itemKeys, itemMenu, type AnalyzerItem, type ItemCtx } from "../items/itemActions";
import { useCapabilities } from "../queries";
import { saveSearch } from "./savedSearches";
import { openLocation, type SearchParams } from "../workspace/dock";
import { openFile } from "../edit/openFile";

const fmtCount = (n: number) => n.toLocaleString();
const ROW = 40;

const asEntry = (h: SearchHit): Entry => ({
  name: h.name,
  path: h.path,
  kind: h.isLink ? "link" : h.isDir ? "directory" : "file",
  size: h.size,
  modified: h.modified,
  created: null,
  extension: null,
  hidden: false,
  system: false,
  readonly: false,
});

/** Find files and folders by name, or files by the text inside them, under one folder, on any provider. */
export function SearchPanel(props: IDockviewPanelProps<SearchParams>) {
  const { providerId, path } = props.params;
  const [query, setQuery] = useState(props.params.query ?? "");
  const [content, setContent] = useState(props.params.content ?? "");
  const [matchCase, setMatchCase] = useState(props.params.matchCase ?? false);
  const [kind, setKind] = useState<SearchKind>(props.params.kind ?? "all");
  const [id, setId] = useState<number | null>(null);
  const [state, setState] = useState<SearchUpdate | null>(null);
  const [hits, setHits] = useState<SearchHit[]>([]);
  const [error, setError] = useState<NexusError | null>(null);
  /** The text and case setting of the search whose results are shown (for highlighting). */
  const [ran, setRan] = useState({ content: "", matchCase: false });
  const idRef = useRef<number | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const caps = useCapabilities(providerId, path);

  // The search is freed when the tab closes or a new one starts.
  useEffect(() => () => void (idRef.current != null && api.searchClose(idRef.current)), []);
  useEffect(() => {
    inputRef.current?.focus();
    if (props.params.query || props.params.content) run();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const ready = !!(query.trim() || content.trim());
  const run = async () => {
    const q = query.trim();
    const c = content.trim();
    if (!q && !c) return;
    if (idRef.current != null) api.searchClose(idRef.current).catch(() => {});
    idRef.current = null;
    setError(null);
    setHits([]);
    setState(null);
    try {
      const nid = await api.searchStart(providerId, path, { query: q, matchCase, kind, content: c || undefined });
      idRef.current = nid;
      setId(nid);
      setRan({ content: c, matchCase });
      props.api.updateParameters({ ...props.params, query: q, content: c || undefined, matchCase, kind });
      props.api.setTitle(c ? `Search “${c}”${q ? ` in ${q}` : ""}` : `Search “${q}”`);
    } catch (e) {
      setError(e as NexusError);
    }
  };

  // Poll for new results while the search runs (only the new ones are sent).
  useEffect(() => {
    if (id == null) return;
    let live = true;
    let from = 0;
    const tick = async () => {
      try {
        const u = await api.searchUpdate(id, from);
        if (!live) return;
        from += u.hits.length;
        if (u.hits.length) setHits((h) => h.concat(u.hits));
        setState(u);
        if (u.status === "running") window.setTimeout(tick, 250);
      } catch (e) {
        if (live) setError(e as NexusError);
      }
    };
    tick();
    return () => {
      live = false;
    };
  }, [id]);

  const ctx = useMemo<ItemCtx>(
    () => ({
      providerId,
      recycleAvailable: caps.data?.delete?.level === "native",
      onDeleted: async (paths) => {
        const gone = paths.map((p) => p.toLowerCase());
        const inside = (p: string) => gone.some((g) => p === g || p.startsWith(`${g}\\`) || p.startsWith(`${g}/`));
        setHits((h) => h.filter((x) => !inside(x.path.toLowerCase())));
        if (idRef.current != null) await api.searchForget(idRef.current, paths);
      },
      onRenamed: (from, name) => {
        const parent = parentOf(from) ?? "";
        const sep = from.includes("\\") ? "\\" : "/";
        const to = parent ? `${parent.replace(/[\\/]$/, "")}${sep}${name}` : name;
        setHits((h) => h.map((x) => (x.path === from ? { ...x, path: to, name } : x)));
      },
    }),
    [providerId, caps.data],
  );

  const virt = useVirtualizer({ count: hits.length, getScrollElement: () => scrollRef.current, estimateSize: (i) => (hits[i]?.snippet != null ? ROW + 16 : ROW), overscan: 10 });
  const running = state?.status === "running" || (id != null && !state);

  return (
    <div className="flex h-full flex-col bg-bg-1 text-[12.5px]">
      <form
        className="flex flex-wrap items-center gap-2 border-b border-line bg-bg-2 px-3 py-1.5"
        onSubmit={(e) => {
          e.preventDefault();
          run();
        }}
      >
        <div className="flex min-w-48 flex-1 items-center gap-1.5 rounded-[3px] border border-line bg-bg-0 px-2 focus-within:border-accent">
          <Search size={13} className="shrink-0 text-fg-3" aria-hidden />
          <input
            ref={inputRef}
            aria-label={`Names to find in ${path}`}
            placeholder={content.trim() ? "Only in files named… (optional, e.g. *.log)" : "Names to find: words, or a pattern like *.jpg or report_??.pdf"}
            className="min-w-0 flex-1 bg-transparent py-1 text-fg-1 outline-none placeholder:text-fg-3"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>
        <div className="flex min-w-48 flex-1 items-center gap-1.5 rounded-[3px] border border-line bg-bg-0 px-2 focus-within:border-accent">
          <FileSearch size={13} className="shrink-0 text-fg-3" aria-hidden />
          <input
            aria-label="Text to find inside files"
            placeholder="Containing text… (optional)"
            className="min-w-0 flex-1 bg-transparent py-1 text-fg-1 outline-none placeholder:text-fg-3"
            value={content}
            onChange={(e) => setContent(e.target.value)}
          />
        </div>
        <select
          aria-label="What to find"
          disabled={!!content.trim()}
          title={content.trim() ? "Text search looks in files only" : undefined}
          className="rounded-[3px] border border-line bg-bg-0 px-1.5 py-1 text-fg-1 disabled:opacity-50"
          value={content.trim() ? "files" : kind}
          onChange={(e) => setKind(e.target.value as SearchKind)}
        >
          <option value="all">Files and folders</option>
          <option value="files">Files only</option>
          <option value="folders">Folders only</option>
        </select>
        <label className="flex items-center gap-1 text-fg-2">
          <input type="checkbox" className="accent-[var(--accent)]" checked={matchCase} onChange={(e) => setMatchCase(e.target.checked)} />
          Match case
        </label>
        {running ? (
          <button type="button" className="flex items-center gap-1 rounded-[3px] border border-line-strong px-2 py-1 text-fg-1 hover:bg-bg-3" onClick={() => id != null && api.searchCancel(id)}>
            <Square size={11} /> Stop
          </button>
        ) : (
          <button type="submit" disabled={!ready} className="rounded-[3px] bg-accent px-3 py-1 font-medium text-white hover:brightness-110 disabled:opacity-50">
            Search
          </button>
        )}
        <button
          type="button"
          disabled={!ready}
          title="Save this search; it appears in the sidebar"
          aria-label="Save this search"
          className="rounded-[3px] p-1.5 text-fg-2 hover:bg-bg-3 hover:text-fg-1 disabled:opacity-40"
          onClick={() => saveSearch({ providerId, path, query: query.trim(), content: content.trim() || null, matchCase, kind: content.trim() ? "files" : kind })}
        >
          <Star size={13} />
        </button>
      </form>

      <div className="flex items-center gap-2 border-b border-line px-3 py-1 text-[11.5px] text-fg-3" aria-live="polite">
        {running && <Loader2 size={12} className="shrink-0 animate-spin text-accent" aria-hidden />}
        <span className="min-w-0 truncate">
          {!state && !error && !running && (
            <>
              Searches <span className="font-mono text-fg-2">{path}</span> and every folder inside it. Name searches never open files; text searches read text and Office files up to 50 MB and skip files stored online only.
            </>
          )}
          {state && (
            <>
              {fmtCount(state.total)} found · {fmtCount(state.items)} items in {fmtCount(state.folders)} folders checked
              {(state.filesRead > 0 || state.filesSkipped > 0) && ` · ${fmtCount(state.filesRead)} files read`}
              {state.filesSkipped > 0 && <span title="Larger than 50 MB, stored online only, or unreadable"> · {fmtCount(state.filesSkipped)} skipped</span>}
              {state.status === "running" && state.current && <span className="font-mono"> · {state.current}</span>}
              {state.status === "completed" && " · done"}
              {state.status === "limited" && <span className="text-warning"> · stopped at {fmtCount(state.total)} results; narrow the search to see the rest</span>}
              {state.status === "cancelled" && <span className="text-warning"> · stopped; results are incomplete</span>}
              {state.unreadable > 0 && ` · ${fmtCount(state.unreadable)} folders couldn't be read`}
            </>
          )}
        </span>
      </div>

      {error && (
        <div role="alert" className="m-3 flex gap-2 rounded-[3px] border border-line bg-[color-mix(in_srgb,var(--danger)_10%,var(--bg-1))] p-3">
          <AlertTriangle size={15} className="mt-px shrink-0 text-danger" aria-hidden />
          <div>
            <p className="text-fg-1">{error.message}</p>
            {error.hint && <p className="mt-0.5 text-fg-2">{error.hint}</p>}
          </div>
        </div>
      )}

      <ItemCtxContext.Provider value={ctx}>
        <div ref={scrollRef} role="list" aria-label="Search results" className="relative min-h-0 flex-1 overflow-auto">
          <div style={{ height: virt.getTotalSize(), position: "relative" }}>
            {virt.getVirtualItems().map((vi) => {
              const h = hits[vi.index]!;
              const it: AnalyzerItem = { path: h.path, name: h.name, isDir: h.isDir, isLink: h.isLink };
              return (
                <BrowserMenu key={h.path} items={() => itemMenu(ctx, it)}>
                  <div
                    role="listitem"
                    tabIndex={0}
                    aria-label={h.name}
                    className="group absolute left-0 right-0 flex items-center gap-2.5 px-3 outline-none hover:bg-bg-3 focus-visible:bg-bg-3"
                    style={{ height: vi.size, transform: `translateY(${vi.start}px)` }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") openHit(providerId, h);
                      else itemKeys(ctx, it)(e);
                    }}
                    onDoubleClick={() => openHit(providerId, h)}
                  >
                    <EntryIcon entry={asEntry(h)} size={20} providerId={providerId} />
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-fg-1">{h.name}</div>
                      <div className="truncate text-[11px] text-fg-3" title={h.path}>
                        {parentOf(h.path)}
                      </div>
                      {h.snippet != null && (
                        <div className="truncate font-mono text-[11px] text-fg-2" title={h.snippet}>
                          <span className="text-fg-3">
                            line {h.line}
                            {h.matches && h.matches > 1 ? ` (+${h.matches - 1} more)` : ""}:{" "}
                          </span>
                          <Highlight text={h.snippet} needle={ran.content} matchCase={ran.matchCase} />
                        </div>
                      )}
                    </div>
                    <span className="w-28 shrink-0 text-right text-[11.5px] text-fg-3">{formatDate(h.modified)}</span>
                    <span className="w-16 shrink-0 text-right tabular-nums text-fg-2">{h.size != null ? formatBytes(h.size) : ""}</span>
                    <ItemButtons it={it} />
                  </div>
                </BrowserMenu>
              );
            })}
          </div>
          {state && state.status !== "running" && hits.length === 0 && <p className="px-3 py-3 text-fg-3">Nothing found with that name.</p>}
        </div>
      </ItemCtxContext.Provider>
    </div>
  );
}

/** Double-click / Enter: a folder opens in the file pane; a file opens its folder with it selected. */
function openHit(providerId: string, h: SearchHit) {
  if (h.isDir && !h.isLink) openLocation(providerId, h.path);
  else openFile(providerId, h.path, h.name);
}

/** The matched text in a snippet, marked. */
function Highlight({ text, needle, matchCase }: { text: string; needle: string; matchCase: boolean }) {
  if (!needle) return <>{text}</>;
  const at = (matchCase ? text : text.toLowerCase()).indexOf(matchCase ? needle : needle.toLowerCase());
  if (at < 0) return <>{text}</>;
  return (
    <>
      {text.slice(0, at)}
      <mark className="rounded-[2px] bg-accent-soft px-px text-fg-1">{text.slice(at, at + needle.length)}</mark>
      {text.slice(at + needle.length)}
    </>
  );
}
