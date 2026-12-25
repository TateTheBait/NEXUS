import { listen } from "@tauri-apps/api/event";
import { Choices } from "../../components/ui";
import type { IDockviewPanelProps } from "dockview-react";
import { AlertTriangle, ChevronRight, Copy, Link2, Loader2, PieChart, RotateCcw, Square } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { formatBytes, formatDate } from "../../lib/format";
import { api } from "../../lib/ipc";
import { baseName, parentOf } from "../../lib/paths";
import { toastError } from "../../stores/ui";
import type { AnalyzedFile, CategoryTotal, DuplicateReport, FileCategory, NexusError, ScanProgress, TreeNode } from "../../types/nexus";
import { BrowserMenu } from "../browser/BrowserMenu";
import { useCapabilities } from "../queries";
import type { AnalyzerParams } from "../workspace/dock";
import { ItemButtons, ItemCtxContext, itemKeys, itemMenu, useItemCtx, type AnalyzerItem, type ItemCtx } from "../items/itemActions";
import { Treemap } from "./Treemap";
import { CATEGORY_LABEL, categoryVar } from "./colors";

type Tab = "map" | "largest" | "types" | "duplicates";
const TABS: { id: Tab; label: string }[] = [
  { id: "map", label: "Map" },
  { id: "largest", label: "Largest files" },
  { id: "types", label: "File types" },
  { id: "duplicates", label: "Duplicates" },
];

const fmtCount = (n: number) => n.toLocaleString();
const fmtTime = (ms: number) => (ms < 1000 ? `${ms} ms` : ms < 60_000 ? `${(ms / 1000).toFixed(1)} s` : `${Math.floor(ms / 60_000)} min ${Math.round((ms % 60_000) / 1000)} s`);

export function AnalyzerPanel(props: IDockviewPanelProps<AnalyzerParams>) {
  const { providerId, path } = props.params;
  const [scanId, setScanId] = useState<number | null>(null);
  const [progress, setProgress] = useState<ScanProgress | null>(null);
  const [startError, setStartError] = useState<NexusError | null>(null);
  const [tab, setTab] = useState<Tab>("map");
  const [scannedAt, setScannedAt] = useState<number | null>(null);
  const scanRef = useRef<number | null>(null);
  const begun = useRef(false);

  const attach = (id: number, p: ScanProgress) => {
    scanRef.current = id;
    setScanId(id);
    setProgress(p);
  };

  const start = async () => {
    // An explicit new scan replaces this tab's previous one.
    if (scanRef.current != null) api.analyzerClose(scanRef.current).catch(() => {});
    scanRef.current = null;
    setStartError(null);
    setProgress(null);
    setScannedAt(null);
    try {
      const id = await api.analyzerStart(providerId, path);
      // Remember the scan in the tab itself: the panel may be re-created (layout
      // changes, moving to another window) and must find the same scan again.
      props.api.updateParameters({ ...props.params, autoStart: false, scanId: id });
      attach(id, await api.analyzerProgress(id));
    } catch (e) {
      setStartError(e as NexusError);
    }
  };

  useEffect(() => {
    const un = listen<ScanProgress>("analyzer://progress", (ev) => {
      if (ev.payload.id === scanRef.current) {
        setProgress(ev.payload);
        if (ev.payload.status === "completed") setScannedAt((t) => t ?? Date.now());
      }
    });
    if (!begun.current) {
      begun.current = true;
      const { scanId: existing, autoStart } = props.params;
      if (existing != null) {
        api.analyzerProgress(existing).then(
          (p) => {
            // Only a scan of this tab's own folder (ids from an earlier run may be reused).
            if (p.providerId === providerId && p.root.toLowerCase() === path.toLowerCase()) attach(existing, p);
            else if (autoStart) start();
          },
          // The scan is gone (e.g. NEXUS restarted): offer a new one, or start it if asked to.
          () => {
            if (autoStart) start();
          },
        );
      } else if (autoStart) {
        start();
      }
    }
    // Scans are freed when the tab is closed (see Workspace), not when this view unmounts.
    return () => {
      un.then((f) => f());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // A scan may complete before the listener catches its final event.
  useEffect(() => {
    if (progress?.status !== "scanning" || scanId == null) return;
    const t = window.setInterval(() => {
      api.analyzerProgress(scanId).then((p) => {
        setProgress(p);
        if (p.status === "completed") setScannedAt((x) => x ?? Date.now());
      }, () => {});
    }, 1000);
    return () => window.clearInterval(t);
  }, [progress?.status, scanId]);

  const done = progress?.status === "completed" && scanId != null;
  const caps = useCapabilities(providerId, path);
  // Bumped when an item is deleted or renamed here, so every view re-reads the analysis.
  const [rev, setRev] = useState(0);
  const changed = (id: number) => {
    setRev((r) => r + 1);
    // Keep the header totals in step with the analysis.
    api.analyzerProgress(id).then((p) => setProgress(p), () => {});
  };
  const [category, setCategory] = useState<FileCategory | "">("");
  const ctx = useMemo<ItemCtx | null>(
    () =>
      scanId == null
        ? null
        : {
            providerId,
            recycleAvailable: caps.data?.delete?.level === "native",
            onDeleted: async (paths) => {
              try {
                await api.analyzerForget(scanId, paths);
              } finally {
                changed(scanId);
              }
            },
            onRenamed: async (path, name) => {
              try {
                await api.analyzerRenamed(scanId, path, name);
              } finally {
                changed(scanId);
              }
            },
          },
    [scanId, providerId, caps.data],
  );

  return (
    <div className="flex h-full flex-col bg-bg-1 text-[12.5px]">
      <header className="flex items-center gap-2 border-b border-line bg-bg-2 px-3 py-1.5">
        <PieChart size={14} className="shrink-0 text-analysis" aria-hidden />
        <div className="min-w-0 flex-1">
          <div className="truncate font-medium text-fg-1" title={path}>
            {path}
          </div>
          <ScanSummary p={progress} scannedAt={scannedAt} />
        </div>
        {progress?.status === "scanning" ? (
          <button type="button" className="flex items-center gap-1 rounded-[3px] border border-line-strong px-2 py-0.5 text-fg-1 hover:bg-bg-3" onClick={() => scanId != null && api.analyzerCancel(scanId)}>
            <Square size={11} /> Stop
          </button>
        ) : (
          <button type="button" className="flex items-center gap-1 rounded-[3px] border border-line-strong px-2 py-0.5 text-fg-1 hover:bg-bg-3" onClick={start}>
            <RotateCcw size={11} /> {progress ? "Scan again" : "Scan"}
          </button>
        )}
      </header>

      {startError && <ErrorBox e={startError} />}
      {!progress && !startError && (
        <div className="flex flex-1 flex-col items-center justify-center gap-2 text-fg-3">
          <PieChart size={26} strokeWidth={1.4} aria-hidden />
          <p>See what is using space in this folder.</p>
          <button type="button" className="rounded-[3px] bg-accent-fill px-3 py-1 font-medium text-white hover:brightness-90" onClick={start}>
            Scan {baseName(path) || path}
          </button>
        </div>
      )}
      {progress?.status === "scanning" && <Scanning p={progress} />}
      {progress?.status === "failed" && progress.error && <ErrorBox e={progress.error} />}
      {progress?.status === "cancelled" && <p className="p-4 text-fg-2">The scan was stopped. Nothing is shown from a partial scan, so the totals can't mislead. Scan again when ready.</p>}

      {done && (
        <>
          <Choices role="tablist" aria-label="Analysis views" className="flex gap-0.5 border-b border-line px-2">
            {TABS.map((t) => (
              <button
                key={t.id}
                role="tab"
                aria-selected={tab === t.id}
                className={`border-b-2 px-2.5 py-1.5 ${tab === t.id ? "border-analysis text-fg-1" : "border-transparent text-fg-2 hover:text-fg-1"}`}
                onClick={() => setTab(t.id)}
              >
                {t.label}
              </button>
            ))}
          </Choices>
          <div className="min-h-0 flex-1">
            <ItemCtxContext.Provider value={ctx}>
              {tab === "map" && <MapView scanId={scanId} rev={rev} />}
              {tab === "largest" && <LargestView scanId={scanId} rev={rev} category={category} setCategory={setCategory} />}
              {tab === "types" && (
                <TypesView
                  scanId={scanId}
                  rev={rev}
                  onPick={(c) => {
                    setCategory(c);
                    setTab("largest");
                  }}
                />
              )}
              {tab === "duplicates" && <DuplicatesView scanId={scanId} rev={rev} />}
            </ItemCtxContext.Provider>
          </div>
          {progress.issueCount > 0 && <Issues p={progress} />}
        </>
      )}
    </div>
  );
}

function ScanSummary({ p, scannedAt }: { p: ScanProgress | null; scannedAt: number | null }) {
  if (!p) return <div className="text-[11.5px] text-fg-3">Not scanned yet</div>;
  const parts = [`${formatBytes(p.bytes)}`, `${fmtCount(p.files)} files`, `${fmtCount(p.dirs)} folders`];
  if (p.status === "completed") parts.push(`scanned in ${fmtTime(p.elapsedMs)}${scannedAt ? ` at ${new Date(scannedAt).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}` : ""}`);
  return (
    <div className="truncate text-[11.5px] text-fg-3">
      {parts.join(" · ")}
      {p.status === "completed" && " · deletes and renames made here are reflected; other changes need a new scan"}
    </div>
  );
}

function Scanning({ p }: { p: ScanProgress }) {
  return (
    <div className="flex flex-1 flex-col items-center justify-center gap-2 px-6 text-center">
      <Loader2 size={22} className="animate-spin text-analysis" aria-hidden />
      <p className="text-fg-1" aria-live="polite">
        Scanning… {fmtCount(p.files)} files, {fmtCount(p.dirs)} folders, {formatBytes(p.bytes)}
      </p>
      {p.current && (
        <p className="max-w-full truncate font-mono text-[11px] text-fg-3" title={p.current}>
          {p.current}
        </p>
      )}
      <p className="text-[11.5px] text-fg-3">{fmtTime(p.elapsedMs)} elapsed</p>
    </div>
  );
}

function ErrorBox({ e }: { e: NexusError }) {
  return (
    <div role="alert" className="m-3 flex gap-2 rounded-[3px] border border-line bg-[color-mix(in_srgb,var(--danger)_10%,var(--bg-1))] p-3">
      <AlertTriangle size={15} className="mt-px shrink-0 text-danger" aria-hidden />
      <div>
        <p className="text-fg-1">{e.message}</p>
        {e.hint && <p className="mt-0.5 text-fg-2">{e.hint}</p>}
        {e.detail && <p className="mt-1 font-mono text-[11px] text-fg-3">{e.detail}</p>}
      </div>
    </div>
  );
}

function Issues({ p }: { p: ScanProgress }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="border-t border-line bg-bg-2 px-3 py-1 text-[11.5px]">
      <button type="button" className="flex items-center gap-1 text-warning" aria-expanded={open} onClick={() => setOpen(!open)}>
        <AlertTriangle size={12} aria-hidden />
        {fmtCount(p.issueCount)} folder{p.issueCount === 1 ? "" : "s"} or item{p.issueCount === 1 ? "" : "s"} could not be read, so their contents are not counted.
        <ChevronRight size={12} className={open ? "rotate-90" : ""} aria-hidden />
      </button>
      {open && (
        <ul className="max-h-36 overflow-auto py-1">
          {p.issues.map((i, n) => (
            <li key={n} className="truncate font-mono text-fg-3" title={`${i.path}\n${i.message}`}>
              {i.path} — {i.message}
            </li>
          ))}
          {p.issueCount > p.issues.length && <li className="text-fg-3">…and {fmtCount(p.issueCount - p.issues.length)} more</li>}
        </ul>
      )}
    </div>
  );
}

// ---- Map -------------------------------------------------------------------

/** A row of the analysis with its right-click menu, hover buttons and keys. */
function ItemRow({ it, className, children }: { it: AnalyzerItem; className: string; children: React.ReactNode }) {
  const c = useItemCtx();
  return (
    <BrowserMenu items={() => (c ? itemMenu(c, it) : [])}>
      <li tabIndex={0} className={`group focus-visible:bg-bg-3 ${className}`} onKeyDown={itemKeys(c, it)} aria-label={it.name}>
        {children}
        <ItemButtons it={it} />
      </li>
    </BrowserMenu>
  );
}

function MapView({ scanId, rev }: { scanId: number; rev: number }) {
  const c = useItemCtx();
  const target = useRef<AnalyzerItem | null>(null);
  const [trail, setTrail] = useState<{ id: number; name: string }[]>([{ id: 0, name: "" }]);
  const [node, setNode] = useState<TreeNode | null>(null);
  const [error, setError] = useState<NexusError | null>(null);
  const current = trail[trail.length - 1]!;

  useEffect(() => {
    let live = true;
    setError(null);
    api.analyzerTree(scanId, current.id, 2, 60).then(
      (n) => {
        if (!live) return;
        setNode(n);
        if (current.id === 0 && trail.length === 1 && trail[0]!.name === "") setTrail([{ id: 0, name: n.name }]);
      },
      (e) => live && setError(e as NexusError),
    );
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scanId, current.id, rev]);

  const drill = (id: number, name: string) => setTrail((t) => [...t, { id, name }]);
  if (error) return <ErrorBox e={error} />;
  if (!node) return <div className="p-4 text-fg-3">Loading…</div>;
  const kids = node.children ?? [];

  return (
    <div className="flex h-full min-h-0 flex-col">
      <nav aria-label="Folder path in the analysis" className="flex flex-wrap items-center gap-0.5 border-b border-line px-3 py-1 text-[12px]">
        {trail.map((c, i) => (
          <span key={`${c.id}-${i}`} className="flex items-center gap-0.5">
            {i > 0 && <ChevronRight size={11} className="text-fg-3" aria-hidden />}
            <button
              type="button"
              disabled={i === trail.length - 1}
              className="max-w-56 truncate rounded-[2px] px-1 text-fg-2 hover:bg-bg-3 hover:text-fg-1 disabled:text-fg-1 disabled:hover:bg-transparent"
              onClick={() => setTrail(trail.slice(0, i + 1))}
            >
              {c.name}
            </button>
          </span>
        ))}
        <span className="ml-auto text-fg-3">{formatBytes(node.size)}</span>
      </nav>
      <div className="flex min-h-0 flex-1">
        <div className="min-w-0 flex-1 p-1.5">
          {node.size > 0 ? (
            <BrowserMenu
              items={() => {
                const t = target.current;
                return c && t ? itemMenu(c, t) : [{ label: "Right-click a folder or file in the map", onSelect: () => {}, disabled: true }];
              }}
            >
              <div className="h-full w-full">
                <Treemap root={node} onOpenFolder={(id, name) => drill(id, name)} onContextItem={(it) => (target.current = it)} />
              </div>
            </BrowserMenu>
          ) : (
            <p className="p-4 text-fg-3">This folder holds no file data.</p>
          )}
        </div>
        <ul aria-label="Contents by size" className="w-72 shrink-0 overflow-auto border-l border-line py-1">
          {kids.map((k) => (
            <ItemRow key={k.id} it={{ path: k.path, name: k.name, isDir: k.isDir, isLink: k.isLink }} className="flex items-center gap-2 px-2 py-1 hover:bg-bg-3">
              <span className="h-2.5 w-2.5 shrink-0 rounded-[2px]" style={{ background: k.isDir ? "var(--analysis)" : categoryVar(k.category) }} aria-hidden />
              <div className="min-w-0 flex-1">
                {k.isDir && !k.isLink ? (
                  <button type="button" className="block max-w-full truncate text-left text-fg-1 hover:underline" title={k.path} onClick={() => drill(k.id, k.name)}>
                    {k.name}
                  </button>
                ) : (
                  <span className="flex items-center gap-1 truncate text-fg-1" title={k.path}>
                    {k.isLink && <Link2 size={11} className="shrink-0 text-fg-3" aria-label="Link (not followed)" />}
                    {k.name}
                  </span>
                )}
                <div className="h-1 overflow-hidden rounded-full bg-bg-3">
                  <div className="h-full bg-analysis" style={{ width: `${node.size ? Math.max(0.5, (k.size / node.size) * 100) : 0}%` }} />
                </div>
              </div>
              <span className="w-16 shrink-0 text-right tabular-nums text-fg-2">{formatBytes(k.size)}</span>
            </ItemRow>
          ))}
          {node.rest && (
            <li className="px-2 py-1 text-fg-3">
              {fmtCount(node.rest.count)} smaller item{node.rest.count === 1 ? "" : "s"} · {formatBytes(node.rest.size)}
            </li>
          )}
          {kids.length === 0 && <li className="px-2 py-1 text-fg-3">Empty folder</li>}
        </ul>
      </div>
    </div>
  );
}

// ---- Largest files ------------------------------------------------------------

function LargestView({ scanId, rev, category, setCategory }: { scanId: number; rev: number; category: FileCategory | ""; setCategory: (c: FileCategory | "") => void }) {
  const [files, setFiles] = useState<AnalyzedFile[] | null>(null);
  useEffect(() => setFiles(null), [category]);
  useEffect(() => {
    let live = true;
    api.analyzerLargest(scanId, 200, category || null).then((f) => live && setFiles(f), (e) => toastError(e));
    return () => {
      live = false;
    };
  }, [scanId, category, rev]);

  return (
    <div className="flex h-full flex-col">
      <div className="flex items-center gap-2 border-b border-line px-3 py-1">
        <label htmlFor="largest-cat" className="text-fg-2">
          Type
        </label>
        <select id="largest-cat" className="rounded-[3px] border border-field bg-bg-0 px-1.5 py-0.5 text-fg-1" value={category} onChange={(e) => setCategory(e.target.value as FileCategory | "")}>
          <option value="">All files</option>
          {Object.entries(CATEGORY_LABEL).map(([k, v]) => (
            <option key={k} value={k}>
              {v}
            </option>
          ))}
        </select>
        <span className="ml-auto text-fg-3">The 200 largest</span>
      </div>
      <ol className="min-h-0 flex-1 overflow-auto py-1">
        {files?.map((f, i) => (
          <ItemRow key={f.id} it={{ path: f.path, name: f.name, isDir: false }} className="flex items-center gap-2 px-3 py-1 hover:bg-bg-3">
            <span className="w-7 shrink-0 text-right tabular-nums text-fg-3">{i + 1}</span>
            <span className="h-2.5 w-2.5 shrink-0 rounded-[2px]" style={{ background: categoryVar(f.category) }} aria-hidden />
            <div className="min-w-0 flex-1">
              <div className="truncate text-fg-1">{f.name}</div>
              <div className="truncate text-[11px] text-fg-3" title={f.path}>
                {parentOf(f.path)}
              </div>
            </div>
            {f.remoteOnly && <span className="shrink-0 text-[11px] text-network" title="Stored online only (cloud placeholder); not using this space locally">online only</span>}
            <span className="w-28 shrink-0 text-right text-[11.5px] text-fg-3">{formatDate(f.modified)}</span>
            <span className="w-16 shrink-0 text-right tabular-nums text-fg-1">{formatBytes(f.size)}</span>
          </ItemRow>
        ))}
        {files && files.length === 0 && <li className="px-3 py-2 text-fg-3">No files of this type.</li>}
        {!files && <li className="px-3 py-2 text-fg-3">Loading…</li>}
      </ol>
    </div>
  );
}

// ---- Types ---------------------------------------------------------------------

function TypesView({ scanId, rev, onPick }: { scanId: number; rev: number; onPick: (c: FileCategory) => void }) {
  const [cats, setCats] = useState<CategoryTotal[] | null>(null);
  useEffect(() => {
    api.analyzerCategories(scanId).then(setCats, (e) => toastError(e));
  }, [scanId, rev]);
  const total = useMemo(() => cats?.reduce((s, c) => s + c.bytes, 0) ?? 0, [cats]);
  if (!cats) return <div className="p-4 text-fg-3">Loading…</div>;
  return (
    <div className="h-full overflow-auto p-3">
      <div className="mb-3 flex h-4 overflow-hidden rounded-[3px] bg-bg-3" aria-hidden>
        {cats.map((c) => (
          <div key={c.category} style={{ width: `${total ? (c.bytes / total) * 100 : 0}%`, background: categoryVar(c.category) }} title={CATEGORY_LABEL[c.category]} />
        ))}
      </div>
      <table className="w-full max-w-xl text-left">
        <thead className="text-[11.5px] text-fg-3">
          <tr>
            <th className="py-1 font-normal">Type</th>
            <th className="py-1 text-right font-normal">Files</th>
            <th className="py-1 text-right font-normal">Size</th>
            <th className="py-1 text-right font-normal">Share</th>
          </tr>
        </thead>
        <tbody>
          {cats.map((c) => (
            <tr key={c.category} className="border-t border-line">
              <td className="py-1">
                <span className="mr-2 inline-block h-2.5 w-2.5 rounded-[2px] align-middle" style={{ background: categoryVar(c.category) }} aria-hidden />
                <button type="button" className="text-fg-1 hover:underline" title="Show the largest files of this type" onClick={() => onPick(c.category)}>
                  {CATEGORY_LABEL[c.category]}
                </button>
              </td>
              <td className="py-1 text-right tabular-nums text-fg-2">{fmtCount(c.files)}</td>
              <td className="py-1 text-right tabular-nums text-fg-1">{formatBytes(c.bytes)}</td>
              <td className="py-1 text-right tabular-nums text-fg-2">{total ? `${((c.bytes / total) * 100).toFixed(1)}%` : "—"}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="mt-3 max-w-xl text-[11.5px] text-fg-3">Types are decided by file extension. Sizes are file sizes as Explorer shows them, not space on disk.</p>
    </div>
  );
}

// ---- Duplicates -------------------------------------------------------------------

const MIN_SIZES = [
  { v: 1024 * 1024, label: "1 MB" },
  { v: 10 * 1024 * 1024, label: "10 MB" },
  { v: 100 * 1024 * 1024, label: "100 MB" },
  { v: 1, label: "Any size" },
];

function DuplicatesView({ scanId, rev }: { scanId: number; rev: number }) {
  const [r, setR] = useState<DuplicateReport | null>(null);
  const [minSize, setMinSize] = useState(MIN_SIZES[0]!.v);
  const refresh = () => api.analyzerDuplicates(scanId).then(setR, (e) => toastError(e));
  useEffect(() => {
    refresh();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scanId, rev]);
  useEffect(() => {
    if (r?.status !== "running") return;
    const t = window.setInterval(refresh, 400);
    return () => window.clearInterval(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [r?.status]);

  const run = () => api.analyzerDuplicatesStart(scanId, minSize).then(refresh, (e) => toastError(e, "Couldn't search for duplicates"));
  const pct = r && r.totalBytes > 0 ? Math.min(100, (r.hashedBytes / r.totalBytes) * 100) : 0;

  return (
    <div className="flex h-full flex-col">
      <div className="flex flex-wrap items-center gap-2 border-b border-line px-3 py-1.5">
        <label htmlFor="dup-min" className="text-fg-2">
          Files of at least
        </label>
        <select id="dup-min" className="rounded-[3px] border border-field bg-bg-0 px-1.5 py-0.5 text-fg-1" value={minSize} disabled={r?.status === "running"} onChange={(e) => setMinSize(Number(e.target.value))}>
          {MIN_SIZES.map((m) => (
            <option key={m.v} value={m.v}>
              {m.label}
            </option>
          ))}
        </select>
        {r?.status === "running" ? (
          <button type="button" className="flex items-center gap-1 rounded-[3px] border border-line-strong px-2 py-0.5 hover:bg-bg-3" onClick={() => api.analyzerDuplicatesCancel(scanId).then(refresh)}>
            <Square size={11} /> Stop
          </button>
        ) : (
          <button type="button" className="rounded-[3px] bg-accent-fill px-2.5 py-0.5 font-medium text-white hover:brightness-90" onClick={run}>
            {r && r.status !== "not_started" ? "Search again" : "Find duplicates"}
          </button>
        )}
        <span className="text-[11.5px] text-fg-3">Same size, then same content (SHA-256). Files are only read, never changed.</span>
      </div>
      {r?.status === "running" && (
        <div className="px-3 py-2" aria-live="polite">
          <div className="mb-1 text-fg-2">
            Comparing {fmtCount(r.candidateFiles)} files with matching sizes… {formatBytes(r.hashedBytes)} read
          </div>
          <div className="h-1.5 overflow-hidden rounded-full bg-bg-3">
            <div className="h-full bg-analysis transition-[width]" style={{ width: `${pct}%` }} />
          </div>
          <p className="mt-1 text-[11px] text-fg-3">Most files differ in their first 64 KB, so far less than the total usually needs reading.</p>
        </div>
      )}
      {r && (r.status === "completed" || r.status === "cancelled") && (
        <div className="border-b border-line px-3 py-1.5 text-fg-2">
          {r.status === "cancelled" && <span className="text-warning">Stopped early — results are incomplete. </span>}
          {r.groups.length === 0 ? "No duplicate files found." : `${fmtCount(r.groups.length)} sets of identical files. Keeping one of each would free ${formatBytes(r.reclaimableBytes)}.`}
          {r.skippedRemoteOnly > 0 && <span className="text-fg-3"> {fmtCount(r.skippedRemoteOnly)} online-only files were not compared (reading them would download them).</span>}
          {r.unreadable > 0 && <span className="text-fg-3"> {fmtCount(r.unreadable)} files could not be read.</span>}
        </div>
      )}
      <ul className="min-h-0 flex-1 overflow-auto">
        {r?.groups.map((g) => (
          <li key={g.hash} className="border-b border-line px-3 py-1.5">
            <div className="flex items-center gap-2 text-[11.5px] text-fg-3">
              <Copy size={11} aria-hidden />
              {g.paths.length} copies · {formatBytes(g.size)} each · <span className="text-fg-2">{formatBytes(g.size * (g.paths.length - 1))} reclaimable</span>
            </div>
            <ul>
              {g.paths.map((p) => (
                <ItemRow key={p} it={{ path: p, name: baseName(p), isDir: false }} className="flex items-center gap-2 py-0.5 pl-5 hover:bg-bg-3">
                  <span className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-fg-1" title={p}>
                    {p}
                  </span>
                </ItemRow>
              ))}
            </ul>
          </li>
        ))}
        {r?.status === "not_started" && <li className="px-3 py-3 text-fg-3">Search this analysis for files with identical content.</li>}
      </ul>
    </div>
  );
}
