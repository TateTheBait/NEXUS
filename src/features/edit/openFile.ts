import { api } from "../../lib/ipc";
import { useEdits } from "../../stores/edits";
import { toast, toastError } from "../../stores/ui";
import type { EditorList, EditSession, EditStatus, OpenHow, OpenResult } from "../../types/nexus";

const TEXT_EXT = new Set(
  "txt md markdown json jsonc yaml yml toml ini cfg conf config env log csv tsv xml html htm css scss less js mjs cjs jsx ts tsx py rb php java kt go rs c h cpp hpp cs swift sh bash zsh ps1 psm1 bat cmd sql lua r pl vue svelte gradle properties dockerfile makefile gitignore editorconfig tf hcl nginx service".split(" "),
);

/** Text and code files (the ones a code editor suits). Files without an extension and dotfiles count too: on servers they usually are text. */
export function isTextFile(name: string): boolean {
  const lower = name.toLowerCase();
  const dot = lower.lastIndexOf(".");
  if (dot <= 0) return true; // "Dockerfile", ".bashrc", ".env"
  return TEXT_EXT.has(lower.slice(dot + 1));
}

/** The editor suggested for text: the remembered one, else VS Code, else the first code editor. */
export function suggestedEditor(list: EditorList | null) {
  if (!list) return null;
  return (
    list.editors.find((e) => e.id === list.defaultEditor) ??
    list.editors.find((e) => e.id === "vscode") ??
    list.editors.find((e) => e.codeEditor) ??
    list.editors[0] ??
    null
  );
}

function explain(name: string, r: OpenResult) {
  if (r.mode === "synced" && r.session?.uploads === 0) {
    toast({ tone: "info", title: `Editing "${name}"`, body: "Each time you save, NEXUS uploads it. Progress and any conflicts are under Transfers › Editing." });
  } else if (r.mode === "read_only") {
    toast({ tone: "info", title: `"${name}" opened as a read-only copy`, body: "Changes to it aren't saved back into the archive. Copy it out to edit it." });
  }
}

/** Open a file from any provider. Remote files open as a working copy whose saves are uploaded. */
export async function openFile(providerId: string, path: string, name: string, how: OpenHow = { kind: "default" }): Promise<boolean> {
  try {
    explain(name, await api.fileOpen(providerId, path, how));
    return true;
  } catch (e) {
    toastError(e, `Couldn't open "${name}"`);
    return false;
  }
}

/** "Edit": the remembered editor if there is one, otherwise ask which. */
export function editFile(providerId: string, path: string, name: string) {
  const list = useEdits.getState().editors;
  if (list?.defaultEditor) return openFile(providerId, path, name, { kind: "editor", id: list.defaultEditor });
  useEdits.getState().setEditWith({ providerId, path, name });
}

/** Name of the remembered editor, for menu labels ("Edit in VS Code"); null when none is remembered. */
export function editorName(): string | null {
  const list = useEdits.getState().editors;
  return list?.editors.find((e) => e.id === list.defaultEditor)?.name ?? null;
}

const lastStatus = new Map<number, EditStatus>();
/** Toast once when an upload fails or the server copy changed (the Editing tab has the details and choices). */
export function notifyEditProblem(s: EditSession) {
  const before = lastStatus.get(s.id);
  lastStatus.set(s.id, s.status);
  if (before === s.status) return;
  const name = s.remotePath.split(/[\\/]/).pop() ?? s.remotePath;
  if (s.status === "conflict") toast({ tone: "warning", title: `"${name}" changed on the server`, body: "Your save wasn't uploaded. Choose which version to keep under Transfers › Editing." });
  else if (s.status === "error") toast({ tone: "error", title: `"${name}" wasn't uploaded`, body: s.message ?? "" });
}
