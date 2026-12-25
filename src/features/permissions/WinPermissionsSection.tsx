import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../../lib/ipc";
import { toastError } from "../../stores/ui";
import type { Entry } from "../../types/nexus";
import { qk } from "../queries";
import { parentOf } from "../../lib/paths";

/** Read-only and hidden attributes (changeable), and who has access (view only), for an item on this PC or a share. */
export function WinPermissionsSection({ providerId, entry }: { providerId: string; entry: Entry }) {
  const qc = useQueryClient();
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [attrs, setAttrs] = useState({ readonly: entry.readonly, hidden: entry.hidden, path: entry.path });
  const cur = attrs.path === entry.path ? attrs : { readonly: entry.readonly, hidden: entry.hidden, path: entry.path };
  const perms = useQuery({ queryKey: ["win-permissions", providerId, entry.path], queryFn: () => api.winPermissions(providerId, entry.path), enabled: open, retry: false });

  const change = async (k: "readonly" | "hidden", v: boolean) => {
    setBusy(true);
    try {
      const after = await api.setWinAttributes(providerId, entry.path, k === "readonly" ? v : null, k === "hidden" ? v : null);
      setAttrs({ ...after, path: entry.path });
      const parent = parentOf(entry.path);
      if (parent) qc.invalidateQueries({ queryKey: qk.listing(providerId, parent) });
    } catch (e) {
      toastError(e, "Couldn't change the attribute");
    } finally {
      setBusy(false);
    }
  };

  return (
    <section aria-label="Attributes and access" className="mt-3">
      <h4 className="mb-1 text-[10.5px] font-semibold uppercase tracking-[0.06em] text-fg-3">Attributes</h4>
      <div className="flex gap-4 text-[12px] text-fg-1">
        {entry.kind === "file" && (
          <label className="flex items-center gap-1" title="Programs can't save changes to a read-only file.">
            <input type="checkbox" className="accent-[var(--accent)]" checked={cur.readonly} disabled={busy} onChange={(e) => change("readonly", e.target.checked)} />
            Read-only
          </label>
        )}
        <label className="flex items-center gap-1" title="Hidden items are left out of listings unless hidden items are shown.">
          <input type="checkbox" className="accent-[var(--accent)]" checked={cur.hidden} disabled={busy} onChange={(e) => change("hidden", e.target.checked)} />
          Hidden
        </label>
      </div>
      <button type="button" className="mt-2 text-[11.5px] text-accent-text hover:underline" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        {open ? "Hide who has access" : "Show who has access"}
      </button>
      {open && (
        <div className="mt-1 text-[11.5px]">
          {perms.isPending && <p className="text-fg-3">Reading permissions…</p>}
          {perms.isError && <p className="text-danger">{(perms.error as { message?: string }).message ?? "Couldn't read the permissions."}</p>}
          {perms.data && (
            <>
              {perms.data.owner && (
                <p className="text-fg-2">
                  Owner: <span className="text-fg-1">{perms.data.owner}</span>
                </p>
              )}
              {perms.data.unrestricted ? (
                <p className="mt-1 text-warning">No permissions are set: everyone has full access.</p>
              ) : (
                <table className="mt-1 w-full">
                  <tbody>
                    {perms.data.entries.map((a, i) => (
                      <tr key={i} className="border-t border-line">
                        <td className="truncate py-0.5 pr-2 text-fg-1" title={a.account}>
                          {a.account}
                        </td>
                        <td className={`whitespace-nowrap py-0.5 pr-2 ${a.allow ? "text-fg-2" : "text-danger"}`}>
                          {a.allow ? "Allow" : "Deny"} {a.rights}
                        </td>
                        <td className="whitespace-nowrap py-0.5 text-fg-3">{a.inherited ? "inherited" : ""}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
              <p className="mt-1 text-fg-3">To change these, use Windows Explorer: Properties → Security.</p>
            </>
          )}
        </div>
      )}
    </section>
  );
}
