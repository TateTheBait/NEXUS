import { useVirtualizer } from "@tanstack/react-virtual";
import { Choices } from "../../components/ui";
import type { IDockviewPanelProps } from "dockview-react";
import { AlertTriangle, ArrowLeft, ArrowLeftRight, ArrowRight, FolderOpen, Loader2, RefreshCw, Square } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { formatBytes, formatDate } from "../../lib/format";
import { api } from "../../lib/ipc";
import { confirmDialog, toast, toastError } from "../../stores/ui";
import type { CompareRow, CompareSide, CompareUpdate, Diff, NexusError } from "../../types/nexus";
import { openLocation, type CompareParams } from "../workspace/dock";
import { DIFF_LABEL, FILTERS, joinRel, matches, planCopy, type Direction, type Filter } from "./compare";

const ROW = 30;
const n = (x: number) => x.toLocaleString();

/** Colour per difference; the label always says it in words too. */
const TONE: Record<Diff, string> = {
  same: "text-fg-3",
  left_only: "text-accent-text",
  right_only: "text-accent-text",
  left_newer: "text-warning",
  right_newer: "text-warning",
  different: "text-warning",
  kind_mismatch: "text-danger",
  skipped: "text-fg-3",
};

/** Two folders, on any providers, side by side: what is only on one side, what changed, what is the same. */
export function ComparePanel(props: IDockviewPanelProps<CompareParams>) {
  const { left, right } = props.params;
  const [content, setContent] = useState(props.params.content ?? false);
  const [filter, setFilter] = useState<Filter>("differences");
  const [id, setId] = useState<number | null>(null);
  const [state, setState] = useState<CompareUpdate | null>(null);
  const [rows, setRows] = useState<CompareRow[]>([]);
  const [error, setError] = useState<NexusError | null>(null);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const idRef = useRef<number | null>(null);
  const scrollRef = useRef<HTMLDivElement>(null);

  useEffect(() => () => void (idRef.current != null && api.compareClose(idRef.current)), []);

  const run = async () => {
    if (idRef.current != null) api.compareClose(idRef.current).catch(() => {});
    idRef.current = null;
    setId(null);
    setError(null);
    setRows([]);
    setState(null);
    setSelected(new Set());
    try {
      const nid = await api.compareStart(left.providerId, left.path, right.providerId, right.path, { content });
      idRef.current = nid;
      setId(nid);
      props.api.updateParameters({ ...props.params, content });
    } catch (e) {
      setError(e as NexusError);
    }
  };

  useEffect(() => {
    run();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (id == null) return;
    let live = true;
    let from = 0;
    const tick = async () => {
      try {
        const u = await api.compareUpdate(id, from);
        if (!live) return;
        from += u.rows.length;
        if (u.rows.length) setRows((r) => r.concat(u.rows));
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

  const counts = useMemo(() => {
    const c = Object.fromEntries(FILTERS.map((f) => [f.id, 0])) as Record<Filter, number>;
    for (const r of rows) for (const f of FILTERS) if (matches(f.id, r.diff)) c[f.id]++;
    return c;
  }, [rows]);
  const shown = useMemo(() => rows.filter((r) => matches(filter, r.diff)), [rows, filter]);
  const picked = useMemo(() => shown.filter((r) => selected.has(r.rel)), [shown, selected]);
  const running = state?.status === "running" || (id != null && !state);

  const virt = useVirtualizer({ count: shown.length, getScrollElement: () => scrollRef.current, estimateSize: () => ROW, overscan: 12 });

  const toggle = (rel: string) =>
    setSelected((s) => {
      const next = new Set(s);
      if (next.has(rel)) next.delete(rel);
      else next.add(rel);
      return next;
    });
  const allShown = shown.length > 0 && picked.length === shown.length;

  const copy = async (dir: Direction) => {
    const plan = planCopy(picked, dir, left, right);
    const count = plan.groups.reduce((a, g) => a + g.sources.length, 0);
    const [from, to] = dir === "to_right" ? [left, right] : [right, left];
    if (count === 0) {
      toast({ tone: "info", title: "Nothing to copy that way", body: "The selected items aren't on that side, are the same already, or are a file on one side and a folder on the other." });
      return;
    }
    const ok = await confirmDialog({
      title: dir === "to_right" ? "Copy to the right" : "Copy to the left",
      body: `Copy ${n(count)} item${count === 1 ? "" : "s"} from ${from.path} to ${to.path}?`,
      details: [
        ...(plan.replaces ? [`${n(plan.replaces)} will replace the item with the same name on the other side.`] : []),
        ...(plan.ignored ? [`${n(plan.ignored)} selected item${plan.ignored === 1 ? " is" : "s are"} left out (not on this side, already the same, or file vs folder).`] : []),
        "Copies run in Transfers and are verified there. Nothing is deleted.",
      ],
      confirmLabel: plan.replaces ? "Copy and replace" : "Copy",
      destructive: plan.replaces > 0,
    });
    if (!ok) return;
    try {
      for (const g of plan.groups) await api.transferStart("copy", from.providerId, g.sources, to.providerId, g.destination, plan.replaces ? "replace" : "ask");
      toast({ tone: "info", title: "Copying", body: "Follow it in Transfers, then compare again to check." });
    } catch (e) {
      toastError(e, "Couldn't start the copy");
    }
  };

  return (
    <div className="flex h-full flex-col bg-bg-1 text-[12.5px]">
      <div className="flex flex-wrap items-center gap-2 border-b border-line bg-bg-2 px-3 py-1.5">
        <SideLabel side={left} />
        <ArrowLeftRight size={13} className="shrink-0 text-fg-3" aria-hidden />
        <SideLabel side={right} />
        <label className="ml-auto flex items-center gap-1 text-fg-2" title="Read same-size files and compare their bytes, instead of trusting size and time">
          <input type="checkbox" className="accent-[var(--accent)]" checked={content} onChange={(e) => setContent(e.target.checked)} />
          Compare contents
        </label>
        {running ? (
          <button type="button" className="flex items-center gap-1 rounded-[3px] border border-line-strong px-2 py-1 text-fg-1 hover:bg-bg-3" onClick={() => id != null && api.compareCancel(id)}>
            <Square size={11} /> Stop
          </button>
        ) : (
          <button type="button" className="flex items-center gap-1 rounded-[3px] bg-accent-fill px-3 py-1 font-medium text-white hover:brightness-90" onClick={run}>
            <RefreshCw size={12} /> Compare again
          </button>
        )}
      </div>

      <div className="flex flex-wrap items-center gap-1 border-b border-line px-3 py-1">
        <Choices role="radiogroup" aria-label="Show" className="contents">
        {FILTERS.map((f) => (
          <button
            key={f.id}
            type="button"
            role="radio"
            aria-checked={filter === f.id}
            className={`rounded-[3px] px-2 py-0.5 ${filter === f.id ? "bg-accent-soft text-fg-1" : "text-fg-2 hover:bg-bg-3"}`}
            onClick={() => setFilter(f.id)}
          >
            {f.label} <span className="tabular-nums text-fg-3">{n(counts[f.id])}</span>
          </button>
        ))}
        </Choices>
        <div className="ml-auto flex items-center gap-1">
          <span className="text-fg-3">{picked.length ? `${n(picked.length)} selected` : "Select rows to copy"}</span>
          <button type="button" disabled={!picked.length || running} className="flex items-center gap-1 rounded-[3px] border border-line-strong px-2 py-0.5 text-fg-1 hover:bg-bg-3 disabled:opacity-40" onClick={() => copy("to_left")}>
            <ArrowLeft size={12} /> Copy to left
          </button>
          <button type="button" disabled={!picked.length || running} className="flex items-center gap-1 rounded-[3px] border border-line-strong px-2 py-0.5 text-fg-1 hover:bg-bg-3 disabled:opacity-40" onClick={() => copy("to_right")}>
            Copy to right <ArrowRight size={12} />
          </button>
        </div>
      </div>

      <div className="flex items-center gap-2 border-b border-line px-3 py-1 text-[11.5px] text-fg-3" aria-live="polite">
        {running && <Loader2 size={12} className="shrink-0 animate-spin text-accent-text" aria-hidden />}
        <span className="min-w-0 truncate">
          {state ? (
            <>
              {n(state.files)} files in {n(state.folders)} folders
              {state.bytesCompared > 0 && ` · ${formatBytes(state.bytesCompared)} read`}
              {state.status === "running" && state.current && <span className="font-mono"> · {state.current}</span>}
              {state.status === "done" && ` · done in ${(state.elapsedMs / 1000).toFixed(1)} s`}
              {state.status === "cancelled" && <span className="text-warning"> · stopped; the list is incomplete</span>}
              {!content && state.status === "done" && " · same size and time counts as the same"}
            </>
          ) : (
            !error && "Starting…"
          )}
        </span>
      </div>

      {error && <Problem title={error.message} body={error.hint} />}
      {state && state.unreadable.length > 0 && (
        <Problem title={`${n(state.unreadable.length)} folder${state.unreadable.length === 1 ? "" : "s"} couldn't be read, so their contents aren't compared.`} body={state.unreadable.slice(0, 3).join(" · ")} />
      )}

      <div className="flex items-center gap-2 border-b border-line bg-bg-2 px-3 py-1 text-[11px] uppercase tracking-wide text-fg-3">
        <input
          type="checkbox"
          aria-label="Select all shown"
          className="accent-[var(--accent)]"
          checked={allShown}
          onChange={() => setSelected(allShown ? new Set() : new Set(shown.map((r) => r.rel)))}
        />
        <span className="min-w-36 flex-1">Item</span>
        <span className="w-44 min-w-0 text-right">Left</span>
        <span className="w-24 shrink-0 text-center">Status</span>
        <span className="w-44 min-w-0">Right</span>
      </div>
      <div ref={scrollRef} role="list" aria-label="Comparison" className="relative min-h-0 flex-1 overflow-auto">
        <div style={{ height: virt.getTotalSize(), position: "relative" }}>
          {virt.getVirtualItems().map((vi) => {
            const r = shown[vi.index]!;
            const isDir = (r.left ?? r.right)?.isDir;
            return (
              <div
                key={r.rel}
                role="listitem"
                className="group absolute left-0 right-0 flex items-center gap-2 px-3 hover:bg-bg-3"
                style={{ height: vi.size, transform: `translateY(${vi.start}px)` }}
                title={r.note ?? undefined}
              >
                <input type="checkbox" aria-label={`Select ${r.rel}`} className="accent-[var(--accent)]" checked={selected.has(r.rel)} onChange={() => toggle(r.rel)} />
                <span className="min-w-36 flex-1 truncate font-mono text-[12px] text-fg-1" title={r.rel}>
                  {r.rel}
                  {isDir ? "/" : ""}
                </span>
                <SideCell s={r.left} align="right" onOpen={() => openParent(left, r.rel)} />
                <span className={`w-24 shrink-0 text-center text-[11.5px] ${TONE[r.diff]}`}>{DIFF_LABEL[r.diff]}</span>
                <SideCell s={r.right} align="left" onOpen={() => openParent(right, r.rel)} />
              </div>
            );
          })}
        </div>
        {state && state.status !== "running" && shown.length === 0 && (
          <p className="px-3 py-3 text-fg-3">{rows.length === 0 ? "Both folders are empty." : filter === "differences" ? "No differences: the two folders match." : "Nothing in this group."}</p>
        )}
      </div>
    </div>
  );
}

function openParent(side: CompareParams["left"], rel: string) {
  const parent = rel.includes("/") ? rel.slice(0, rel.lastIndexOf("/")) : "";
  openLocation(side.providerId, joinRel(side.providerId, side.path, parent), true);
}

function SideLabel({ side }: { side: CompareParams["left"] }) {
  return (
    <button
      type="button"
      className="flex min-w-0 max-w-[40%] items-center gap-1 rounded-[3px] px-1.5 py-0.5 font-mono text-[12px] text-fg-1 hover:bg-bg-3"
      title={`Open ${side.path}`}
      onClick={() => openLocation(side.providerId, side.path, true)}
    >
      <FolderOpen size={13} className="shrink-0 text-fg-3" aria-hidden />
      <span className="truncate">{side.path}</span>
    </button>
  );
}

function SideCell({ s, align, onOpen }: { s: CompareSide | null; align: "left" | "right"; onOpen: () => void }) {
  if (!s) return <span className={`w-44 min-w-0 text-fg-3 ${align === "right" ? "text-right" : ""}`}>—</span>;
  const text = s.isDir ? "folder" : `${s.size != null ? formatBytes(s.size) : ""} · ${formatDate(s.modified)}`;
  return (
    <button type="button" onDoubleClick={onOpen} title={`${text}\nDouble-click to open its folder`} className={`w-44 min-w-0 truncate text-[11.5px] text-fg-2 ${align === "right" ? "text-right" : "text-left"}`}>
      {text}
    </button>
  );
}

function Problem({ title, body }: { title: string; body?: string | null }) {
  return (
    <div role="alert" className="mx-3 my-2 flex gap-2 rounded-[3px] border border-line bg-[color-mix(in_srgb,var(--danger)_10%,var(--bg-1))] p-2.5">
      <AlertTriangle size={15} className="mt-px shrink-0 text-danger" aria-hidden />
      <div className="min-w-0">
        <p className="text-fg-1">{title}</p>
        {body && <p className="mt-0.5 truncate text-fg-2">{body}</p>}
      </div>
    </div>
  );
}
