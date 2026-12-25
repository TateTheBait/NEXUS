import { AlertTriangle, CheckCircle2, FolderOpen, Loader2, Lock, Upload, X, XCircle } from "lucide-react";
import { cloudOf } from "../../lib/cloud";
import { useMemo } from "react";
import { IconButton } from "../../components/ui";
import { formatDate } from "../../lib/format";
import { api } from "../../lib/ipc";
import { baseName } from "../../lib/paths";
import { useEdits } from "../../stores/edits";
import { confirmDialog, toastError } from "../../stores/ui";
import type { EditSession, EditStatus } from "../../types/nexus";
import { btn } from "../../components/DialogHost";

const STATUS: Record<EditStatus, { label: string; cls: string; Icon: typeof Upload }> = {
  synced: { label: "Up to date on the server", cls: "text-success", Icon: CheckCircle2 },
  uploading: { label: "Uploading…", cls: "text-network", Icon: Loader2 },
  conflict: { label: "Changed on the server", cls: "text-warning", Icon: AlertTriangle },
  error: { label: "Not uploaded", cls: "text-danger", Icon: XCircle },
  unsent: { label: "Unsent changes", cls: "text-warning", Icon: AlertTriangle },
  read_only: { label: "Read-only copy", cls: "text-fg-3", Icon: Lock },
};

const run = (p: Promise<unknown>, what: string) => p.catch((e) => toastError(e, what));

async function stop(s: EditSession) {
  if (s.pending) {
    const ok = await confirmDialog({
      title: `Stop editing "${baseName(s.remotePath)}"?`,
      body: "Your latest changes haven't been uploaded. Stopping deletes the working copy, so they will be lost.",
      confirmLabel: "Stop and discard",
      destructive: true,
    });
    if (!ok) return;
  }
  try {
    await api.editClose(s.id);
    useEdits.getState().remove(s.id);
  } catch (e) {
    toastError(e, "Couldn't stop editing");
  }
}

function Row({ s }: { s: EditSession }) {
  const st = STATUS[s.status];
  const spin = s.status === "uploading" ? "animate-spin" : "";
  return (
    <li className="group border-b border-line px-3 py-1.5">
      <div className="flex items-center gap-2">
        <st.Icon size={13} className={`shrink-0 ${st.cls} ${spin}`} aria-hidden />
        <div className="min-w-0 flex-1">
          <div className="truncate text-fg-1" title={s.remotePath}>
            {baseName(s.remotePath)} <span className="text-fg-3">· {s.providerId.startsWith("sftp:") ? "SFTP" : s.providerId.startsWith("ftp:") ? "FTP" : s.providerId.startsWith("s3:") ? "S3" : cloudOf(s.providerId) ? cloudOf(s.providerId)!.label : s.providerId.startsWith("webdav:") ? "WebDAV" : s.providerId.startsWith("archive:") ? "archive" : s.providerId}</span>
          </div>
          <div className="flex flex-wrap gap-x-2 text-[11px] text-fg-3">
            <span className={st.cls}>{st.label}</span>
            {s.pending && s.status !== "unsent" && s.status !== "conflict" && <span>changes waiting</span>}
            {s.uploads > 0 && <span>{s.uploads} upload{s.uploads === 1 ? "" : "s"}</span>}
            {s.lastUpload && <span>last {formatDate(s.lastUpload)}</span>}
            <span className="truncate font-mono" title={s.remotePath}>
              {s.remotePath}
            </span>
          </div>
          {s.message && <div className="text-[11px] text-fg-2">{s.message}</div>}
        </div>
        <div className="flex opacity-60 group-focus-within:opacity-100 group-hover:opacity-100">
          <IconButton label="Show the working copy in Windows Explorer" onClick={() => run(api.revealInExplorer(s.localPath), "Couldn't show the file")}>
            <FolderOpen size={13} />
          </IconButton>
          {s.status !== "read_only" && s.status !== "conflict" && (
            <IconButton label="Upload now" onClick={() => run(api.editUploadNow(s.id), "Couldn't upload")}>
              <Upload size={13} />
            </IconButton>
          )}
          <IconButton label="Stop editing and delete the working copy" onClick={() => stop(s)}>
            <X size={13} />
          </IconButton>
        </div>
      </div>
      {s.status === "conflict" && (
        <div className="mt-1.5 flex flex-wrap gap-1.5 pl-5">
          <button type="button" className={btn.secondary} onClick={() => run(api.editResolve(s.id, "keep_both"), "Couldn't upload")} title="Upload yours as “name (my edit)”, keep the server's file as it is">
            Keep both
          </button>
          <button
            type="button"
            className={btn.secondary}
            onClick={async () => {
              const ok = await confirmDialog({ title: "Replace the server's version?", body: "The changes made on the server since you opened the file will be lost.", confirmLabel: "Replace with mine", destructive: true });
              if (ok) run(api.editResolve(s.id, "overwrite"), "Couldn't upload");
            }}
          >
            Replace with mine
          </button>
          <button
            type="button"
            className={btn.secondary}
            onClick={async () => {
              const ok = await confirmDialog({ title: "Discard your changes?", body: "Your working copy is replaced with the server's version.", confirmLabel: "Use the server's", destructive: true });
              if (ok) run(api.editResolve(s.id, "use_server"), "Couldn't download");
            }}
          >
            Use the server's
          </button>
        </div>
      )}
    </li>
  );
}

/** Files open in other apps through a working copy (SFTP and archives). */
export function EditSessions() {
  const map = useEdits((s) => s.sessions);
  const list = useMemo(() => Object.values(map).sort((a, b) => b.id - a.id), [map]);
  if (list.length === 0) {
    return (
      <div className="flex flex-1 items-center justify-center px-6 text-center text-fg-3">
        Files from servers that you open or edit in another app are listed here while NEXUS uploads your saves. Files on this PC and shares open directly.
      </div>
    );
  }
  return (
    <ul className="min-h-0 flex-1 overflow-y-auto">
      {list.map((s) => (
        <Row key={s.id} s={s} />
      ))}
    </ul>
  );
}
