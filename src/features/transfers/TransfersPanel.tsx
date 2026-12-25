import type { IDockviewPanelProps } from "dockview-react";
import { useQuery } from "@tanstack/react-query";
import { AlertTriangle, ArrowDown, ArrowRightLeft, ArrowUp, CheckCircle2, CircleSlash, Clock, Copy, FileArchive, Loader2, Pause, Play, RotateCcw, ShieldCheck, Undo2, X, XCircle } from "lucide-react";
import { useMemo, useState } from "react";
import { TransferHistory } from "./TransferHistory";
import { EditSessions } from "../edit/EditSessions";
import { useEdits } from "../../stores/edits";
import { Choices, IconButton } from "../../components/ui";
import { formatBytes } from "../../lib/format";
import { api } from "../../lib/ipc";
import { queryClient } from "../../lib/queryClient";
import { inQueueOrder } from "./order";
import { baseName } from "../../lib/paths";
import { useTransfers } from "../../stores/transfers";
import { toastError } from "../../stores/ui";
import { isFinished, type JobStatus, type TransferJob } from "../../types/nexus";

export const STATUS: Record<JobStatus, { label: string; cls: string; Icon: typeof Clock }> = {
  queued: { label: "Queued", cls: "text-fg-3", Icon: Clock },
  planning: { label: "Preparing", cls: "text-network", Icon: Loader2 },
  running: { label: "Transferring", cls: "text-network", Icon: Loader2 },
  paused: { label: "Paused", cls: "text-warning", Icon: Pause },
  awaiting_conflict: { label: "Needs a decision", cls: "text-warning", Icon: AlertTriangle },
  completed: { label: "Completed", cls: "text-success", Icon: CheckCircle2 },
  completed_with_errors: { label: "Completed with errors", cls: "text-warning", Icon: AlertTriangle },
  failed: { label: "Failed", cls: "text-danger", Icon: XCircle },
  cancelled: { label: "Cancelled", cls: "text-fg-3", Icon: CircleSlash },
};

function eta(j: TransferJob): string | null {
  if (j.status !== "running" || j.bytesPerSec < 1 || j.totalBytes === 0) return null;
  const s = (j.totalBytes - j.doneBytes) / j.bytesPerSec;
  if (!Number.isFinite(s) || s < 1) return null;
  return s < 60 ? `${Math.ceil(s)} s left` : s < 3600 ? `${Math.ceil(s / 60)} min left` : `${(s / 3600).toFixed(1)} h left`;
}

const act = (f: () => Promise<unknown>, what: string) => () => f().catch((e) => toastError(e, what));

function JobRow({ j, waiting }: { j: TransferJob; waiting: number }) {
  const [open, setOpen] = useState(false);
  const st = STATUS[j.status];
  const pct = j.totalBytes > 0 ? Math.min(100, (j.doneBytes / j.totalBytes) * 100) : isFinished(j.status) ? 100 : 0;
  const title = j.sources.length === 1 ? baseName(j.sources[0]!) : `${j.sources.length} items`;
  const done = isFinished(j.status);
  const bar = j.status === "failed" ? "bg-danger" : j.status === "completed" ? "bg-success" : j.status === "paused" || j.status === "awaiting_conflict" || j.status === "completed_with_errors" ? "bg-warning" : j.status === "cancelled" ? "bg-neutral" : "bg-network";
  const issues = j.errors.length + j.warnings.length;
  return (
    <li className="border-b border-line px-3 py-2">
      <div className="flex items-center gap-2">
        {j.kind === "move" ? (
          <ArrowRightLeft size={13} className="shrink-0 text-fg-2" aria-label="Move" />
        ) : j.kind === "compress" ? (
          <FileArchive size={13} className="shrink-0 text-fg-2" aria-label="Compress" />
        ) : j.kind === "remove" ? (
          <Undo2 size={13} className="shrink-0 text-fg-2" aria-label="Undo copy" />
        ) : (
          <Copy size={13} className="shrink-0 text-fg-2" aria-label="Copy" />
        )}
        <div className="min-w-0 flex-1">
          <div className="truncate text-fg-1" title={j.sources.join("\n")}>
            {j.kind === "remove" && "Undo copy: "}
            {title} <span className="text-fg-3">{j.kind === "remove" ? "in" : "→"}</span> <span className="text-fg-2">{baseName(j.destination)}</span>
          </div>
        </div>
        <span className={`flex shrink-0 items-center gap-1 text-[11.5px] ${st.cls}`}>
          <st.Icon size={12} className={j.status === "running" || j.status === "planning" ? "animate-spin" : ""} aria-hidden />
          {j.kind === "remove" && j.status === "running" ? "Removing" : j.kind === "remove" && j.status === "completed_with_errors" && !j.errors.length ? "Some copies kept" : st.label}
          {j.queuePlace != null && waiting > 1 && ` (${j.queuePlace} of ${waiting})`}
        </span>
        <div className="flex shrink-0 gap-0.5">
          {j.queuePlace != null && waiting > 1 && (
            <>
              <IconButton label="Earlier in the queue" disabled={j.queuePlace === 1} onClick={act(() => api.transferReorder(j.id, -1), "Couldn't change the order")}>
                <ArrowUp size={12} />
              </IconButton>
              <IconButton label="Later in the queue" disabled={j.queuePlace === waiting} onClick={act(() => api.transferReorder(j.id, 1), "Couldn't change the order")}>
                <ArrowDown size={12} />
              </IconButton>
            </>
          )}
          {!done && j.status !== "paused" && (
            <IconButton label="Pause" onClick={act(() => api.transferPause(j.id, true), "Couldn't pause")}>
              <Pause size={12} />
            </IconButton>
          )}
          {j.status === "paused" && (
            <IconButton label="Resume" onClick={act(() => api.transferPause(j.id, false), "Couldn't resume")}>
              <Play size={12} />
            </IconButton>
          )}
          {!done && (
            <IconButton label="Cancel transfer" onClick={act(() => api.transferCancel(j.id), "Couldn't cancel")}>
              <X size={13} />
            </IconButton>
          )}
          {(j.status === "failed" || j.status === "cancelled" || j.status === "completed_with_errors") && (
            <IconButton label={j.retryItems > 0 ? `Retry only what failed (${j.retryItems.toLocaleString()} item${j.retryItems === 1 ? "" : "s"})` : "Retry"} onClick={act(() => api.transferRetry(j.id), "Couldn't retry")}>
              <RotateCcw size={12} />
            </IconButton>
          )}
        </div>
      </div>
      <div className="mt-1.5 h-1 overflow-hidden rounded-full bg-bg-4" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(pct)} aria-label={`${title} progress`}>
        <div className={`h-full ${bar} transition-[width] duration-150`} style={{ width: `${pct}%` }} />
      </div>
      <div className="mt-1 flex flex-wrap gap-x-3 text-[11px] tabular-nums text-fg-3">
        {j.queuePlace != null ? (
          <span>Waiting for its turn</span>
        ) : (
          <>
            <span>
              {formatBytes(j.doneBytes)} of {formatBytes(j.totalBytes)}
            </span>
            <span>
              {j.doneFiles.toLocaleString()} / {j.totalFiles.toLocaleString()} files
            </span>
          </>
        )}
        {j.status === "running" && j.bytesPerSec > 0 && <span>{formatBytes(j.bytesPerSec)}/s</span>}
        {eta(j) && <span>{eta(j)}</span>}
        {j.verifiedFiles > 0 && (
          <span
            className="flex items-center gap-1"
            title={
              j.readBackFiles > 0
                ? `${j.readBackFiles.toLocaleString()} read back and compared with the source (SHA-256); every file's size was checked.`
                : "Each file's size was checked against the source after writing. Settings › Files can also compare contents."
            }
          >
            <ShieldCheck size={11} aria-hidden /> {j.verifiedFiles.toLocaleString()} {j.readBackFiles === j.verifiedFiles ? "verified by contents" : "size-verified"}
          </span>
        )}
        {j.skippedFiles > 0 && <span>{j.skippedFiles} {j.kind === "remove" ? "not removed" : "skipped"}</span>}
        {j.resumedFiles > 0 && (
          <span title="Continued from the part an earlier attempt had already copied, after checking it still matches the source.">
            {j.resumedFiles.toLocaleString()} resumed
          </span>
        )}
        {issues > 0 && (
          <button type="button" className={j.errors.length ? "text-danger hover:underline" : "text-warning hover:underline"} onClick={() => setOpen((v) => !v)}>
            {j.errors.length > 0 && `${j.errors.length} error${j.errors.length === 1 ? "" : "s"}`}
            {j.errors.length > 0 && j.warnings.length > 0 && ", "}
            {j.warnings.length > 0 && `${j.warnings.length} warning${j.warnings.length === 1 ? "" : "s"}`}
          </button>
        )}
      </div>
      {j.current && !done && (
        <div className="mt-0.5 truncate font-mono text-[10.5px] text-fg-3" title={j.current}>
          {j.checking && "Checking the copy: "}
          {j.current}
        </div>
      )}
      {j.message && <div className="mt-0.5 text-[11px] text-fg-2">{j.message}</div>}
      {open && (
        <ul className="mt-1 max-h-32 overflow-y-auto rounded-[3px] bg-bg-0 p-1.5 text-[11px]">
          {j.errors.map((e, i) => (
            <li key={`e${i}`} className="text-danger">
              <span className="font-mono">{baseName(e.path)}</span>: {e.message}
            </li>
          ))}
          {j.warnings.map((e, i) => (
            <li key={`w${i}`} className="text-warning">
              <span className="font-mono">{baseName(e.path)}</span>: {e.message}
            </li>
          ))}
        </ul>
      )}
    </li>
  );
}

const MB = 1024 * 1024;
const LIMITS = [1, 2, 5, 10, 25, 50, 100].map((n) => n * MB);

function SpeedLimit() {
  const { data: limit } = useQuery({ queryKey: ["speedLimit"], queryFn: api.transferSpeedLimit });
  if (limit === undefined) return <span className="ml-auto" />;
  const choices = limit === 0 || LIMITS.includes(limit) ? LIMITS : [...LIMITS, limit].sort((a, b) => a - b);
  return (
    <label className="ml-auto flex items-center gap-1.5" title="For all copies and moves together, starting at once. Making archives isn't limited.">
      Speed limit
      <select
        className="rounded-[3px] border border-line bg-bg-0 px-1 py-px text-fg-1"
        value={limit}
        onChange={(e) => {
          const n = Number(e.target.value);
          act(async () => {
            await api.transferSetSpeedLimit(n);
            queryClient.setQueryData(["speedLimit"], n);
          }, "Couldn't change the speed limit")();
        }}
      >
        <option value={0}>None</option>
        {choices.map((n) => (
          <option key={n} value={n}>
            {formatBytes(n)}/s
          </option>
        ))}
      </select>
    </label>
  );
}

export function TransfersPanel(_: IDockviewPanelProps) {
  const jobMap = useTransfers((s) => s.jobs);
  const jobs = useMemo(() => inQueueOrder(Object.values(jobMap)), [jobMap]);
  const anyFinished = jobs.some((j) => isFinished(j.status));
  const waiting = jobs.filter((j) => j.queuePlace != null).length;
  const finishedCount = jobs.filter((j) => isFinished(j.status)).length;
  const [tab, setTab] = useState<"now" | "history" | "editing">("now");
  const editing = useEdits((s) => Object.keys(s.sessions).length);
  const tabBtn = (t: "now" | "history" | "editing", label: string) => (
    <button
      type="button"
      role="tab"
      aria-selected={tab === t}
      className={`h-full border-b-2 px-1 ${tab === t ? "border-accent text-fg-1" : "border-transparent hover:text-fg-1"}`}
      onClick={() => setTab(t)}
    >
      {label}
    </button>
  );
  return (
    <div className="flex h-full flex-col bg-bg-1 text-[12px]">
      <Choices role="tablist" aria-label="Transfers" className="flex h-7 shrink-0 items-center gap-3 border-b border-line bg-bg-2 px-3 text-[11px] text-fg-3">
        {tabBtn("now", "This session")}
        {tabBtn("history", "History")}
        {tabBtn("editing", editing ? `Editing (${editing})` : "Editing")}
      </Choices>
      {tab === "editing" ? (
        <EditSessions />
      ) : tab === "history" ? (
        <TransferHistory refreshKey={finishedCount} />
      ) : (
      <>
      <div className="flex h-7 shrink-0 items-center gap-3 whitespace-nowrap border-b border-line px-3 text-[11px] text-fg-3">
        <span className="min-w-0 truncate">
          {jobs.filter((j) => !isFinished(j.status)).length} active · {jobs.length} total
        </span>
        <SpeedLimit />
        <button
          type="button"
          disabled={!anyFinished}
          className="text-fg-2 hover:text-fg-1 disabled:opacity-40"
          onClick={act(async () => {
            await api.transferClearFinished();
            useTransfers.getState().replaceAll(await api.transferList());
          }, "Couldn't clear")}
        >
          Clear finished
        </button>
      </div>
      {jobs.length === 0 ? (
        <div className="flex flex-1 items-center justify-center px-6 text-center text-fg-3">
          No transfers yet. Copy, move, paste or drag files between panes and they appear here.
        </div>
      ) : (
        <ul className="min-h-0 flex-1 overflow-y-auto">
          {jobs.map((j) => (
            <JobRow key={j.id} j={j} waiting={waiting} />
          ))}
        </ul>
      )}
      </>
      )}
    </div>
  );
}
