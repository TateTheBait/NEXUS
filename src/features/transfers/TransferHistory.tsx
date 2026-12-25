import { useQuery, useQueryClient } from "@tanstack/react-query";
import { cloudOf } from "../../lib/cloud";
import { Copy, FileArchive, FolderOpen, Trash2, ArrowRightLeft, Undo2 } from "lucide-react";
import { useEffect, useState } from "react";
import { IconButton } from "../../components/ui";
import { formatBytes, formatDate } from "../../lib/format";
import { api } from "../../lib/ipc";
import { baseName, parentOf } from "../../lib/paths";
import { confirmDialog, toastError } from "../../stores/ui";
import type { HistoryEntry } from "../../types/nexus";
import { openLocation } from "../workspace/dock";
import { STATUS } from "./TransfersPanel";

const KIND = { copy: { label: "Copy", Icon: Copy }, move: { label: "Move", Icon: ArrowRightLeft }, compress: { label: "Compress", Icon: FileArchive }, remove: { label: "Undo copy of", Icon: Undo2 } };

/** Where a location lives, for people: "This PC", or the connection's provider id. */
const where = (providerId: string) => (providerId === "local" ? "" : ` (${providerId.startsWith("sftp:") ? "SFTP" : providerId.startsWith("ftp:") ? "FTP" : providerId.startsWith("s3:") ? "S3" : cloudOf(providerId) ? cloudOf(providerId)!.label : providerId.startsWith("smb:") ? "share" : providerId.startsWith("webdav:") ? "WebDAV" : providerId.startsWith("archive:") ? "archive" : providerId})`);

function what(h: HistoryEntry) {
  const first = baseName(h.sources[0] ?? "") || h.sources[0] || "items";
  return h.sources.length > 1 ? `${first} and ${h.sources.length - 1} more` : first;
}

function Row({ h, onRemove }: { h: HistoryEntry; onRemove: () => void }) {
  const [open, setOpen] = useState(false);
  const st = STATUS[h.status] ?? STATUS.completed;
  const K = KIND[h.kind] ?? KIND.copy;
  // A compress job's destination is the archive file; open its folder.
  const destFolder = h.kind === "compress" ? (parentOf(h.destination) ?? h.destination) : h.destination;
  return (
    <li className="group border-b border-line px-3 py-1.5">
      <div className="flex items-center gap-2">
        <K.Icon size={13} className="shrink-0 text-fg-3" aria-label={K.label} />
        <div className="min-w-0 flex-1">
          <div className="truncate text-fg-1" title={h.sources.join("\n")}>
            {K.label} {what(h)}
            <span className="text-fg-3"> {h.kind === "remove" ? "in" : "→"} </span>
            <span title={h.destination}>{baseName(h.destination) || h.destination}</span>
            <span className="text-fg-3">{where(h.destinationProviderId)}</span>
          </div>
          <div className="flex flex-wrap gap-x-2 text-[11px] text-fg-3">
            <span className={st.cls}>{st.label}</span>
            <span>
              {h.doneFiles.toLocaleString()} of {h.totalFiles.toLocaleString()} files · {formatBytes(h.doneBytes)}
            </span>
            {h.verifiedFiles > 0 && <span>{h.verifiedFiles.toLocaleString()} size-checked</span>}
            {h.skippedFiles > 0 && <span>{h.skippedFiles.toLocaleString()} skipped</span>}
            {h.errorCount > 0 && (
              <button type="button" className="text-danger hover:underline" onClick={() => setOpen((o) => !o)}>
                {h.errorCount.toLocaleString()} error{h.errorCount === 1 ? "" : "s"}
              </button>
            )}
            <span>{formatDate(h.finishedAt)}</span>
          </div>
          {h.message && <div className="text-[11px] text-fg-2">{h.message}</div>}
        </div>
        <div className="flex opacity-0 group-focus-within:opacity-100 group-hover:opacity-100">
          <IconButton label="Open the destination folder" onClick={() => openLocation(h.destinationProviderId, destFolder)}>
            <FolderOpen size={13} />
          </IconButton>
          <IconButton label="Remove from history" onClick={onRemove}>
            <Trash2 size={13} />
          </IconButton>
        </div>
      </div>
      {open && h.issues.length > 0 && (
        <ul className="ml-5 mt-1 space-y-0.5 text-[11px]">
          {h.issues.map((i, n) => (
            <li key={n} className={i.warning ? "text-warning" : "text-danger"}>
              <span className="font-mono text-fg-2">{i.path}</span>: {i.message}
            </li>
          ))}
          {h.errorCount > h.issues.filter((i) => !i.warning).length && <li className="text-fg-3">Only the first {h.issues.length} problems are kept.</li>}
        </ul>
      )}
    </li>
  );
}

/** Finished transfers from this and earlier sessions (kept in the settings database, newest 500). */
export function TransferHistory({ refreshKey }: { refreshKey: number }) {
  const qc = useQueryClient();
  const q = useQuery({ queryKey: ["transferHistory"], queryFn: () => api.transferHistory(200) });
  useEffect(() => {
    qc.invalidateQueries({ queryKey: ["transferHistory"] });
  }, [refreshKey, qc]);
  const remove = async (id?: number) => {
    if (id == null) {
      const ok = await confirmDialog({
        title: "Clear the transfer history?",
        body: "Every entry in the history is removed. Your files are not touched. This can't be undone.",
        confirmLabel: "Clear history",
        destructive: true,
      });
      if (!ok) return;
    }
    try {
      await api.transferHistoryClear(id);
    } catch (e) {
      toastError(e, "Couldn't change the history");
    }
    qc.invalidateQueries({ queryKey: ["transferHistory"] });
  };
  const items = q.data ?? [];
  return (
    <>
      <div className="flex h-7 shrink-0 items-center justify-between border-b border-line px-3 text-[11px] text-fg-3">
        <span>{q.isLoading ? "Loading…" : `${items.length} finished transfer${items.length === 1 ? "" : "s"}`}</span>
        <button type="button" disabled={items.length === 0} className="text-fg-2 hover:text-fg-1 disabled:opacity-40" onClick={() => remove()}>
          Clear history
        </button>
      </div>
      {q.error ? (
        <p role="alert" className="p-3 text-danger">
          {(q.error as { message?: string }).message ?? "The history couldn't be read."}
        </p>
      ) : items.length === 0 && !q.isLoading ? (
        <div className="flex flex-1 items-center justify-center px-6 text-center text-fg-3">Finished transfers are listed here, also after NEXUS restarts.</div>
      ) : (
        <ul className="min-h-0 flex-1 overflow-y-auto">
          {items.map((h) => (
            <Row key={h.id} h={h} onRemove={() => remove(h.id)} />
          ))}
        </ul>
      )}
    </>
  );
}
