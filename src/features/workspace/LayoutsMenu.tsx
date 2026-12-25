import { useQuery, useQueryClient } from "@tanstack/react-query";
import { LayoutTemplate, Trash2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { IconButton } from "../../components/ui";
import { formatDate } from "../../lib/format";
import { api } from "../../lib/ipc";
import { confirmDialog, toast, toastError } from "../../stores/ui";
import { restoreLayout, snapshotLayout } from "./dock";

/** Title-bar menu: save the current arrangement of tabs and panes under a name, and switch between saved ones. */
export function LayoutsMenu() {
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const box = useRef<HTMLDivElement>(null);
  const qc = useQueryClient();
  const q = useQuery({ queryKey: ["layouts"], queryFn: api.layoutsList, enabled: open });
  const refresh = () => qc.invalidateQueries({ queryKey: ["layouts"] });

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent | KeyboardEvent) => {
      if (!(e instanceof KeyboardEvent ? e.key === "Escape" : !box.current?.contains(e.target as Node))) return;
      setOpen(false);
      if (e instanceof KeyboardEvent) box.current?.querySelector("button")?.focus();
    };
    window.addEventListener("mousedown", close);
    window.addEventListener("keydown", close);
    return () => {
      window.removeEventListener("mousedown", close);
      window.removeEventListener("keydown", close);
    };
  }, [open]);

  const save = async () => {
    const n = name.trim();
    const data = snapshotLayout();
    if (!n) return;
    if (!data) {
      toastError({ message: "The workspace isn't ready yet. Try again in a moment." }, "Couldn't save the layout");
      return;
    }
    if (q.data?.some((l) => l.name.toLowerCase() === n.toLowerCase())) {
      const ok = await confirmDialog({ title: `Replace the layout "${n}"?`, body: "The saved arrangement is replaced with the current one.", confirmLabel: "Replace" });
      if (!ok) return;
    }
    try {
      await api.layoutSave(n, data);
      setName("");
      refresh();
      toast({ tone: "success", title: `Layout "${n}" saved` });
    } catch (e) {
      toastError(e, "Couldn't save the layout");
    }
  };

  const apply = async (n: string) => {
    try {
      const data = await api.layoutGet(n);
      setOpen(false);
      if (!restoreLayout(data)) toastError({ message: "This layout couldn't be opened; it may come from an older version of NEXUS." }, `Couldn't open "${n}"`);
    } catch (e) {
      toastError(e, `Couldn't open "${n}"`);
    }
  };

  const remove = async (n: string) => {
    const ok = await confirmDialog({ title: `Delete the layout "${n}"?`, body: "Only the saved arrangement is deleted; no files or tabs are affected.", confirmLabel: "Delete", destructive: true });
    if (!ok) return;
    try {
      await api.layoutDelete(n);
      refresh();
    } catch (e) {
      toastError(e, "Couldn't delete the layout");
    }
  };

  return (
    <div ref={box} className="relative">
      <IconButton label="Saved layouts" active={open} onClick={() => setOpen((o) => !o)}>
        <LayoutTemplate size={14} />
      </IconButton>
      {open && (
        <div role="dialog" aria-label="Saved layouts" className="absolute left-0 top-8 z-50 w-72 rounded-[4px] border border-line-strong bg-bg-2 p-2 text-[12px] shadow-lg">
          <form
            className="flex gap-1.5"
            onSubmit={(e) => {
              e.preventDefault();
              save();
            }}
          >
            <input
              autoFocus
              aria-label="Name for the current layout"
              placeholder="Save current layout as…"
              maxLength={60}
              className="min-w-0 flex-1 rounded-[3px] border border-field bg-bg-0 px-2 py-1 text-fg-1 outline-none placeholder:text-fg-3 focus:border-accent"
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
            <button type="submit" disabled={!name.trim()} className="rounded-[3px] bg-accent-fill px-2.5 py-1 font-medium text-white disabled:opacity-50">
              Save
            </button>
          </form>
          <div className="mt-2 border-t border-line pt-1.5">
            {q.isLoading && <p className="px-1 py-1 text-fg-3">Loading…</p>}
            {q.error && <p className="px-1 py-1 text-danger">{(q.error as { message?: string }).message ?? "Couldn't read saved layouts."}</p>}
            {q.data?.length === 0 && <p className="px-1 py-1 text-fg-3">No saved layouts yet. Arrange tabs and panes, then save them here.</p>}
            <ul>
              {q.data?.map((l) => (
                <li key={l.name} className="group flex items-center rounded-[3px] hover:bg-bg-3">
                  <button type="button" className="min-w-0 flex-1 px-1.5 py-1 text-left" onClick={() => apply(l.name)} title={`Open "${l.name}"`}>
                    <span className="block truncate text-fg-1">{l.name}</span>
                    <span className="block text-[11px] text-fg-3">Saved {formatDate(l.updatedAt)}</span>
                  </button>
                  <IconButton label={`Delete "${l.name}"`} onClick={() => remove(l.name)}>
                    <Trash2 size={13} />
                  </IconButton>
                </li>
              ))}
            </ul>
          </div>
        </div>
      )}
    </div>
  );
}
