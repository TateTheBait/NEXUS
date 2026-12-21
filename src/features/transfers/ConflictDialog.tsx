import { useState } from "react";
import { btn, DialogFrame } from "../../components/DialogHost";
import { formatBytes, formatDate } from "../../lib/format";
import { api } from "../../lib/ipc";
import { baseName } from "../../lib/paths";
import { toastError } from "../../stores/ui";
import { useTransfers } from "../../stores/transfers";
import type { ConflictAction } from "../../types/nexus";

function Side({ label, size, mod, newer }: { label: string; size: number | null; mod: number | null; newer: boolean }) {
  return (
    <div className="rounded-[3px] border border-line bg-bg-0 p-2">
      <div className="mb-1 text-[11px] uppercase tracking-wide text-fg-3">{label}</div>
      <div className="tabular-nums text-fg-1">{formatBytes(size)}</div>
      <div className="tabular-nums text-fg-2">
        {formatDate(mod)} {newer && <span className="text-fg-1">(newer)</span>}
      </div>
    </div>
  );
}

/** Shows the oldest transfer that is waiting for a conflict decision. */
export function ConflictDialog() {
  const job = useTransfers((s) => Object.values(s.jobs).find((j) => j.status === "awaiting_conflict" && j.conflict));
  const [applyAll, setApplyAll] = useState(false);
  if (!job?.conflict) return null;
  const c = job.conflict;
  const decide = async (a: ConflictAction) => {
    try {
      await api.transferResolveConflict(job.id, a, a !== "cancel" && applyAll);
      setApplyAll(false);
    } catch (e) {
      toastError(e, "Couldn't apply that choice");
    }
  };
  const cmp = c.sourceModified != null && c.destinationModified != null ? Math.sign(c.sourceModified - c.destinationModified) : null;
  return (
    <DialogFrame key={`${job.id}-${c.index}`} title="A file with this name already exists" onClose={() => decide("cancel")} width={480}>
      <p className="mb-1 text-fg-1">
        <span className="font-mono">{baseName(c.destination)}</span> already exists in the destination.
      </p>
      <p className="mb-3 truncate font-mono text-[11px] text-fg-3" title={c.destination}>
        {c.destination}
      </p>
      <div className="mb-3 grid grid-cols-2 gap-2 text-[12px]">
        <Side label={job.kind === "move" ? "Moving" : job.kind === "compress" ? "New archive" : "Copying"} size={c.sourceSize} mod={c.sourceModified} newer={cmp === 1} />
        <Side label="Already there" size={c.destinationSize} mod={c.destinationModified} newer={cmp === -1} />
      </div>
      {c.sourceSize === c.destinationSize && cmp === 0 && <p className="mb-2 text-[11.5px] text-fg-2">Same size and date: these are probably the same file.</p>}
      <label className="mb-3 flex items-center gap-2 text-fg-2">
        <input type="checkbox" className="accent-[var(--accent)]" checked={applyAll} onChange={(e) => setApplyAll(e.target.checked)} />
        Do this for all remaining conflicts in this transfer
      </label>
      <div className="flex flex-wrap justify-end gap-2">
        <button type="button" className={btn.secondary} onClick={() => decide("cancel")}>
          Cancel transfer
        </button>
        <button type="button" className={btn.secondary} onClick={() => decide("skip")} autoFocus>
          Skip
        </button>
        <button type="button" className={btn.secondary} onClick={() => decide("keep_both")}>
          Keep both
        </button>
        <button type="button" className={btn.danger} onClick={() => decide("replace")}>
          Replace
        </button>
      </div>
    </DialogFrame>
  );
}
