import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowDown, ArrowUp } from "lucide-react";
import { useEffect, useRef, useState, type KeyboardEvent, type MouseEvent } from "react";
import { EntryIcon } from "../../components/icons";
import { formatBytes, formatDate } from "../../lib/format";
import { typeLabel, type SortKey, type SortSpec } from "../../lib/sort";
import { isContainer, type Entry } from "../../types/nexus";
import { useUi } from "../../stores/ui";
import { NEXUS_MIME, setDrag } from "./dnd";
import type { Selection } from "../../stores/workspace";
import { clickSelect, moveSelect } from "./selection";

interface Props {
  entries: Entry[];
  sel: Selection;
  sort: SortSpec;
  rowHeight: number;
  onSort: (s: SortSpec) => void;
  onSelect: (sel: Selection) => void;
  onOpen: (e: Entry) => void;
  /** Pane-level shortcuts; return true if handled. */
  onKeyDown: (e: KeyboardEvent<HTMLDivElement>) => boolean;
  focusSignal: number;
  /** Paths being dragged when a drag starts on `entry`. */
  onDragStartEntries: (entry: Entry) => string[];
  /** Drop onto a folder row (its path) or onto the list background (null). */
  onDropInto: (target: string, mods: { ctrl: boolean; shift: boolean }) => void;
  canDropInto: (target: string) => boolean;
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

export function FileList({ entries, sel, sort, rowHeight, onSort, onSelect, onOpen, onKeyDown, focusSignal, onDragStartEntries, onDropInto, canDropInto }: Props) {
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
  const cols = columnsForWidth(width);
  const gridTemplateColumns = cols.map((c) => c.width).join(" ");
  const selected = new Set(sel.selection);
  const paths = entries.map((e) => e.path);
  const virt = useVirtualizer({
    count: entries.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => rowHeight,
    overscan: 12,
  });

  useEffect(() => {
    virt.measure();
  }, [rowHeight, virt]);

  useEffect(() => {
    if (focusSignal > 0) scrollRef.current?.focus();
  }, [focusSignal]);

  const clip = useUi((s) => s.clipboard);
  const cutPaths = clip?.mode === "cut" ? new Set(clip.paths) : null;
  const cursorIndex = sel.cursor ? paths.indexOf(sel.cursor) : -1;

  const clickRow = (ev: MouseEvent, idx: number) => {
    onSelect(clickSelect(paths, sel, paths[idx]!, { shift: ev.shiftKey, ctrl: ev.ctrlKey || ev.metaKey }));
  };

  const moveTo = (to: number, extend: boolean) => {
    if (entries.length === 0) return;
    onSelect(moveSelect(paths, sel, to, extend));
    virt.scrollToIndex(Math.max(0, Math.min(entries.length - 1, to)), { align: "auto" });
  };

  const handleKey = (e: KeyboardEvent<HTMLDivElement>) => {
    if (onKeyDown(e)) return;
    const page = Math.max(1, Math.floor((scrollRef.current?.clientHeight ?? 300) / rowHeight) - 1);
    const handled = (() => {
      switch (e.key) {
        case "ArrowDown":
          moveTo(cursorIndex + 1, e.shiftKey);
          return true;
        case "ArrowUp":
          moveTo(cursorIndex < 0 ? 0 : cursorIndex - 1, e.shiftKey);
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
          moveTo(entries.length - 1, e.shiftKey);
          return true;
        case "Enter":
          if (cursorIndex >= 0) onOpen(entries[cursorIndex]!);
          return true;
        case "Escape":
          onSelect({ selection: [], anchor: null, cursor: sel.cursor });
          return true;
        case "a":
          if (e.ctrlKey) {
            onSelect({ ...sel, selection: paths });
            return true;
          }
          return false;
        default:
          return false;
      }
    })();
    if (handled) e.preventDefault();
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div role="row" style={{ gridTemplateColumns }} className={`grid h-6 shrink-0 border-b border-line bg-bg-1 text-[11px] text-fg-3`}>
        {cols.map((h) => {
          const active = sort.key === h.key;
          return (
            <button
              key={h.key}
              type="button"
              role="columnheader"
              aria-sort={active ? (sort.dir === "asc" ? "ascending" : "descending") : "none"}
              className={`flex items-center gap-1 border-r border-line px-2 hover:bg-bg-3 hover:text-fg-1 ${h.align === "right" ? "justify-end" : ""} ${active ? "text-fg-1" : ""}`}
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
        aria-label="Files"
        aria-multiselectable
        aria-rowcount={entries.length}
        tabIndex={0}
        className="relative min-h-0 flex-1 overflow-auto outline-none"
        onKeyDown={handleKey}
        onMouseDown={(e) => {
          if (e.target === e.currentTarget) onSelect({ selection: [], anchor: null, cursor: null });
        }}
        onContextMenu={(e) => {
          if (e.target === e.currentTarget) onSelect({ selection: [], anchor: null, cursor: null });
        }}
      >
        <div style={{ height: virt.getTotalSize(), position: "relative" }}>
          {virt.getVirtualItems().map((vi) => {
            const entry = entries[vi.index]!;
            const isSel = selected.has(entry.path);
            const isFocus = vi.index === cursorIndex;
            return (
              <div
                key={entry.path}
                role="row"
                aria-rowindex={vi.index + 1}
                aria-selected={isSel}
                className={`absolute left-0 right-0 grid items-center text-fg-1 ${
                  isSel ? "bg-accent-soft" : vi.index % 2 ? "bg-bg-1" : "bg-[color-mix(in_srgb,var(--bg-1)_92%,var(--bg-2))]"
                } ${isSel ? "" : "hover:bg-bg-3"} ${isFocus ? "shadow-[inset_2px_0_0_var(--accent)]" : ""} ${
                  entry.hidden || entry.system || cutPaths?.has(entry.path) ? "opacity-55" : ""
                } ${dropTarget === entry.path ? "outline outline-2 -outline-offset-2 outline-accent" : ""}`}
                style={{ height: vi.size, transform: `translateY(${vi.start}px)`, gridTemplateColumns }}
                onMouseDown={(ev) => {
                  if (ev.button === 0) clickRow(ev, vi.index);
                }}
                onDoubleClick={() => onOpen(entry)}
                onContextMenu={() => {
                  if (!selected.has(entry.path)) onSelect({ selection: [entry.path], anchor: entry.path, cursor: entry.path });
                }}
                draggable
                onDragStart={(ev) => {
                  if (!selected.has(entry.path)) onSelect({ selection: [entry.path], anchor: entry.path, cursor: entry.path });
                  const paths = onDragStartEntries(entry);
                  ev.dataTransfer.setData(NEXUS_MIME, JSON.stringify(paths));
                  ev.dataTransfer.setData("text/plain", paths.join("\n"));
                  ev.dataTransfer.effectAllowed = "copyMove";
                }}
                onDragEnd={() => setDrag(null)}
                onDragLeave={() => {
                  if (dropTarget === entry.path) setDropTarget(null);
                }}
                onDragOver={(ev) => {
                  if (!isContainer(entry) || !ev.dataTransfer.types.includes(NEXUS_MIME) || !canDropInto(entry.path)) return;
                  ev.preventDefault();
                  ev.stopPropagation();
                  ev.dataTransfer.dropEffect = ev.ctrlKey ? "copy" : "move";
                  if (dropTarget !== entry.path) setDropTarget(entry.path);
                }}
                onDrop={(ev) => {
                  if (!isContainer(entry) || !canDropInto(entry.path)) return;
                  ev.preventDefault();
                  ev.stopPropagation();
                  setDropTarget(null);
                  onDropInto(entry.path, { ctrl: ev.ctrlKey, shift: ev.shiftKey });
                }}
              >
                {cols.map((c) => (
                  <Cell key={c.key} col={c.key} entry={entry} />
                ))}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}

function Cell({ col, entry }: { col: SortKey; entry: Entry }) {
  switch (col) {
    case "name":
      return (
        <div role="gridcell" className="flex min-w-0 items-center gap-2 px-2">
          <EntryIcon entry={entry} />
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
