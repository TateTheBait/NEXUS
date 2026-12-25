import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowDown, ArrowUp, FolderUp } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState, type DragEvent, type KeyboardEvent, type MouseEvent, type ReactNode } from "react";
import { EntryIcon } from "../../components/icons";
import { formatBytes, formatDate } from "../../lib/format";
import { typeLabel, type SortKey, type SortSpec } from "../../lib/sort";
import { isContainer, type Entry } from "../../types/nexus";
import { useUi } from "../../stores/ui";
import { draggedItems, dragsNatively, filesFromOutside, NEXUS_MIME, setDrag, startNativeDrag, type DragPayload } from "./dnd";
import type { PaneView, Selection } from "../../stores/workspace";
import { useThumbnail } from "../../lib/systemIcons";
import { clickSelect, moveSelect, typeAhead, UP, withoutUp } from "./selection";

interface Props {
  providerId: string;
  /** Details list or grid of tiles. */
  view: PaneView;
  /** What a screen reader calls the list. */
  label: string;
  entries: Entry[];
  /** The ".." row above everything else, unless this is the top. `target` is null where nothing can be dropped on it. */
  up: { name: string; target: string | null; go: () => void } | null;
  /** Shown below ".." when there are no entries. */
  emptyNote?: ReactNode;
  sel: Selection;
  sort: SortSpec;
  rowHeight: number;
  onSort: (s: SortSpec) => void;
  onSelect: (sel: Selection) => void;
  onOpen: (e: Entry) => void;
  /** Space bar. */
  onPreview: (e: Entry) => void;
  /** Pane-level shortcuts; return true if handled. */
  onKeyDown: (e: KeyboardEvent<HTMLDivElement>) => boolean;
  focusSignal: number;
  /** Paths being dragged when a drag starts on `entry`. */
  onDragStartEntries: (entry: Entry) => string[];
  /** Drop onto a folder row (its path) or onto the list background (null). */
  onDropInto: (target: string, drag: DragPayload, mods: { ctrl: boolean; shift: boolean }) => void;
  canDropInto: (target: string, drag: DragPayload | null) => boolean;
  /** Files dropped from another program onto a folder row. */
  onDropFiles: (target: string, files: globalThis.FileList) => void;
}

type Col = { key: SortKey; label: string; width: string; align?: "right" };

const ALL_COLS: Col[] = [
  { key: "name", label: "Name", width: "minmax(140px,1fr)" },
  { key: "modified", label: "Modified", width: "140px" },
  { key: "type", label: "Type", width: "110px" },
  { key: "size", label: "Size", width: "80px", align: "right" },
];

/** Drop lower-priority columns as the pane narrows so Name stays readable. */
export function columnsForWidth(width: number): Col[] {
  const keep: SortKey[] = width >= 540 ? ["name", "modified", "type", "size"] : width >= 400 ? ["name", "modified", "size"] : ["name", "size"];
  return ALL_COLS.filter((c) => keep.includes(c.key));
}

/** The item the keyboard is on: a bar, and a frame while the list has the keyboard. */
const CURSOR = "shadow-[inset_2px_0_0_var(--accent)] group-focus/list:outline group-focus/list:outline-1 group-focus/list:-outline-offset-1 group-focus/list:outline-accent";

/** Tile size per density (width; height adds two lines of name). */
const TILE = { 22: 96, 26: 112, 30: 136 } as Record<number, number>;

export function FileList({ providerId, view, label, entries, up, emptyNote, sel, sort, rowHeight, onSort, onSelect, onOpen, onPreview, onKeyDown, focusSignal, onDragStartEntries, onDropInto, canDropInto, onDropFiles }: Props) {
  const grid = view === "grid";
  const [dropTarget, setDropTarget] = useState<string | null>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(800);
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const ro = new ResizeObserver(([e]) => e && setWidth(e.contentRect.width));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const cols = grid ? ALL_COLS : columnsForWidth(width);
  const tileW = TILE[rowHeight] ?? 112;
  const tileH = tileW + 30;
  // Tiles per row in grid view (the list's padding is 8 px each side).
  const perRow = grid ? Math.max(1, Math.floor((width - 16) / tileW)) : 1;
  // Everything is counted with ".." as number 0.
  const off = up ? 1 : 0;
  const total = entries.length + off;
  const lineCount = grid ? Math.ceil(total / perRow) : total;
  const lineHeight = grid ? tileH : rowHeight;
  const gridTemplateColumns = cols.map((c) => c.width).join(" ");
  const selected = useMemo(() => new Set(sel.selection), [sel.selection]);
  const paths = useMemo(() => [...(off ? [UP] : []), ...entries.map((e) => e.path)], [entries, off]);
  const entryAt = (i: number): Entry | undefined => entries[i - off];
  const typed = useRef({ text: "", at: 0 });
  const virt = useVirtualizer({
    count: lineCount,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => lineHeight,
    overscan: grid ? 3 : 12,
  });

  useEffect(() => {
    virt.measure();
  }, [lineHeight, perRow, virt]);

  // Only when asked anew: a list that is merely drawn again must not take the keyboard.
  const lastFocus = useRef(focusSignal);
  useEffect(() => {
    if (focusSignal !== lastFocus.current) scrollRef.current?.focus();
    lastFocus.current = focusSignal;
  }, [focusSignal]);

  const clip = useUi((s) => s.clipboard);
  const cutPaths = useMemo(() => (clip?.mode === "cut" ? new Set(clip.paths) : null), [clip]);
  const cursorIndex = sel.cursor ? paths.indexOf(sel.cursor) : -1;
  // The list keeps the keyboard; this tells screen readers which item it is on.
  const listId = useId();
  const itemId = (idx: number) => `${listId}-${idx}`;
  const cursorLine = Math.floor(cursorIndex / perRow);
  const cursorShown = cursorIndex >= 0 && virt.getVirtualItems().some((v) => v.index === cursorLine);

  /** The Menu key and Shift+F10 mean the item the keyboard is on, not the list behind it. */
  const menuFromKeyboard = (e: MouseEvent) => {
    if (cursorIndex < 0) return false;
    e.preventDefault();
    e.stopPropagation();
    virt.scrollToIndex(cursorLine, { align: "auto" });
    requestAnimationFrame(() => {
      const at = document.getElementById(itemId(cursorIndex));
      const r = at?.getBoundingClientRect();
      if (at && r) at.dispatchEvent(new window.MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2, clientX: r.left + Math.min(40, r.width / 2), clientY: r.bottom - 4 }));
    });
    return true;
  };

  const clickRow = (ev: MouseEvent, idx: number) => {
    onSelect(withoutUp(clickSelect(paths, sel, paths[idx]!, { shift: ev.shiftKey, ctrl: ev.ctrlKey || ev.metaKey })));
  };

  const moveTo = (to: number, extend: boolean) => {
    if (total === 0) return;
    onSelect(withoutUp(moveSelect(paths, sel, to, extend)));
    const idx = Math.max(0, Math.min(total - 1, to));
    virt.scrollToIndex(Math.floor(idx / perRow), { align: "auto" });
  };

  const handleKey = (e: KeyboardEvent<HTMLDivElement>) => {
    if (onKeyDown(e)) return;
    const jump = () => {
      if (e.key.length !== 1 || e.ctrlKey || e.altKey || e.metaKey) return false;
      const now = Date.now();
      const text = now - typed.current.at < 900 ? typed.current.text + e.key : e.key;
      // Within a typed name a space is part of it.
      if (text === " ") {
        const e = entryAt(cursorIndex);
        if (e) onPreview(e);
        return true;
      }
      typed.current = { text, at: now };
      const to = typeAhead([...(off ? [""] : []), ...entries.map((x) => x.name)], cursorIndex, text);
      if (to >= 0) moveTo(to, false);
      return true;
    };
    const page = Math.max(1, Math.floor((scrollRef.current?.clientHeight ?? 300) / lineHeight) - 1) * perRow;
    // Without a cursor the arrows start at the first real item; ".." is one step above it.
    const start = Math.min(off, total - 1);
    const handled = (() => {
      switch (e.key) {
        case "ArrowDown":
          moveTo(cursorIndex < 0 ? start : Math.min(total - 1, cursorIndex + perRow), e.shiftKey);
          return true;
        case "ArrowUp":
          moveTo(cursorIndex < 0 ? start : Math.max(0, cursorIndex - perRow), e.shiftKey);
          return true;
        case "ArrowRight":
          if (!grid) return false;
          moveTo(cursorIndex < 0 ? start : cursorIndex + 1, e.shiftKey);
          return true;
        case "ArrowLeft":
          if (!grid) return false;
          moveTo(cursorIndex < 0 ? start : cursorIndex - 1, e.shiftKey);
          return true;
        case "PageDown":
          moveTo(cursorIndex + page, e.shiftKey);
          return true;
        case "PageUp":
          moveTo(cursorIndex - page, e.shiftKey);
          return true;
        case "Home":
          moveTo(0, e.shiftKey);
          return true;
        case "End":
          moveTo(total - 1, e.shiftKey);
          return true;
        case "Enter": {
          const at = entryAt(cursorIndex);
          if (at) onOpen(at);
          else if (cursorIndex >= 0) up?.go();
          return true;
        }
        case "Escape":
          onSelect({ selection: [], anchor: null, cursor: sel.cursor });
          return true;
        case "a":
          if (e.ctrlKey) {
            onSelect({ ...sel, selection: entries.map((x) => x.path) });
            return true;
          }
          return jump();
        default:
          return jump();
      }
    })();
    if (handled) e.preventDefault();
  };

  const itemState = (entry: Entry, idx: number) => ({
    isSel: selected.has(entry.path),
    isFocus: idx === cursorIndex,
    dim: !!(entry.hidden || entry.system || cutPaths?.has(entry.path)),
    isDrop: dropTarget === entry.path,
  });

  /** Mouse, drag and drop behaviour shared by rows and tiles. */
  const itemHandlers = (entry: Entry, idx: number) => ({
    id: itemId(idx),
    onMouseDown: (ev: MouseEvent) => {
      if (ev.button === 0) clickRow(ev, idx);
    },
    onDoubleClick: () => onOpen(entry),
    onContextMenu: () => {
      if (!selected.has(entry.path)) onSelect({ selection: [entry.path], anchor: entry.path, cursor: entry.path });
    },
    draggable: true,
    onDragStart: (ev: DragEvent) => {
      if (!selected.has(entry.path)) onSelect({ selection: [entry.path], anchor: entry.path, cursor: entry.path });
      const paths = onDragStartEntries(entry);
      if (dragsNatively(providerId)) {
        ev.preventDefault(); // Windows takes over from here
        startNativeDrag();
        return;
      }
      ev.dataTransfer.setData(NEXUS_MIME, JSON.stringify(paths));
      ev.dataTransfer.setData("text/plain", paths.join("\n"));
      ev.dataTransfer.effectAllowed = "all"; // "link" is for the bookmarks
    },
    onDragEnd: () => setDrag(null),
    onDragLeave: () => {
      if (dropTarget === entry.path) setDropTarget(null);
    },
    onDragOver: (ev: DragEvent) => {
      const drag = draggedItems(ev.dataTransfer);
      const outside = filesFromOutside(ev.dataTransfer);
      if (!isContainer(entry) || !(drag || outside) || !canDropInto(entry.path, drag)) return;
      ev.preventDefault();
      ev.stopPropagation();
      ev.dataTransfer.dropEffect = outside || ev.ctrlKey ? "copy" : "move";
      if (dropTarget !== entry.path) setDropTarget(entry.path);
    },
    onDrop: (ev: DragEvent) => {
      const drag = draggedItems(ev.dataTransfer);
      if (!isContainer(entry) || !(drag || filesFromOutside(ev.dataTransfer)) || !canDropInto(entry.path, drag)) return;
      ev.preventDefault();
      ev.stopPropagation();
      setDropTarget(null);
      if (!drag) onDropFiles(entry.path, ev.dataTransfer.files);
      else onDropInto(entry.path, drag, { ctrl: ev.ctrlKey, shift: ev.shiftKey });
    },
  });

  const upFocus = off === 1 && cursorIndex === 0;
  /** ".." can be opened and dropped on, but it is never selected: nothing may delete or move the folder above. */
  const upHandlers = {
    id: itemId(0),
    title: `Up to ${up?.name}`,
    "aria-label": `Up to ${up?.name}`,
    "aria-selected": false,
    onMouseDown: (ev: MouseEvent) => {
      if (ev.button === 0) clickRow(ev, 0);
    },
    onDoubleClick: () => up?.go(),
    onContextMenu: () => onSelect({ selection: [], anchor: null, cursor: UP }),
    onDragLeave: () => {
      if (dropTarget === UP) setDropTarget(null);
    },
    onDragOver: (ev: DragEvent) => {
      // Never falls through to the list: that would drop into this folder instead.
      ev.stopPropagation();
      const drag = draggedItems(ev.dataTransfer);
      const outside = filesFromOutside(ev.dataTransfer);
      if (!up?.target || !(drag || outside) || !canDropInto(up.target, drag)) return;
      ev.preventDefault();
      ev.dataTransfer.dropEffect = outside || ev.ctrlKey ? "copy" : "move";
      if (dropTarget !== UP) setDropTarget(UP);
    },
    onDrop: (ev: DragEvent) => {
      ev.stopPropagation();
      ev.preventDefault();
      setDropTarget(null);
      const drag = draggedItems(ev.dataTransfer);
      if (!up?.target || !(drag || filesFromOutside(ev.dataTransfer)) || !canDropInto(up.target, drag)) return;
      if (!drag) onDropFiles(up.target, ev.dataTransfer.files);
      else onDropInto(up.target, drag, { ctrl: ev.ctrlKey, shift: ev.shiftKey });
    },
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div
        role="group"
        aria-label="Sort by"
        style={grid ? undefined : { gridTemplateColumns }}
        className={`${grid ? "flex items-center gap-0.5 px-2" : "grid"} h-6 shrink-0 border-b border-line bg-bg-1 text-[11px] text-fg-3`}
      >
        {grid && <span className="mr-1" aria-hidden>Sort by</span>}
        {cols.map((h) => {
          const active = sort.key === h.key;
          return (
            <button
              key={h.key}
              type="button"
              aria-pressed={active}
              aria-label={active ? `${h.label}, ${sort.dir === "asc" ? "ascending" : "descending"}` : h.label}
              className={`flex items-center gap-1 px-2 hover:bg-bg-3 hover:text-fg-1 ${grid ? "h-5 rounded-[3px]" : "border-r border-line"} ${!grid && h.align === "right" ? "justify-end" : ""} ${active ? "text-fg-1" : ""} ${grid && active ? "bg-bg-3" : ""}`}
              onClick={() => onSort({ key: h.key, dir: active && sort.dir === "asc" ? "desc" : "asc" })}
            >
              {h.label}
              {active && (sort.dir === "asc" ? <ArrowUp size={11} aria-hidden /> : <ArrowDown size={11} aria-hidden />)}
            </button>
          );
        })}
      </div>
      <div
        ref={scrollRef}
        role="grid"
        aria-label={label}
        aria-activedescendant={cursorShown ? itemId(cursorIndex) : undefined}
        aria-multiselectable
        aria-rowcount={lineCount}
        tabIndex={0}
        className={`group/list relative min-h-0 flex-1 overflow-auto ${cursorIndex < 0 ? "" : "outline-none!"}`}
        onKeyDown={handleKey}
        onMouseDown={(e) => {
          if (e.target === e.currentTarget) onSelect({ selection: [], anchor: null, cursor: null });
        }}
        onContextMenu={(e) => {
          if (e.target !== e.currentTarget || (e.button !== 2 && menuFromKeyboard(e))) return;
          onSelect({ selection: [], anchor: null, cursor: null });
        }}
      >
        <div style={{ height: virt.getTotalSize(), position: "relative" }}>
          {virt.getVirtualItems().map((vi) => {
            if (grid) {
              const first = vi.index * perRow;
              return (
                <div
                  key={vi.key}
                  role="row"
                  aria-rowindex={vi.index + 1}
                  className="absolute left-2 right-2 flex"
                  style={{ height: vi.size, transform: `translateY(${vi.start}px)` }}
                  // Empty space between tiles clears the selection, like the list background.
                  onMouseDown={(e) => {
                    if (e.target === e.currentTarget && e.button === 0) onSelect({ selection: [], anchor: null, cursor: null });
                  }}
                  onContextMenu={(e) => {
                    if (e.target === e.currentTarget) onSelect({ selection: [], anchor: null, cursor: null });
                  }}
                >
                  {paths.slice(first, first + perRow).map((path, j) => {
                    const idx = first + j;
                    const entry = entryAt(idx);
                    if (!entry)
                      return (
                        <div
                          key={path}
                          role="gridcell"
                          className={`m-0.5 flex flex-col items-center gap-1 rounded-[4px] px-1 pt-2 text-fg-1 hover:bg-bg-3 ${upFocus ? "outline outline-1 -outline-offset-1 outline-accent" : ""} ${dropTarget === UP ? "outline outline-2 -outline-offset-2 outline-accent" : ""}`}
                          style={{ width: tileW - 4, height: tileH - 4 }}
                          {...upHandlers}
                        >
                          <div className="flex shrink-0 items-center justify-center" style={{ width: tileW - 40, height: tileW - 40 }}>
                            <FolderUp size={Math.round((tileW - 40) * 0.6)} strokeWidth={1.25} className="text-fg-2" aria-hidden />
                          </div>
                          <span className="text-[11.5px] leading-[1.3]">..</span>
                        </div>
                      );
                    const st = itemState(entry, idx);
                    return (
                      <div
                        key={entry.path}
                        role="gridcell"
                        aria-selected={st.isSel}
                        title={entry.name}
                        className={`m-0.5 flex flex-col items-center gap-1 rounded-[4px] px-1 pt-2 text-fg-1 ${st.isSel ? "bg-accent-soft" : "hover:bg-bg-3"} ${
                          st.isFocus ? "outline outline-1 -outline-offset-1 outline-accent" : ""
                        } ${st.dim ? "opacity-80" : ""} ${st.isDrop ? "outline outline-2 -outline-offset-2 outline-accent" : ""}`}
                        style={{ width: tileW - 4, height: tileH - 4 }}
                        {...itemHandlers(entry, idx)}
                      >
                        <Tile providerId={providerId} entry={entry} size={tileW - 40} />
                        <span className="line-clamp-2 w-full break-words text-center text-[11.5px] leading-[1.3]">{entry.name}</span>
                      </div>
                    );
                  })}
                </div>
              );
            }
            const entry = entryAt(vi.index);
            if (!entry)
              return (
                <div
                  key={UP}
                  role="row"
                  aria-rowindex={1}
                  className={`absolute left-0 right-0 flex items-center gap-2 bg-[color-mix(in_srgb,var(--bg-1)_92%,var(--bg-2))] px-2 text-fg-1 hover:bg-bg-3 ${upFocus ? CURSOR : ""} ${
                    dropTarget === UP ? "outline outline-2 -outline-offset-2 outline-accent" : ""
                  }`}
                  style={{ height: vi.size, transform: `translateY(${vi.start}px)` }}
                  {...upHandlers}
                >
                  <FolderUp size={16} strokeWidth={1.75} className="shrink-0 text-fg-2" aria-hidden />
                  <span role="gridcell">..</span>
                </div>
              );
            const st = itemState(entry, vi.index);
            return (
              <div
                key={entry.path}
                role="row"
                aria-rowindex={vi.index + 1}
                aria-selected={st.isSel}
                className={`absolute left-0 right-0 grid items-center text-fg-1 ${
                  st.isSel ? "bg-accent-soft" : vi.index % 2 ? "bg-bg-1" : "bg-[color-mix(in_srgb,var(--bg-1)_92%,var(--bg-2))]"
                } ${st.isSel ? "" : "hover:bg-bg-3"} ${st.isFocus ? CURSOR : ""} ${st.dim ? "opacity-80" : ""} ${
                  st.isDrop ? "outline outline-2 -outline-offset-2 outline-accent" : ""
                }`}
                style={{ height: vi.size, transform: `translateY(${vi.start}px)`, gridTemplateColumns }}
                {...itemHandlers(entry, vi.index)}
              >
                {cols.map((c) => (
                  <Cell key={c.key} col={c.key} entry={entry} providerId={providerId} />
                ))}
              </div>
            );
          })}
        </div>
        {entries.length === 0 && emptyNote}
      </div>
    </div>
  );
}

/** Thumbnail for images, otherwise the (Windows or built-in) icon. */
function Tile({ providerId, entry, size }: { providerId: string; entry: Entry; size: number }) {
  const px = Math.round(size * (window.devicePixelRatio || 1));
  const thumb = useThumbnail(providerId, entry, px, true);
  return (
    <div className="flex shrink-0 items-center justify-center" style={{ width: size, height: size }}>
      {thumb.url ? (
        <img src={thumb.url} alt="" draggable={false} className="max-h-full max-w-full rounded-[2px] object-contain shadow-sm" />
      ) : (
        <EntryIcon entry={entry} size={Math.round(size * 0.75)} providerId={providerId} />
      )}
    </div>
  );
}

function Cell({ col, entry, providerId }: { col: SortKey; entry: Entry; providerId: string }) {
  switch (col) {
    case "name":
      return (
        <div role="gridcell" className="flex min-w-0 items-center gap-2 px-2">
          <EntryIcon entry={entry} size={16} providerId={providerId} />
          <span className="truncate" title={entry.name}>
            {entry.name}
          </span>
        </div>
      );
    case "modified":
      return (
        <div role="gridcell" className="truncate px-2 text-[12px] tabular-nums text-fg-2">
          {formatDate(entry.modified)}
        </div>
      );
    case "type":
      return (
        <div role="gridcell" className="truncate px-2 text-[12px] text-fg-2">
          {typeLabel(entry)}
        </div>
      );
    case "size":
      return (
        <div role="gridcell" className="truncate px-2 text-right text-[12px] tabular-nums text-fg-2">
          {entry.size != null ? formatBytes(entry.size) : ""}
        </div>
      );
  }
}
