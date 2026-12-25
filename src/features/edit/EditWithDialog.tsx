import { ExternalLink, Plus, Trash2 } from "lucide-react";
import { useEffect, useState } from "react";
import { btn, DialogFrame } from "../../components/DialogHost";
import { IconButton } from "../../components/ui";
import { api } from "../../lib/ipc";
import { refreshEditors, useEdits } from "../../stores/edits";
import { toastError } from "../../stores/ui";
import { isTextFile, openFile, suggestedEditor } from "./openFile";

function where(providerId: string) {
  if (providerId === "local" || providerId.startsWith("smb:")) return "The editor opens the file itself.";
  if (providerId.startsWith("archive:")) return "Files inside archives open as a read-only copy.";
  return "NEXUS opens a working copy and uploads it every time you save.";
}

/** Pick which editor opens a file, optionally remembering it. Shown by "Edit with…". */
export function EditWithDialog() {
  const target = useEdits((s) => s.editWith);
  const list = useEdits((s) => s.editors);
  const close = () => useEdits.getState().setEditWith(null);
  const [choice, setChoice] = useState<string | null>(null);
  const [remember, setRemember] = useState(false);
  const [adding, setAdding] = useState(false);
  const [newName, setNewName] = useState("");
  const [newPath, setNewPath] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!target) return;
    refreshEditors();
    setRemember(false);
    setAdding(false);
  }, [target]);
  useEffect(() => {
    if (target && list && !list.editors.some((e) => e.id === choice)) setChoice(suggestedEditor(list)?.id ?? null);
  }, [target, list, choice]);

  if (!target) return null;
  const text = isTextFile(target.name);
  const hasVsCode = !!list?.editors.some((e) => e.id === "vscode");
  const suggested = text ? suggestedEditor(list)?.id : null;

  const open = async () => {
    if (!choice) return;
    setBusy(true);
    try {
      if (remember) await api.editorSetDefault(choice);
      refreshEditors();
      if (await openFile(target.providerId, target.path, target.name, { kind: "editor", id: choice })) close();
    } catch (e) {
      toastError(e, "Couldn't remember the editor");
    } finally {
      setBusy(false);
    }
  };

  const add = async () => {
    try {
      const next = await api.editorAdd(newName, newPath);
      useEdits.getState().setEditors(next);
      setChoice(next.editors[next.editors.length - 1]?.id ?? choice);
      setAdding(false);
      setNewName("");
      setNewPath("");
    } catch (e) {
      toastError(e, "Couldn't add the editor");
    }
  };

  return (
    <DialogFrame title={`Edit "${target.name}" with`} onClose={close} width={440}>
      <p className="mb-2 text-fg-3">{where(target.providerId)}</p>
      {!list && <p className="text-fg-3">Looking for editors…</p>}
      <ul role="radiogroup" aria-label="Editors" className="mb-2 max-h-64 overflow-y-auto rounded-[3px] border border-line">
        {list?.editors.map((e) => (
          <li key={e.id} className="flex items-center border-b border-line last:border-0 hover:bg-bg-3">
            <label className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 px-2 py-1.5">
              <input type="radio" name="editor" className="accent-[var(--accent)]" checked={choice === e.id} onChange={() => setChoice(e.id)} />
              <span className="min-w-0 flex-1">
                <span className="text-fg-1">{e.name}</span>
                {e.id === suggested && <span className="ml-2 rounded-[2px] bg-accent-soft px-1 text-[10.5px] text-accent-text">Suggested for text and code</span>}
                {list.defaultEditor === e.id && <span className="ml-2 text-[11px] text-fg-3">(remembered)</span>}
                <span className="block truncate font-mono text-[10.5px] text-fg-3" title={e.path}>
                  {e.path}
                </span>
              </span>
            </label>
            {e.id.startsWith("custom:") && (
              <IconButton
                label={`Remove ${e.name} from this list`}
                onClick={async () => {
                  const next = await api.editorRemove(e.id).catch((err) => (toastError(err), null));
                  if (next) useEdits.getState().setEditors(next);
                }}
              >
                <Trash2 size={13} />
              </IconButton>
            )}
          </li>
        ))}
      </ul>

      {text && list && !hasVsCode && (
        <p className="mb-2 text-fg-2">
          For text and code, Visual Studio Code is a good free choice.{" "}
          <button type="button" className="inline-flex items-center gap-0.5 text-accent-text hover:underline" onClick={() => api.openVscodeWebsite().catch((e) => toastError(e))}>
            Get it from code.visualstudio.com <ExternalLink size={11} />
          </button>
        </p>
      )}

      {adding ? (
        <form
          className="mb-2 space-y-1.5 rounded-[3px] border border-line p-2"
          onSubmit={(e) => {
            e.preventDefault();
            add();
          }}
        >
          <input
            autoFocus
            aria-label="Editor name"
            placeholder="Name, e.g. Kate"
            className="w-full rounded-[3px] border border-field bg-bg-0 px-2 py-1 text-fg-1 outline-none focus:border-accent"
            value={newName}
            onChange={(e) => setNewName(e.target.value)}
          />
          <input
            aria-label="Path of the editor's .exe file"
            placeholder="C:\Program Files\…\editor.exe"
            className="w-full rounded-[3px] border border-field bg-bg-0 px-2 py-1 font-mono text-fg-1 outline-none focus:border-accent"
            value={newPath}
            onChange={(e) => setNewPath(e.target.value)}
          />
          <div className="flex justify-end gap-2">
            <button type="button" className={btn.secondary} onClick={() => setAdding(false)}>
              Cancel
            </button>
            <button type="submit" className={btn.primary} disabled={!newName.trim() || !newPath.trim()}>
              Add editor
            </button>
          </div>
        </form>
      ) : (
        <button type="button" className="mb-2 flex items-center gap-1 text-accent-text hover:underline" onClick={() => setAdding(true)}>
          <Plus size={12} /> Add an editor that isn't listed…
        </button>
      )}

      <label className="mb-3 flex items-center gap-1.5 text-fg-2">
        <input type="checkbox" className="accent-[var(--accent)]" checked={remember} onChange={(e) => setRemember(e.target.checked)} />
        Always use this editor for Edit (change it any time with Edit with…)
      </label>

      <div className="flex items-center justify-between gap-2">
        <button
          type="button"
          className={btn.secondary}
          title="Windows' own list of apps, including ones from the Microsoft Store"
          onClick={async () => {
            if (await openFile(target.providerId, target.path, target.name, { kind: "choose" })) close();
          }}
        >
          Other app…
        </button>
        <div className="flex gap-2">
          <button type="button" className={btn.secondary} onClick={close}>
            Cancel
          </button>
          <button type="button" className={btn.primary} disabled={!choice || busy} onClick={open}>
            Open
          </button>
        </div>
      </div>
    </DialogFrame>
  );
}
