import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api } from "../../lib/ipc";
import { confirmDialog, toast, toastError } from "../../stores/ui";
import type { Entry } from "../../types/nexus";
import { bit, modeString, octal, parseOctal, WHAT, WHO } from "./mode";

/** Owner and Unix permissions of one item on a server, with a chmod editor. */
export function PermissionsSection({ providerId, entry }: { providerId: string; entry: Entry }) {
  const qc = useQueryClient();
  const key = ["unix-permissions", providerId, entry.path];
  const q = useQuery({ queryKey: key, queryFn: () => api.unixPermissions(providerId, entry.path), retry: false });
  const [mode, setMode] = useState<number | null>(null);
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (q.data) {
      setMode(q.data.mode);
      setText(octal(q.data.mode));
    }
  }, [q.data]);

  if (q.isPending) return null;
  if (q.isError) return <p className="mt-3 text-[11.5px] text-danger">Couldn't read the permissions: {(q.error as { message?: string }).message}</p>;
  if (!q.data || mode == null) return null;
  const p = q.data;
  const changed = mode !== p.mode;
  const isLink = entry.kind === "link";

  const apply = async () => {
    const ok = await confirmDialog({
      title: "Change permissions",
      body: `Change the permissions of “${entry.name}” from ${modeString(p.mode)} (${octal(p.mode)}) to ${modeString(mode)} (${octal(mode)})?`,
      details: [
        ...(entry.kind === "directory" ? ["Only this folder changes, not the items inside it."] : []),
        ...((mode & 0o600) !== 0o600 && (p.mode & 0o600) === 0o600 ? ["You are removing read or write access for the owner; you may lose access to it."] : []),
      ],
      confirmLabel: "Change",
    });
    if (!ok) return;
    setBusy(true);
    try {
      const after = await api.setUnixMode(providerId, entry.path, mode);
      qc.setQueryData(key, after);
      toast({ tone: "success", title: "Permissions changed", body: `${entry.name}: ${modeString(after.mode)} (${octal(after.mode)})` });
    } catch (e) {
      toastError(e, "Couldn't change the permissions");
      setMode(p.mode);
      setText(octal(p.mode));
    } finally {
      setBusy(false);
    }
  };

  const toggle = (b: number) => {
    const m = mode ^ b;
    setMode(m);
    setText(octal(m));
  };

  return (
    <section aria-label="Permissions" className="mt-3">
      <h4 className="mb-1 text-[10.5px] font-semibold uppercase tracking-[0.06em] text-fg-3">Permissions</h4>
      <dl className="text-[12px]">
        <div className="flex gap-2 py-0.5">
          <dt className="w-20 shrink-0 text-fg-3">Owner</dt>
          <dd className="text-fg-1">{p.user ?? (p.uid != null ? `uid ${p.uid}` : "unknown")}</dd>
        </div>
        <div className="flex gap-2 py-0.5">
          <dt className="w-20 shrink-0 text-fg-3">Group</dt>
          <dd className="text-fg-1">{p.group ?? (p.gid != null ? `gid ${p.gid}` : "unknown")}</dd>
        </div>
        <div className="flex gap-2 py-0.5">
          <dt className="w-20 shrink-0 text-fg-3">Mode</dt>
          <dd className="font-mono text-fg-1">
            {modeString(p.mode)} ({octal(p.mode)})
          </dd>
        </div>
      </dl>
      {isLink ? (
        <p className="mt-1 text-[11.5px] text-fg-3">This is a link: change the permissions of the item it points to.</p>
      ) : (
        <>
          <table className="mt-1 text-[11.5px]">
            <thead>
              <tr className="text-fg-3">
                <th className="pr-3 text-left font-normal" />
                {WHAT.map((w) => (
                  <th key={w} className="px-1.5 font-normal">
                    {w}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {WHO.map((who, wi) => (
                <tr key={who}>
                  <td className="pr-3 text-fg-2">{who}</td>
                  {WHAT.map((what, ai) => (
                    <td key={what} className="px-1.5 text-center">
                      <input type="checkbox" aria-label={`${who} can ${what.toLowerCase()}`} className="accent-[var(--accent)]" checked={!!(mode & bit(wi, ai))} onChange={() => toggle(bit(wi, ai))} disabled={busy} />
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
          <div className="mt-1.5 flex items-center gap-2">
            <input
              aria-label="Permissions in octal"
              className="w-16 rounded-[3px] border border-field bg-bg-0 px-1.5 py-0.5 font-mono text-fg-1 focus:border-accent focus:outline-none"
              value={text}
              disabled={busy}
              onChange={(e) => {
                setText(e.target.value);
                const m = parseOctal(e.target.value);
                if (m != null) setMode(m);
              }}
            />
            <button type="button" disabled={!changed || busy || parseOctal(text) == null} className="rounded-[3px] bg-accent-fill px-2.5 py-0.5 font-medium text-white hover:brightness-90 disabled:opacity-40" onClick={apply}>
              Apply
            </button>
            {changed && (
              <button
                type="button"
                className="text-fg-2 hover:text-fg-1"
                onClick={() => {
                  setMode(p.mode);
                  setText(octal(p.mode));
                }}
              >
                Undo
              </button>
            )}
            {parseOctal(text) == null && <span className="text-[11px] text-danger">3 or 4 octal digits, e.g. 644</span>}
          </div>
        </>
      )}
    </section>
  );
}
