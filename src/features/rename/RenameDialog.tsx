import { useMemo, useRef, useState } from "react";
import { create } from "zustand";
import { btn, DialogFrame } from "../../components/DialogHost";
import { api } from "../../lib/ipc";
import { parentOf } from "../../lib/paths";
import { queryClient } from "../../lib/queryClient";
import { toast, toastError } from "../../stores/ui";
import { useWorkspace } from "../../stores/workspace";
import { usesWindowsPaths, type Listing, type Entry } from "../../types/nexus";
import { refreshFolder, whileArchiveIsWritten } from "../browser/actions";
import { qk } from "../queries";
import { DEFAULTS, planRename, type Letters, type RenameOptions } from "./plan";

interface Request {
  paneId: string;
  providerId: string;
  folder: string;
  entries: Entry[];
}

const useRename = create<{ request: Request | null }>()(() => ({ request: null }));

/** Rename several items of one folder, numbered in the order given. */
export const openRenameMany = (request: Request) => useRename.setState({ request });

/** More rows than this make typing slow; those with a problem are always shown. */
const SHOWN = 300;
const field = "h-7 rounded-[3px] border border-field bg-bg-0 px-2 text-fg-1 outline-none focus:border-accent";

export function RenameDialog() {
  const request = useRename((s) => s.request);
  return request ? <Body key={request.entries[0]?.path} r={request} close={() => useRename.setState({ request: null })} /> : null;
}

function Check({ label, checked, onChange }: { label: string; checked: boolean; onChange: (v: boolean) => void }) {
  return (
    <label className="flex items-center gap-1.5 text-fg-2">
      <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} className="accent-[var(--accent)]" />
      {label}
    </label>
  );
}

function Body({ r, close }: { r: Request; close: () => void }) {
  const [o, setO] = useState<RenameOptions>(DEFAULTS);
  const [busy, setBusy] = useState(false);
  const pattern = useRef<HTMLInputElement>(null);
  const set = (p: Partial<RenameOptions>) => setO((x) => ({ ...x, ...p }));

  const others = useMemo(() => {
    const chosen = new Set(r.entries.map((e) => e.path));
    const all = queryClient.getQueryData<Listing>(qk.listing(r.providerId, r.folder))?.entries ?? [];
    return all.filter((e) => !chosen.has(e.path)).map((e) => e.name);
  }, [r]);
  const { rows, error } = useMemo(() => planRename(r.entries, o, others, !usesWindowsPaths(r.providerId)), [r, o, others]);
  const changed = rows.filter((x) => x.changed);
  const problems = rows.filter((x) => x.problem);
  const shown = [...rows.slice(0, SHOWN), ...rows.slice(SHOWN).filter((x) => x.problem).slice(0, SHOWN)];
  const ready = !busy && !error && changed.length > 0 && problems.length === 0;

  const insert = (token: string) => {
    const el = pattern.current;
    const [a, b] = [el?.selectionStart ?? o.pattern.length, el?.selectionEnd ?? o.pattern.length];
    set({ pattern: o.pattern.slice(0, a) + token + o.pattern.slice(b) });
    requestAnimationFrame(() => {
      el?.focus();
      el?.setSelectionRange(a + token.length, a + token.length);
    });
  };

  const rename = async () => {
    if (!ready) return;
    setBusy(true);
    try {
      const done = await whileArchiveIsWritten(r.providerId, api.renameMany(r.providerId, changed.map((x) => ({ path: x.path, name: x.to }))));
      const now = new Map(done.renamed.map((x) => [x.from, x.to]));
      const selection = r.entries.map((e) => now.get(e.path) ?? e.path);
      useWorkspace.getState().setSelection(r.paneId, { selection, anchor: selection[0] ?? null, cursor: selection[0] ?? null });
      const n = done.renamed.length;
      const title = `Renamed ${n.toLocaleString()} item${n === 1 ? "" : "s"}`;
      if (done.failed.length === 0) toast({ tone: "success", title, body: "Ctrl+Z gives them their old names back." });
      else toast({ tone: n ? "warning" : "error", title: `${title}, ${done.failed.length.toLocaleString()} failed`, body: `${done.failed[0]!.path}: ${done.failed[0]!.message}` });
      close();
    } catch (err) {
      toastError(err, "Couldn't rename");
      setBusy(false);
    }
    // Also after an error: the folder may not be what was shown.
    refreshFolder(r.providerId, parentOf(r.entries[0]!.path));
  };

  return (
    <DialogFrame title={`Rename ${r.entries.length.toLocaleString()} items`} onClose={() => !busy && close()} width={680}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          rename();
        }}
      >
        <div className="grid grid-cols-[76px_1fr_76px_1fr] items-center gap-x-2 gap-y-2">
          <label htmlFor="rn-find" className="text-fg-2">
            Find
          </label>
          <input id="rn-find" autoFocus className={field} value={o.find} onChange={(e) => set({ find: e.target.value })} spellCheck={false} />
          <label htmlFor="rn-replace" className="text-fg-2">
            Replace with
          </label>
          <input id="rn-replace" className={field} value={o.replace} onChange={(e) => set({ replace: e.target.value })} spellCheck={false} />
          <span />
          <div className="col-span-3 flex flex-wrap gap-x-4 gap-y-1">
            <Check label="Match case" checked={o.matchCase} onChange={(matchCase) => set({ matchCase })} />
            <Check label="Regular expression" checked={o.regex} onChange={(regex) => set({ regex })} />
            <Check label="Also change endings (.txt)" checked={o.ending} onChange={(ending) => set({ ending })} />
          </div>
          <label htmlFor="rn-pattern" className="text-fg-2">
            New name
          </label>
          <input id="rn-pattern" ref={pattern} className={field} value={o.pattern} onChange={(e) => set({ pattern: e.target.value })} spellCheck={false} />
          <span className="text-fg-3">Insert</span>
          <div className="flex gap-1">
            {[
              ["{name}", "Name"],
              ["{n}", "Number"],
              ["{date}", "Date"],
            ].map(([token, label]) => (
              <button key={token} type="button" className={btn.secondary} title={token === "{date}" ? "The day it was last modified" : undefined} onClick={() => insert(token!)}>
                {label}
              </button>
            ))}
          </div>
          <label htmlFor="rn-letters" className="text-fg-2">
            Letters
          </label>
          <select id="rn-letters" className={field} value={o.letters} onChange={(e) => set({ letters: e.target.value as Letters })}>
            <option value="keep">As they are</option>
            <option value="lower">lower case</option>
            <option value="upper">UPPER CASE</option>
            <option value="title">Capitalize Words</option>
          </select>
          <label htmlFor="rn-start" className="text-fg-2">
            Numbers
          </label>
          <div className="flex items-center gap-1.5 text-fg-3">
            from
            <input id="rn-start" type="number" min={0} className={`${field} w-16`} value={o.start} onChange={(e) => set({ start: Math.max(0, Math.trunc(Number(e.target.value)) || 0) })} />
            <label className="flex items-center gap-1.5">
              with
              <input type="number" min={1} max={9} className={`${field} w-12`} value={o.digits} onChange={(e) => set({ digits: Math.min(9, Math.max(1, Math.trunc(Number(e.target.value)) || 1)) })} />
              digits
            </label>
          </div>
        </div>

        <div className="mt-3 max-h-[34vh] min-h-24 overflow-y-auto rounded-[3px] border border-line bg-bg-0" tabIndex={0} role="group" aria-label="Preview">
          <table className="w-full table-fixed text-[12px]">
            <thead className="sticky top-0 bg-bg-2 text-left text-[11px] text-fg-3">
              <tr>
                <th className="w-1/2 px-2 py-1 font-medium">Now</th>
                <th className="px-2 py-1 font-medium">New name</th>
              </tr>
            </thead>
            <tbody>
              {shown.map((x) => (
                <tr key={x.path} className="border-t border-line align-top">
                  <td className="truncate px-2 py-0.5 text-fg-2" title={x.from}>
                    {x.from}
                  </td>
                  <td className={`px-2 py-0.5 ${x.problem ? "text-danger" : x.changed ? "text-fg-1" : "text-fg-3"}`}>
                    <div className="truncate" title={x.to}>
                      {x.to || "(empty)"}
                    </div>
                    {x.problem && <div className="text-[11px]">{x.problem}</div>}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {rows.length > shown.length && <div className="border-t border-line px-2 py-1 text-fg-3">and {(rows.length - shown.length).toLocaleString()} more</div>}
        </div>

        <div className="mt-3 flex items-center justify-end gap-2">
          <span className={`mr-auto ${error || problems.length ? "text-danger" : "text-fg-3"}`} role="status">
            {error ??
              (problems.length
                ? `${problems.length.toLocaleString()} name${problems.length === 1 ? "" : "s"} can't be used.`
                : changed.length
                  ? `${changed.length.toLocaleString()} of ${rows.length.toLocaleString()} will be renamed.`
                  : "Nothing changes yet.")}
          </span>
          <button type="button" className={btn.secondary} disabled={busy} onClick={close}>
            Cancel
          </button>
          <button type="submit" className={btn.primary} disabled={!ready}>
            {busy ? "Renaming…" : "Rename"}
          </button>
        </div>
      </form>
    </DialogFrame>
  );
}
