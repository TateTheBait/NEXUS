import { queryClient } from "../../lib/queryClient";
import { api } from "../../lib/ipc";
import { baseName } from "../../lib/paths";
import { promptDialog, toast, toastError } from "../../stores/ui";
import type { SavedSearch } from "../../types/nexus";

export const SAVED_SEARCHES_KEY = ["savedSearches"];

/** Ask for a name and keep the search in the sidebar. */
export async function saveSearch(s: Omit<SavedSearch, "id" | "name">) {
  const what = s.content ? `“${s.content}”${s.query ? ` in ${s.query}` : ""}` : `“${s.query}”`;
  const name = await promptDialog({
    title: "Save search",
    label: "Name in the sidebar",
    initial: `${what} in ${baseName(s.path) || s.path}`.slice(0, 80),
    confirmLabel: "Save",
    validate: (v) => (!v.trim() ? "Give the search a name." : v.trim().length > 80 ? "Use 80 characters or fewer." : null),
  });
  if (!name) return;
  try {
    await api.savedSearchAdd({ ...s, name });
    queryClient.invalidateQueries({ queryKey: SAVED_SEARCHES_KEY });
    toast({ tone: "success", title: "Search saved", body: "Find it under Saved searches in the sidebar." });
  } catch (e) {
    toastError(e, "Couldn't save the search");
  }
}
