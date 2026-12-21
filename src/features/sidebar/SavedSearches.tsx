import { useQuery, useQueryClient } from "@tanstack/react-query";
import { FileSearch, Search, X } from "lucide-react";
import { api } from "../../lib/ipc";
import { confirmDialog, toastError } from "../../stores/ui";
import type { SavedSearch } from "../../types/nexus";
import { SAVED_SEARCHES_KEY } from "../search/savedSearches";
import { openSearch } from "../workspace/dock";

function describe(s: SavedSearch) {
  const what = s.content ? `Files containing “${s.content}”${s.query ? ` named ${s.query}` : ""}` : `Names matching “${s.query}”`;
  return `${what}\nin ${s.path}${s.providerId === "local" ? "" : ` (${s.providerId})`}${s.matchCase ? "\nmatch case" : ""}`;
}

/** Searches saved from a search tab; a click runs one again in a new tab. Hidden while there are none. */
export function SavedSearchesSection() {
  const qc = useQueryClient();
  const q = useQuery({ queryKey: SAVED_SEARCHES_KEY, queryFn: api.savedSearches });
  if (!q.data?.length) return null;
  const remove = async (s: SavedSearch) => {
    const ok = await confirmDialog({ title: `Remove the saved search "${s.name}"?`, body: "Only the saved search is removed; no files are affected.", confirmLabel: "Remove" });
    if (!ok) return;
    try {
      await api.savedSearchDelete(s.id);
    } catch (e) {
      toastError(e, "Couldn't remove the saved search");
    }
    qc.invalidateQueries({ queryKey: SAVED_SEARCHES_KEY });
  };
  return (
    <section className="mb-2" aria-label="Saved searches">
      <div className="flex h-6 items-center px-3 text-[10.5px] font-semibold uppercase tracking-[0.06em] text-fg-3">
        <h2>Saved searches</h2>
      </div>
      <ul className="flex flex-col">
        {q.data.map((s) => {
          const Icon = s.content ? FileSearch : Search;
          return (
            <li key={s.id} className="group flex items-center hover:bg-bg-3">
              <button
                type="button"
                title={describe(s)}
                className="flex min-w-0 flex-1 items-center gap-2 px-3 py-1 text-left text-fg-2"
                onClick={() => openSearch(s.providerId, s.path, { query: s.query, content: s.content ?? undefined, matchCase: s.matchCase, kind: s.kind })}
              >
                <Icon size={14} className="shrink-0 text-fg-3" aria-hidden />
                <span className="truncate">{s.name}</span>
              </button>
              <button
                type="button"
                aria-label={`Remove saved search ${s.name}`}
                title="Remove saved search"
                className="mr-1.5 rounded-[3px] p-0.5 text-fg-3 opacity-0 hover:bg-bg-2 hover:text-fg-1 focus:opacity-100 group-hover:opacity-100"
                onClick={() => remove(s)}
              >
                <X size={12} />
              </button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
